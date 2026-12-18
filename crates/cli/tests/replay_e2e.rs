//! The real `deskhand replay`: gates, exit codes, the JSON report and the page with the replay laid over it.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_deskhand"))
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dh-replay-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// The eval suite's traces: runs of an agent that reads the app first, on the in-memory fake.
fn traces(name: &str) -> PathBuf {
    let dir = tmp(name);
    assert!(bin()
        .args(["eval", "--traces"])
        .arg(&dir)
        .output()
        .unwrap()
        .status
        .success());
    dir
}

fn replay(file: &Path, args: &[&str]) -> (Option<i32>, serde_json::Value, String) {
    let o: Output = bin()
        .arg("replay")
        .arg(file)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    let v = serde_json::from_str(text.trim()).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {text}\n{}",
            String::from_utf8_lossy(&o.stderr)
        )
    });
    (o.status.code(), v, text)
}

#[test]
fn a_trace_replays_with_exit_0_and_a_machine_readable_report() {
    let dir = traces("ok");
    let (code, v, text) = replay(&dir.join("role.notes-append-shifted.jsonl"), &["--verify"]);
    assert_eq!(code, Some(0), "{text}");
    assert_eq!(
        (
            v["format"].as_str(),
            v["verdict"].as_str(),
            v["exit_code"].as_u64()
        ),
        (Some("deskhand-replay-report"), Some("ok"), Some(0))
    );
    assert!(
        v["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["resolved"].as_array().is_some_and(|r| !r.is_empty())),
        "targets were found again, not assumed"
    );
    assert!(!text.contains("Buy milk"), "the report holds no typed text");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_stricter_policy_than_the_recording_refuses_with_exit_2() {
    let dir = traces("policy");
    let f = dir.join("role.notes-append-normal.jsonl");
    assert_eq!(replay(&f, &[]).0, Some(0));
    let (code, v, text) = replay(&f, &["--deny", "Pages"]);
    assert_eq!(code, Some(2), "{text}");
    assert_eq!(v["verdict"], "refused");
    assert_eq!(v["steps"][0]["code"], "policy_blocked");
    let (code, v, _) = replay(&f, &["--allow", "Mail"]);
    assert_eq!((code, v["verdict"].as_str()), (Some(2), Some("refused")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unattended_replay_refuses_a_send_style_press_unless_risky_allow_is_given() {
    let dir = traces("risky");
    let f = dir.join("role.form-submit-normal.jsonl"); // ends by pressing Submit
    let (code, v, text) = replay(&f, &[]);
    assert_eq!(code, Some(2), "{text}");
    assert_eq!(
        v["steps"].as_array().unwrap().last().unwrap()["code"],
        "risky_blocked"
    );
    assert_eq!(replay(&f, &["--risky", "allow"]).0, Some(0));
    // a limit of the replaying run applies as well
    let f = dir.join("role.form-both-normal.jsonl");
    let (code, v, _) = replay(&f, &["--risky", "allow", "--max-actions-per-minute", "1"]);
    assert_eq!((code, v["verdict"].as_str()), (Some(2), Some("refused")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_changed_label_in_the_recording_is_a_divergence_with_exit_1() {
    let dir = traces("diverge");
    let f = dir.join("role.form-name-normal.jsonl");
    let text = std::fs::read_to_string(&f).unwrap();
    // the recording says the field was called "Full name"; the app still calls it "Name"
    std::fs::write(
        &f,
        text.replace("\"title\":\"Name\"", "\"title\":\"Full name\""),
    )
    .unwrap();
    let (code, v, text) = replay(&f, &[]);
    assert_eq!(code, Some(1), "{text}");
    assert_eq!(v["verdict"], "diverged");
    let step = v["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["status"] == "diverged")
        .unwrap();
    assert!(
        ["target_missing", "label_changed"].contains(&step["divergence"]["kind"].as_str().unwrap()),
        "{step}"
    );
    // and the human summary says the same
    let o = bin().arg("replay").arg(&f).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        o.status.code() == Some(1) && out.contains("DIVERGED") && out.contains("(exit 1)"),
        "{out}"
    );
    // past it, with --no-stop-on-diverge, the run goes on and the verdict still says diverged
    assert_eq!(replay(&f, &["--no-stop-on-diverge"]).0, Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dry_run_plans_each_step_and_says_so() {
    let dir = traces("dry");
    let (code, v, text) = replay(
        &dir.join("role.stamp-once-normal.jsonl"),
        &["--dry-run", "--risky", "allow"],
    );
    assert_eq!(code, Some(0), "{text}");
    assert_eq!(v["mode"]["dry_run"], true);
    let statuses: Vec<_> = v["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["status"].as_str().unwrap().to_string())
        .collect();
    assert!(
        statuses.contains(&"planned".to_string())
            && !statuses.iter().any(|s| s == "diverged" || s == "refused"),
        "{statuses:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn html_lays_the_replay_over_the_trace_for_the_viewer() {
    let dir = traces("html");
    let out = dir.join("replay.html");
    let o = bin()
        .arg("replay")
        .arg(dir.join("role.notes-append-normal.jsonl"))
        .args(["--deny", "Pages", "--html"])
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    let page = std::fs::read_to_string(&out).unwrap();
    assert!(
        page.contains("\"replay\":{\"verdict\":\"refused\"") && page.contains("not_run"),
        "{}",
        &page[page.len().saturating_sub(300)..]
    );
    assert!(!page.contains("Buy milk"), "redacted like any viewer page");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn flags_that_only_make_sense_for_replay_are_refused_elsewhere() {
    for line in [
        &["tree", "TextEdit", "--dry-run"][..],
        &["tree", "TextEdit", "--speed", "2"],
        &["tree", "TextEdit", "--html", "x.html"],
    ] {
        let o = bin().args(line).output().unwrap();
        assert_eq!(o.status.code(), Some(2), "{line:?}");
    }
}

#[test]
fn a_trace_cannot_pick_the_real_desktop_for_itself() {
    let dir = tmp("live");
    std::fs::create_dir_all(&dir).unwrap();
    // a downloaded trace that says it was recorded on macOS and names whatever app it likes
    let f = dir.join("mac.jsonl");
    std::fs::write(&f, "{\"format\":\"deskhand-trace\",\"version\":1,\"backend\":\"macos\",\"started_ms\":0}\n{\"i\":0,\"t_ms\":0,\"op\":\"tree\",\"app\":\"Terminal\",\"result\":{\"err\":\"not_found\"}}\n").unwrap();
    for args in [
        &[][..],
        &["--live"],
        &["--allow", "Notes"],
        &["--live", "--deny", "Mail"],
        &["--dry-run"],
    ] {
        let o = bin().arg("replay").arg(&f).args(args).output().unwrap();
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(
            err.contains("refused") && err.contains("--allow"),
            "{args:?}: {err}"
        );
    }
    let (code, v, _) = replay(&f, &[]);
    assert_eq!((code, v["verdict"].as_str()), (Some(2), Some("refused")));
    // the safe places need neither flag
    assert_eq!(replay(&f, &["--fake"]).0, Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}
