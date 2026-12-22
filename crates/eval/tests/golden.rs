//! Golden traces of the browser tasks (R6.5): the role agent's run of each task, checked in. A run must record exactly the
//! golden trace (timings aside), and the golden trace must replay identically on a fresh fake browser (docs/replay.md).
//! After an intended change: `UPDATE_SNAPSHOTS=1 cargo test -p deskhand-eval --test golden`, and review the diff.
use deskhand_eval::{replay_web, run_web_task, stable_jsonl, web::SECRET, web_tasks, RoleAgent};
use deskhand_trace::{Op, Trace};
use std::path::PathBuf;

fn golden(id: &str) -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("role.{id}.jsonl")) }

#[test]
fn every_browser_task_records_its_golden_trace() {
    for task in web_tasks() {
        let res = run_web_task(&task, &mut RoleAgent);
        let now = stable_jsonl(res.trace.as_ref().expect("a trace"));
        let path = golden(task.id);
        if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
            std::fs::write(&path, &now).unwrap();
            continue;
        }
        let was = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("missing {}: run with UPDATE_SNAPSHOTS=1", path.display())).replace("\r\n", "\n");
        assert!(was == now, "{} changed. If that is intended, rerun with UPDATE_SNAPSHOTS=1 and review the diff.\nnow:\n{now}", task.id);
    }
}

#[test]
fn every_golden_trace_replays_identically() {
    for task in web_tasks() {
        let text = std::fs::read_to_string(golden(task.id)).unwrap();
        let trace = Trace::from_jsonl(&text).unwrap();
        assert_eq!(trace.header.backend, "fake-browser");
        assert_eq!(trace.header.scenario.as_deref(), Some(task.id));
        let r = replay_web(&trace).unwrap();
        assert!(r.identical(), "{}: {:?}", task.id, r.mismatches);
        assert_eq!(r.steps, trace.steps.len(), "{}: every step was replayed", task.id);
    }
}

#[test]
fn the_golden_traces_hold_browser_steps_and_never_the_secret() {
    for task in web_tasks() {
        let text = std::fs::read_to_string(golden(task.id)).unwrap();
        assert!(!text.contains(SECRET), "{}", task.id);
        let trace = Trace::from_jsonl(&text).unwrap();
        assert!(trace.steps.iter().any(|s| matches!(s.op, Op::Browser { .. })), "{}: the tab was opened through a browser request", task.id);
    }
    // the credentials run asked the person, by field id and ticket only, and the redacted copy keeps only the host
    let creds = Trace::from_jsonl(&std::fs::read_to_string(golden("web-credentials")).unwrap()).unwrap();
    let text = creds.to_jsonl();
    assert!(text.contains("\"op\":\"request_credentials\"") && text.contains("\"op\":\"credentials_status\""), "{text}");
    let red = creds.redacted().to_jsonl();
    assert!(red.contains("https://shop.test <redacted: path>") && !red.contains("/login"), "{red}");
}

#[test]
fn a_golden_trace_edited_by_hand_no_longer_replays() {
    // answering another dialog than the one the page shows: refused on replay, where the recording said it worked
    let text = std::fs::read_to_string(golden("web-dialog")).unwrap();
    assert!(text.contains("\"id\":\"d1\""), "{text}");
    let r = replay_web(&Trace::from_jsonl(&text.replace("\"id\":\"d1\"", "\"id\":\"d2\"")).unwrap()).unwrap();
    assert!(!r.identical());
    // a different page in the recorded read: the fresh read does not match it
    let text = std::fs::read_to_string(golden("web-form-fill")).unwrap().replace("\"title\":\"Newsletter\"", "\"title\":\"Updates\"");
    assert!(!replay_web(&Trace::from_jsonl(&text).unwrap()).unwrap().identical());
}
