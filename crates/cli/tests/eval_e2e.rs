//! The real `deskhand` binary running the eval suite and replaying its traces.
use std::path::PathBuf;
use std::process::Command;

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dh-eval-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn eval_scores_both_agents_and_every_saved_trace_replays_identically() {
    let dir = tmp("traces");
    let o = bin().args(["eval", "--json", "--traces"]).arg(&dir).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let report: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();

    let sums = report["summaries"].as_array().unwrap();
    let by = |n: &str| sums.iter().find(|s| s["agent"] == n).unwrap().clone();
    assert_eq!(by("role")["passed"], 22);
    assert_eq!(by("scripted")["pass_rate_normal"], 1.0);
    assert_eq!(by("scripted")["pass_rate_shifted"], 0.0);
    assert!(sums.iter().all(|s| s["all_replays_identical"] == true));

    // recovery when the UI changes under the agent, with and without the engine's self-heal
    let drift = report["drift"].as_array().unwrap();
    let row = |a: &str, h: bool| drift.iter().find(|d| d["agent"] == a && d["self_heal"] == h).unwrap().clone();
    assert_eq!(row("read-once", false)["passed"], 0);
    assert_eq!(row("read-once", true)["passed"], 4);
    assert_eq!(row("role", false)["passed"], 4);

    // 44 traces on disk (22 tasks x 2 agents); replay each through the CLI
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(files.len(), 44);
    for f in &files {
        let r = bin().arg("replay").arg(f).output().unwrap();
        assert!(r.status.success(), "{}: {}", f.display(), String::from_utf8_lossy(&r.stdout));
        assert!(String::from_utf8_lossy(&r.stdout).contains("identical"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn replay_catches_a_doctored_trace() {
    let dir = tmp("doctored");
    assert!(bin().args(["eval", "--traces"]).arg(&dir).output().unwrap().status.success());
    let f = dir.join("role.notes-append-shifted.jsonl");
    let text = std::fs::read_to_string(&f).unwrap();
    assert!(text.contains("Buy milk"));
    // Alter only a recorded *result* (what the app reported back), leaving the action alone:
    // replay re-runs the action, gets "Buy milk", and must notice the recording says otherwise.
    assert!(text.contains("\"after\":\"Buy milk\""));
    std::fs::write(&f, text.replace("\"after\":\"Buy milk\"", "\"after\":\"Buy beer\"")).unwrap();
    let r = bin().arg("replay").arg(&f).output().unwrap();
    assert!(!r.status.success());
    assert!(String::from_utf8_lossy(&r.stdout).contains("step"), "should name the differing steps");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn replay_refuses_files_it_cannot_honestly_replay() {
    let dir = tmp("refuse");
    std::fs::create_dir_all(&dir).unwrap();
    let real = dir.join("real.jsonl");
    std::fs::write(&real, "{\"format\":\"deskhand-trace\",\"version\":1,\"backend\":\"macos\",\"started_ms\":0}\n").unwrap();
    let r = bin().arg("replay").arg(&real).output().unwrap();
    assert!(!r.status.success());
    assert!(String::from_utf8_lossy(&r.stderr).contains("starting state"));

    let junk = dir.join("junk.jsonl");
    std::fs::write(&junk, "not a trace\n").unwrap();
    assert!(!bin().arg("replay").arg(&junk).output().unwrap().status.success());
    assert!(!bin().args(["replay", "/definitely/not/here.jsonl"]).output().unwrap().status.success());
    let _ = std::fs::remove_dir_all(&dir);
}
