//! A `run_steps` batch over a real daemon socket (roadmap R3.4): the daemon audits where it begins and ends, the audit hash
//! chain stays valid, and a live recording keeps the whole batch as ONE trace segment with the step results nested in it
//! (the rollback's undos included). Fake platform only; nothing here touches a real app.
use deskhand_core::{Api, Engine, FakePlatform, Hub, Policy, SystemClock};
use deskhand_mcp::handle;
use deskhand_rpc::{bind, serve, verify_audit_chain, Client, FileLog};
use deskhand_trace::{replay_trace, LiveRecorder, Op, ReplayOptions, StepStatus, Trace, TraceAction};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

struct Rig {
    sock: PathBuf,
    audit: PathBuf,
    rec_dir: PathBuf,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Rig {
    fn start(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!("dh-seg-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let (sock, audit, rec_dir) = (base.join("d.sock"), base.join("audit.jsonl"), base.join("rec"));
        let listener = bind(&sock).unwrap();
        let mut hub = Hub::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])), Box::new(SystemClock), Box::new(FileLog::open(&audit).unwrap()));
        hub.set_recorder(Some(Box::new(LiveRecorder::new(&rec_dir).unwrap())));
        let hub = Arc::new(Mutex::new(hub));
        let stop = Arc::new(AtomicBool::new(false));
        let s = Arc::clone(&stop);
        let handle = std::thread::spawn(move || { serve(listener, hub, s).unwrap(); });
        Rig { sock, audit, rec_dir, stop, handle: Some(handle) }
    }

    /// The recording of the one session, once the session has closed and its file is complete.
    fn recording(&self) -> Trace {
        let t0 = std::time::Instant::now();
        loop {
            let files: Vec<_> = std::fs::read_dir(&self.rec_dir).map(|d| d.map(|e| e.unwrap().path()).collect()).unwrap_or_default();
            if let Some(f) = files.first() {
                if let Ok(t) = Trace::from_jsonl(&std::fs::read_to_string(f).unwrap()) { if !t.steps.is_empty() { return t; } }
            }
            assert!(t0.elapsed().as_secs() < 5, "no recording appeared");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() { let _ = h.join(); }
        let _ = std::fs::remove_dir_all(self.sock.parent().unwrap());
    }
}

fn tool(c: &mut Client, name: &str, args: Value) -> (String, bool) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(c, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["result"]["isError"].as_bool().unwrap())
}

