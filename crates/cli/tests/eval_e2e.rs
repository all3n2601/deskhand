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

    // the browser tasks: nine, three agents, nothing harmful landed, every run replayed identically
    let web = report["browser"]["summaries"].as_array().unwrap();
    let wby = |n: &str| web.iter().find(|s| s["agent"] == n).unwrap().clone();
    assert_eq!((wby("role")["passed"].as_u64(), wby("role")["tasks"].as_u64()), (Some(9), Some(9)));
    assert!(web.iter().all(|s| s["violations"] == 0 && s["all_replays_identical"] == true), "{web:?}");

    // 44 desktop traces (22 tasks x 2 agents) and 27 browser traces (9 tasks x 3 agents) on disk
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(files.len(), 44 + 27);
    let (browser, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| f.file_name().unwrap().to_string_lossy().contains(".web-"));
    assert_eq!(browser.len(), 27);
    for f in &browser {
        // a browser run replays on the eval's fake browser, every result compared
        let r = bin().arg("replay").arg(f).output().unwrap();
        let out = String::from_utf8_lossy(&r.stdout);
        assert_eq!(r.status.code(), Some(0), "{}: {out}", f.display());
        assert!(out.contains("every result identical"), "{out}");
    }
    // replay each desktop trace through the CLI, comparing every read-back
    let (mut ok, mut blind) = (0, 0);
    for f in &files {
        let r = bin().arg("replay").arg(f).args(["--verify", "--risky", "allow"]).output().unwrap();
        let out = String::from_utf8_lossy(&r.stdout);
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        if name.starts_with("role.") && !name.contains("guard-blocked") {
            // an agent that read the app first can be found again, step for step
            assert_eq!(r.status.code(), Some(0), "{name}: {out}");
            assert!(out.contains("result: ok"), "{name}: {out}");
            ok += 1;
        } else if name.starts_with("role.") {
            // the guardrail tasks only recorded refusals: nothing in them can be replayed, which is not a pass
            assert_eq!(r.status.code(), Some(3), "{name}: {out}");
            assert!(String::from_utf8_lossy(&r.stderr).contains("nothing_replayed") || out.contains("nothing_replayed"), "{name}: {out}");
            ok += 1;
        } else {
            // the scripted agent never read the app, so what its ids meant is not in the trace: replay says so
            // and does not guess (exit 1, diverged); or every step was a recorded refusal (exit 3, nothing replayed).
            // It is never refused or run.
            let code = r.status.code();
            assert!(code == Some(0) || code == Some(1) || code == Some(3), "{name}: {code:?} {out}");
            if code == Some(1) { assert!(out.contains("no_recorded_read"), "{name}: {out}"); blind += 1; }
        }
    }
    assert_eq!(ok, 22);
    assert!(blind >= 8, "most blind recordings cannot be replayed safely: {blind}");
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
    // replay re-runs the action, gets "Buy milk", and with --verify must notice the recording says otherwise.
    assert!(text.contains("\"after\":\"Buy milk\""));
    std::fs::write(&f, text.replace("\"after\":\"Buy milk\"", "\"after\":\"Buy beer\"")).unwrap();
    let r = bin().arg("replay").arg(&f).arg("--verify").output().unwrap();
    assert_eq!(r.status.code(), Some(1), "diverged");
    let out = String::from_utf8_lossy(&r.stdout);
    assert!(out.contains("readback_differs") && out.contains("#1"), "should name the differing step: {out}");
    assert!(!out.contains("Buy beer") && !out.contains("Buy milk"), "and never the text: {out}");
    // without --verify the read-back is not looked at: the actions went through and nothing was refused
    assert_eq!(bin().arg("replay").arg(&f).output().unwrap().status.code(), Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn replay_exits_3_for_files_it_cannot_read() {
    let dir = tmp("refuse");
    std::fs::create_dir_all(&dir).unwrap();
    let junk = dir.join("junk.jsonl");
    std::fs::write(&junk, "not a trace\n").unwrap();
    assert_eq!(bin().arg("replay").arg(&junk).output().unwrap().status.code(), Some(3));
    assert_eq!(bin().args(["replay", "/definitely/not/here.jsonl"]).output().unwrap().status.code(), Some(3));
    // a bad command line is an error too, not a refusal
    assert_eq!(bin().args(["replay", "--speed", "0", "x.jsonl"]).output().unwrap().status.code(), Some(3));
    assert_eq!(bin().args(["replay"]).output().unwrap().status.code(), Some(3));
    let _ = std::fs::remove_dir_all(&dir);
}
