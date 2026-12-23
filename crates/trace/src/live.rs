//! A live recording (R7.2): `deskhand daemon --record <dir>` writes one trace file per session, as the session goes.
//!
//! The file is the same JSON Lines format `Recorder` produces, so `deskhand replay`, `view` and `eval` read it unchanged.
//! It is a copy of what the session read and did, not a gate: it cannot refuse an action, and when a write fails it says so
//! once on stderr and stops writing that file; the session goes on.
//!
//! What is not in it: browser tool calls, clipboard reads and writes and screenshots (`capability` calls) are not recorded, so a
//! session that used them is not replayed faithfully (a paste replays whatever is on the clipboard then). Text a refused action
//! would have typed is blanked.
//!
//! What is in it: everything the agent typed (a secret only by name), and every tree the session read, as the app showed it
//! (a password field's value is never in a tree). That is as private as the screen was. On Unix the files are created for their
//! owner only (mode 0600) in a directory made for the owner only (0700); an existing directory is used as it is, and elsewhere
//! the folder's own permissions are all there is, and `deskhand view` (redacting by default) removes typed text and
//! values before a trace is shared.
use crate::{Batch, Header, Op, Res, Step, TraceAction, MAX_STEPS, MAX_TRACE_BYTES};
use deskhand_core::{Action, ErrorCode, Node, Outcome, StepSink, StepWho};
use serde::Serialize;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

struct Live {
    file: Option<std::fs::File>,
    started_ms: u64,
    /// Lines written (the index of the next step).
    steps: u64,
    /// Calls written, a batch segment's nested calls counted one by one: what a replay counts against `MAX_STEPS`.
    calls: u64,
    bytes: u64,
    /// A `run_steps` batch that has begun and not ended (R3.4): the session's calls collect here and are written as one segment.
    open: Option<OpenBatch>,
}

struct OpenBatch { planned: usize, rollback: bool, began_ms: u64, steps: Vec<Step> }

/// One file per session in `dir`: `deskhand-<time>-<session id>.jsonl`, written line by line.
pub struct LiveRecorder {
    dir: PathBuf,
    live: HashMap<String, Live>,
    /// Bytes written by this recorder in all, over every session.
    total: u64,
}

/// What one daemon run writes in all. A client that reconnects in a loop cannot fill the disk with files of 16 MiB each.
pub const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

impl LiveRecorder {
    /// Make (or use) the directory. A directory made here is for its owner only.
    pub fn new(dir: &Path) -> Result<Self, String> {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        b.create(dir).map_err(|e| format!("cannot make the recording directory {}: {e}", dir.display()))?;
        if !dir.is_dir() { return Err(format!("{} is not a directory", dir.display())); }
        Ok(Self { dir: dir.to_path_buf(), live: HashMap::new(), total: 0 })
    }

    /// The file a session is written to, once it has one.
    pub fn path_for(&self, started_ms: u64, sid: &str) -> PathBuf {
        let safe: String = sid.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(64).collect();
        self.dir.join(format!("deskhand-{started_ms}-{safe}.jsonl"))
    }

    fn open(&mut self, who: &StepWho) -> std::io::Result<std::fs::File> {
        if self.total >= MAX_TOTAL_BYTES {
            return Err(std::io::Error::other(format!("this daemon has already recorded {} MiB; restart it to record more", MAX_TOTAL_BYTES / (1024 * 1024))));
        }
        let mut opts = std::fs::OpenOptions::new();
        // create_new: never write into a file (or through a link) that was already there
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(self.path_for(who.now_ms, who.sid))?;
        // `scenario` carries the session's own name: data from the client, shown escaped by every reader
        let header = Header::new("live", Some(who.name), who.now_ms);
        let mut line = serde_json::to_string(&header).unwrap_or_default();
        line.push('\n');
        f.write_all(line.as_bytes())?;
        self.total += line.len() as u64;
        Ok(f)
    }

    /// Make the session's file the first time it has something to write.
    fn ensure(&mut self, who: &StepWho) {
        if self.live.contains_key(who.sid) { return; }
        let file = match self.open(who) {
            Ok(f) => Some(f),
            Err(e) => {
                let _ = writeln!(std::io::stderr(), "recording: cannot start the file for a session, nothing of it will be kept: {e}");
                None
            }
        };
        self.live.insert(who.sid.to_string(), Live { file, started_ms: who.now_ms, steps: 0, calls: 0, bytes: 1_024 /* the header, roughly */, open: None });
    }