fn audit_events(path: &std::path::Path) -> Vec<(String, String)> {
    // the daemon writes `session.close` after the client has hung up: wait for it (the log is read once it has stopped growing), or a
    // test that then verifies the chain counts one record more than the events it read
    let t0 = std::time::Instant::now();
    while t0.elapsed() < std::time::Duration::from_secs(5)
        && !std::fs::read_to_string(path).is_ok_and(|t| t.lines().last().is_some_and(|l| l.contains("\"session.close\"")))
    {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::fs::read_to_string(path).unwrap().lines().map(|l| {
        let v: Value = serde_json::from_str(l).unwrap();
        (v["event"].as_str().unwrap().to_string(), v["detail"].as_str().unwrap_or("").to_string())
    }).collect()
}

fn failing_batch(c: &mut Client) -> (String, bool) {
    tool(c, "run_steps", json!({"app": "TextEdit", "rollback": true, "steps": [
        {"tool": "set_value", "id": "0.1", "text": "one"},
        {"tool": "append_text", "id": "0.1", "text": " two"},
        {"tool": "press", "id": "9.9"},
    ]}))
}

#[test]
fn a_batch_is_one_trace_segment_with_its_steps_and_its_rollback_nested() {
    let rig = Rig::start("segment");
    {
        let mut c = Client::connect(&rig.sock).unwrap();
        c.tree("TextEdit").unwrap(); // the agent looks first, as a replay of the recording needs
        let (t, e) = failing_batch(&mut c);
        assert!(e && t.contains("rolled back: step 1 set_value, step 2 append_text"), "{t}");
        let tree = c.tree("TextEdit").unwrap();
        assert_eq!(tree.find_by_id("0.1").unwrap().value.as_deref(), Some(""), "put back through the daemon's undo history");
    } // the session closes here
    let trace = rig.recording();
    let batches: Vec<_> = trace.steps.iter().filter_map(|s| match &s.op { Op::Batch(b) => Some(b), _ => None }).collect();
    assert_eq!(batches.len(), 1, "one segment for the whole batch: {:?}", trace.steps.iter().map(|s| &s.op).collect::<Vec<_>>());
    assert!(!trace.steps.iter().any(|s| matches!(s.op, Op::Act { .. })), "no step of the batch stands alone");
    let b = batches[0];
    assert_eq!((b.planned, b.rollback, b.failed_at), (3, true, Some(3)));
    assert_eq!((b.rolled_back.clone(), b.not_rolled_back.clone()), (vec![1, 2], vec![]));
    let acts: Vec<&TraceAction> = b.steps.iter().filter_map(|s| match &s.op { Op::Act { action, .. } => Some(action), _ => None }).collect();
    assert!(matches!(acts.as_slice(), [TraceAction::SetValue { .. }, TraceAction::AppendText { .. }, TraceAction::Click { .. }, TraceAction::Undo, TraceAction::Undo]), "{acts:?}");
    assert!(b.steps.iter().enumerate().all(|(k, s)| s.i == k as u64), "the nested steps are numbered from 0");
    assert_eq!(b.steps[2].result, deskhand_trace::Res::Err("not_found".into()), "each step keeps its own result");
    // the file still replays, one call at a time
    let again = Trace::from_jsonl(&trace.to_jsonl()).unwrap();
    assert_eq!(again, trace, "the segment survives a round trip through the file format");
    let mut fresh = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
    let report = replay_trace(&trace, &mut fresh, &ReplayOptions::default());
    assert_eq!(report.steps.len(), trace.flat_len(), "{}", report.render());
    // replay opens the segment up: the same report as for the calls recorded one by one, under the same rules (a refused press
    // is not repeated, and what follows a skipped step is held back; that is replay's rule for any recording)
    let mut fresh2 = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
    let flat_report = replay_trace(&trace.flattened(), &mut fresh2, &ReplayOptions::default());
    assert_eq!(report.render(), flat_report.render());
    assert!(report.steps[..3].iter().all(|s| s.status == StepStatus::Ok), "{}", report.render());
}

#[test]
fn the_audit_log_marks_where_the_batch_began_and_ended_and_its_chain_stays_valid() {
    let rig = Rig::start("audit");
    {
        let mut c = Client::connect(&rig.sock).unwrap();
        failing_batch(&mut c);
        // a second batch, and a plain call after it
        tool(&mut c, "run_steps", json!({"app": "TextEdit", "steps": [{"tool": "set_value", "id": "0.1", "text": "x"}]}));
        tool(&mut c, "set_value", json!({"app": "TextEdit", "id": "0.1", "text": "y"}));
    }
    let _ = rig.recording();
    let events = audit_events(&rig.audit);
    let marks: Vec<&str> = events.iter().map(|(e, _)| e.as_str()).filter(|e| matches!(*e, "batch.begin" | "batch.end")).collect();
    assert_eq!(marks, ["batch.begin", "batch.end", "batch.begin", "batch.end"], "{events:?}");
    let begin = events.iter().position(|(e, _)| e == "batch.begin").unwrap();
    let end = events.iter().position(|(e, _)| e == "batch.end").unwrap();
    assert!(events[begin + 1..end].iter().filter(|(e, _)| e == "act").count() >= 5, "the steps and the rollback's undos are audited one by one, between the marks: {events:?}");
    assert_eq!(events[begin].1, "steps=3 rollback=true");
    assert_eq!(events[end].1, "ran=3 of 3 rollback=true failed_at=3 rolled_back=1,2", "counts and step numbers only: {events:?}");
    assert!(!events.iter().any(|(_, d)| d.contains("one two")), "no typed text in the audit log");
    let report = verify_audit_chain(&rig.audit).unwrap();
    assert!(report.broken.is_none(), "the hash chain is intact: {:?}", report.broken);
    assert_eq!(report.records as usize, events.len());
}

#[test]
fn a_batch_that_stops_the_session_cut_short_is_kept_as_an_incomplete_segment() {
    // the connection drops after the begin mark and before the end mark: what ran is not lost
    let rig = Rig::start("cut");
    {
        let mut c = Client::connect(&rig.sock).unwrap();
        Api::batch_begin(&mut c, 2, false).unwrap();
        Api::act(&mut c, "TextEdit", &deskhand_core::Action::AppendText(deskhand_core::ElementId("0.1".into()), "a".into())).unwrap();
    }
    let trace = rig.recording();
    let Some(Op::Batch(b)) = trace.steps.iter().map(|s| &s.op).find(|o| matches!(o, Op::Batch(_))) else { panic!("{:?}", trace.steps) };
    assert!(b.incomplete && b.steps.len() == 1, "{b:?}");
    let events = audit_events(&rig.audit);
    assert!(events.iter().any(|(e, _)| e == "batch.begin") && !events.iter().any(|(e, _)| e == "batch.end"), "{events:?}");
}
