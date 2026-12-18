//! The real binary with the trust flags: `--max-*` limits, `--risky`, and `deskhand resume`.
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

/// Run `deskhand mcp --fake <flags>` over stdio, send these tool calls, and return (text, is_error) of each.
fn mcp_calls(flags: &[&str], calls: &[(&str, Value)]) -> Vec<(String, bool)> {
    let mut child = bin().arg("mcp").arg("--fake").args(flags).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut results = vec![];
    for (i, (name, args)) in calls.iter().enumerate() {
        writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": i + 1, "method": "tools/call", "params": {"name": name, "arguments": args}})).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        results.push((v["result"]["content"][0]["text"].as_str().unwrap().to_string(), v["result"]["isError"].as_bool().unwrap()));
    }
    drop(stdin);
    assert!(child.wait().unwrap().success());
    results
}

#[test]
fn the_action_limit_reaches_the_in_process_server_and_names_when_to_retry() {
    let press = json!({"app": "TextEdit", "id": "0.0"});
    let r = mcp_calls(&["--max-actions-per-minute", "1"], &[("press", press.clone()), ("press", press.clone()), ("read_tree", json!({"app": "TextEdit"}))]);
    assert!(!r[0].1, "{}", r[0].0);
    assert!(r[1].1 && r[1].0.contains("error: rate_limited") && r[1].0.contains("retry after"), "{}", r[1].0);
    assert!(!r[2].1, "reads are not actions");
    // without the flag there is no limit
    let r = mcp_calls(&[], &[("press", press.clone()), ("press", press.clone()), ("press", press)]);
    assert!(r.iter().all(|(_, e)| !e), "{r:?}");
}

#[test]
fn the_bytes_limit_and_the_flag_errors() {
    let r = mcp_calls(&["--max-read-bytes-per-minute", "10"], &[("read_tree", json!({"app": "TextEdit"})), ("read_tree", json!({"app": "TextEdit"}))]);
    assert!(!r[0].1 && r[1].1 && r[1].0.contains("rate_limited") && r[1].0.contains("bytes read per minute"), "{r:?}");
    for bad in [&["--risky", "sometimes"][..], &["--max-actions-per-minute", "0"][..]] {
        let o = bin().arg("mcp").arg("--fake").args(bad).output().unwrap();
        assert_eq!(o.status.code(), Some(2), "{bad:?}");
    }
    let o = bin().args(["doctor", "--fake", "--risky", "deny"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "client commands do not take server flags");
}

#[test]
fn a_daemon_applies_the_limit_per_session_and_resume_works_and_is_audited() {
    let sock = std::env::temp_dir().join(format!("dh-trust-e2e-{}.sock", std::process::id()));
    let audit = std::env::temp_dir().join(format!("dh-trust-e2e-{}.jsonl", std::process::id()));
    let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
    let s = sock.to_str().unwrap();
    let mut daemon = bin().args(["daemon", "--fake", "--max-actions-per-minute", "1", "--risky", "deny", "--socket", s, "--audit"]).arg(&audit).stderr(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(daemon.stderr.take().unwrap()).read_line(&mut line).unwrap();
    assert!(line.contains("listening"), "{line}");

    // each CLI call is its own session, so each has its own minute's allowance
    for _ in 0..2 {
        let o = bin().args(["press", "TextEdit", "0.0", "--socket", s]).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    // resume is accepted when nothing is stopped, and says so plainly
    let o = bin().args(["resume", "--socket", s]).output().unwrap();
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).contains("resumed"), "{}", String::from_utf8_lossy(&o.stdout));
    let log = std::fs::read_to_string(&audit).unwrap();
    assert!(log.contains("resume") && log.contains("was_stopped=false"), "{log}");
    // an MCP session in the same daemon gets its own allowance too, then hits it
    let mut m = bin().args(["mcp", "--socket", s]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut stdin = m.stdin.take().unwrap();
    let mut out = BufReader::new(m.stdout.take().unwrap());
    let mut ask = |id: u64| -> Value {
        writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "press", "arguments": {"app": "TextEdit", "id": "0.0"}}})).unwrap();
        stdin.flush().unwrap();
        let mut l = String::new();
        out.read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap()
    };
    assert_eq!(ask(1)["result"]["isError"], false);
    let r = ask(2);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(r["result"]["isError"] == true && text.contains("rate_limited") && text.contains("retry after"), "the hint crossed the daemon's socket: {text}");
    drop(stdin);
    let _ = m.wait();
    let _ = daemon.kill();
    let _ = daemon.wait();
    let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
}