    fn push(&mut self, who: &StepWho, op: Op, result: Res) {
        self.ensure(who);
        let Some(l) = self.live.get_mut(who.sid) else { return };
        // inside a `run_steps` batch the call is part of the batch's segment, written when the batch ends
        if let Some(o) = l.open.as_mut() {
            let i = o.steps.len() as u64;
            o.steps.push(Step { i, t_ms: who.now_ms.saturating_sub(l.started_ms), op, result });
            return;
        }
        let step = Step { i: l.steps, t_ms: who.now_ms.saturating_sub(l.started_ms), op, result };
        self.write(who.sid, step);
    }

    /// Write one line (a call, or a whole batch segment) to the session's file, within the limits a replay accepts.
    fn write(&mut self, sid: &str, step: Step) {
        let calls = match &step.op { Op::Batch(b) => b.steps.len() as u64, _ => 1 };
        let Some(l) = self.live.get_mut(sid) else { return };
        let Some(f) = l.file.as_mut() else { return };
        let mut line = match serde_json::to_string(&step) { Ok(s) => s, Err(_) => return };
        line.push('\n');
        // a trace past these limits is refused by replay; what is written stops at the last step that fits
        if self.total + line.len() as u64 > MAX_TOTAL_BYTES {
            let _ = writeln!(std::io::stderr(), "recording: the daemon has recorded {} MiB in all; this file stops here", MAX_TOTAL_BYTES / (1024 * 1024));
            l.file = None;
            return;
        }
        if l.calls + calls > MAX_STEPS as u64 || l.bytes + line.len() as u64 > MAX_TRACE_BYTES {
            let _ = writeln!(std::io::stderr(), "recording: a session passed the size a replay accepts ({MAX_STEPS} steps, {} MiB); the file stops here", MAX_TRACE_BYTES / (1024 * 1024));
            l.file = None;
            return;
        }
        if let Err(e) = f.write_all(line.as_bytes()) {
            let _ = writeln!(std::io::stderr(), "recording: a write failed, the file stops here: {e}");
            l.file = None;
            return;
        }
        l.steps += 1;
        l.calls += calls;
        l.bytes += line.len() as u64;
        self.total += line.len() as u64;
    }

    /// Write the open batch as one segment: how it ended if told, else as cut short.
    fn close_batch(&mut self, sid: &str, summary: Option<&deskhand_core::BatchSummary>) {
        let Some(l) = self.live.get_mut(sid) else { return };
        let Some(o) = l.open.take() else { return };
        let incomplete = summary.is_none_or(|s| s.cut_short);
        let b = Batch {
            planned: o.planned,
            rollback: o.rollback,
            failed_at: summary.and_then(|s| s.failed_at),
            rolled_back: summary.map(|s| s.rolled_back.clone()).unwrap_or_default(),
            not_rolled_back: summary.map(|s| s.not_rolled_back.clone()).unwrap_or_default(),
            incomplete,
            steps: o.steps,
        };
        let result = b.result();
        let step = Step { i: l.steps, t_ms: o.began_ms, op: Op::Batch(b), result };
        self.write(sid, step);
    }
}

fn res<T: Serialize>(r: Result<&T, ErrorCode>) -> Res {
    match r {
        Ok(v) => {
            Res::Ok(crate::normalize(serde_json::to_value(v).unwrap_or(serde_json::Value::Null)))
        }
        Err(e) => Res::Err(e.as_str().to_string()),
    }
}

impl StepSink for LiveRecorder {
    fn tree(&mut self, who: &StepWho, app: &str, result: Result<&Node, ErrorCode>) {
        self.push(who, Op::Tree { app: app.into() }, res(result));
    }
    fn act(&mut self, who: &StepWho, app: &str, action: &Action, result: Result<&Outcome, ErrorCode>) {
        let mut a = TraceAction::from(action);
        // a refused or failed action is not repeated by replay, and what it would have typed never reached the app
        // (a password field refuses it, for one): the text is not kept
        if result.is_err() {
            if let TraceAction::AppendText { text, .. } | TraceAction::SetValue { text, .. } | TraceAction::TypeText { text } = &mut a { text.clear(); }
        }
        self.push(who, Op::Act { app: app.into(), action: a }, res(result));
    }
    fn batch_begin(&mut self, who: &StepWho, planned: usize, rollback: bool) {
        self.ensure(who);
        self.close_batch(who.sid, None); // one still open is written as cut short, never lost
        if let Some(l) = self.live.get_mut(who.sid) {
            l.open = Some(OpenBatch { planned, rollback, began_ms: who.now_ms.saturating_sub(l.started_ms), steps: vec![] });
        }
    }
    fn batch_end(&mut self, who: &StepWho, summary: &deskhand_core::BatchSummary) {
        self.close_batch(who.sid, Some(summary));
    }
    fn closed(&mut self, sid: &str) {
        self.close_batch(sid, None); // a session that closed in the middle of a batch keeps what it did, marked incomplete
        self.live.remove(sid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{replay_trace, ReplayOptions, Trace, Verdict};
    use deskhand_core::{ElementId, Engine, FakePlatform, Hub, ManualClock, MemoryLog, Policy};

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dh-live-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn hub_with(rec: LiveRecorder) -> Hub<FakePlatform> {
        let mut h = Hub::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])), Box::new(ManualClock::new(5_000)), Box::new(MemoryLog::new()));
        h.set_recorder(Some(Box::new(rec)));
        h
    }

    fn only_file(d: &Path) -> PathBuf {
        let mut v: Vec<_> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(v.len(), 1, "{v:?}");
        v.pop().unwrap()
    }

    fn text_area(h: &mut Hub<FakePlatform>, sid: &str) -> ElementId {
        let t = h.tree(sid, "TextEdit").unwrap();
        let mut found = None;
        fn walk(n: &Node, found: &mut Option<String>) {
            if n.role == "AXTextArea" && found.is_none() { *found = Some(n.id.clone()); }
            for c in &n.children { walk(c, found); }
        }
        walk(&t, &mut found);
        ElementId(found.expect("a text area"))
    }

    #[test]
    fn a_session_is_written_as_it_goes_and_replays_on_a_fresh_app() {
        let d = dir("roundtrip");
        let mut h = hub_with(LiveRecorder::new(&d).unwrap());
        let sid = h.open_session("agent one", Policy::deny(vec![])).unwrap();
        h.lease(&sid, "TextEdit", None).unwrap();
        let id = text_area(&mut h, &sid);
        h.act(&sid, "TextEdit", &Action::AppendText(id, "hello".into())).unwrap();
        // the file is complete line by line, before the session closes
        let path = only_file(&d);
        let live = Trace::from_jsonl(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(live.header.backend, "live");
        assert_eq!(live.header.scenario.as_deref(), Some("agent one"));
        assert_eq!(live.steps.len(), 2, "{:?}", live.steps);
        h.close_session(&sid);
        let mut fresh = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        let report = replay_trace(&live, &mut fresh, &ReplayOptions::default());
        assert_eq!(report.verdict, Verdict::Ok, "{}", report.render());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_delta_read_is_written_as_the_whole_tree() {
        let d = dir("delta");
        let mut h = hub_with(LiveRecorder::new(&d).unwrap());
        let sid = h.open_session("a", Policy::deny(vec![])).unwrap();
        h.tree_read(&sid, "TextEdit", false, None).unwrap();
        let second = h.tree_read(&sid, "TextEdit", false, Some(deskhand_core::Base::Latest)).unwrap();
        assert!(matches!(second, deskhand_core::TreeRead::Delta { .. }), "the second read should be a delta here");
        let t = Trace::from_jsonl(&std::fs::read_to_string(only_file(&d)).unwrap()).unwrap();
        assert_eq!(t.steps.len(), 2);
        for s in &t.steps {
            let Res::Ok(v) = &s.result else { panic!("{s:?}") };
            assert!(v.get("children").is_some() || v.get("role").is_some(), "a whole tree, not a delta: {v}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_refused_action_is_written_with_its_code_and_a_session_that_did_nothing_leaves_no_file() {
        let d = dir("refused");
        let mut h = hub_with(LiveRecorder::new(&d).unwrap());
        let quiet = h.open_session("quiet", Policy::deny(vec![])).unwrap();
        assert!(std::fs::read_dir(&d).unwrap().next().is_none());
        // no lease: refused before anything happened
        let sid = h.open_session("b", Policy::deny(vec![])).unwrap();
        let e = h.act(&sid, "TextEdit", &Action::TypeText("x".into())).unwrap_err();
        assert_eq!(e, ErrorCode::NoLease);
        let t = Trace::from_jsonl(&std::fs::read_to_string(only_file(&d)).unwrap()).unwrap();
        assert_eq!(t.steps[0].result, Res::Err("no_lease".into()));
        h.close_session(&quiet);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn text_a_refused_action_would_have_typed_is_not_kept() {
        let d = dir("blank");
        let mut h = hub_with(LiveRecorder::new(&d).unwrap());
        let sid = h.open_session("r", Policy::deny(vec![])).unwrap();
        // no lease: refused before anything happened
        assert!(h.act(&sid, "TextEdit", &Action::TypeText("hunter2-plaintext".into())).is_err());
        let text = std::fs::read_to_string(only_file(&d)).unwrap();
        assert!(text.contains("no_lease") && !text.contains("hunter2"), "{text}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_typed_secret_is_written_by_name_only() {
        let secret = "live-vault-value-7";
        let d = dir("secret");
        let secrets = deskhand_core::Secrets::memory(vec![("vault".into(), vec!["TextEdit".into()])], vec![("vault".into(), secret.into())]);
        let fp = FakePlatform::new("TextEdit");
        fp.set_focus("AXSecureTextField", true);
        let mut h = Hub::new(Engine::new(fp, Policy::deny(vec![])).with_secrets(secrets), Box::new(ManualClock::new(1)), Box::new(MemoryLog::new()));
        h.set_recorder(Some(Box::new(LiveRecorder::new(&d).unwrap())));
        let sid = h.open_session("s", Policy::deny(vec![])).unwrap();
        h.lease(&sid, "TextEdit", None).unwrap();
        h.act(&sid, "TextEdit", &Action::TypeSecret { name: "vault".into() }).unwrap();
        let text = std::fs::read_to_string(only_file(&d)).unwrap();
        assert!(text.contains("type_secret") && text.contains("vault"), "{text}");
        assert!(!text.contains(secret), "recording leaked");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn verify_does_not_compare_tree_shapes_of_a_live_recording_but_still_does_for_others() {
        let d = dir("verify");
        let mut h = hub_with(LiveRecorder::new(&d).unwrap());
        let sid = h.open_session("v", Policy::deny(vec![])).unwrap();
        h.tree(&sid, "TextEdit").unwrap();
        let mut live = Trace::from_jsonl(&std::fs::read_to_string(only_file(&d)).unwrap()).unwrap();
        // the recorded read is smaller than the one replay makes (as a compact read is next to a whole one)
        let Res::Ok(v) = &mut live.steps[0].result else { panic!() };
        v["children"] = serde_json::json!([]);
        let opts = ReplayOptions { verify: true, ..ReplayOptions::default() };
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        assert_eq!(replay_trace(&live, &mut e, &opts).verdict, Verdict::Ok);
        live.header.backend = "fake".into();
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        assert_eq!(replay_trace(&live, &mut e, &opts).verdict, Verdict::Diverged);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn the_directory_and_the_files_are_for_the_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("perms");
        let mut h = hub_with(LiveRecorder::new(&d).unwrap());
        let sid = h.open_session("p", Policy::deny(vec![])).unwrap();
        h.tree(&sid, "TextEdit").unwrap();
        assert_eq!(std::fs::metadata(&d).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(only_file(&d)).unwrap().permissions().mode() & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_that_is_already_there_is_never_written_into() {
        let d = dir("exists");
        let rec = LiveRecorder::new(&d).unwrap();
        let mut h = hub_with(LiveRecorder::new(&d).unwrap());
        let sid = h.open_session("x", Policy::deny(vec![])).unwrap();
        let path = rec.path_for(5_000, &sid);
        std::fs::write(&path, "keep me").unwrap();
        h.tree(&sid, "TextEdit").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me");
        let _ = std::fs::remove_dir_all(&d);
    }
}
