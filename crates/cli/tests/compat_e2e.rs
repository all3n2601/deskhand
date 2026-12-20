//! `deskhand mcp --compat` against a real daemon (the fake app): the old names and shapes reach the engine, and what
//! the daemon decides (policy, audit) applies to them.
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

struct Daemon { child: Child, sock: PathBuf, audit: PathBuf, _stderr: BufReader<std::process::ChildStderr> }

impl Daemon {
    fn start(tag: &str, extra: &[&str]) -> Self {
        let id = format!("dh-cmp-{}-{tag}", std::process::id());
        let sock = std::env::temp_dir().join(format!("{id}.sock"));
        let audit = std::env::temp_dir().join(format!("{id}.audit.jsonl"));
        let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
        let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).args(extra).stderr(Stdio::piped()).spawn().unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        stderr.read_line(&mut line).unwrap();
        assert!(line.contains("listening"), "daemon said: {line}");
        Daemon { child, sock, audit, _stderr: stderr }
    }

    /// Send these tool calls to `mcp --compat` and return (is_error, text) of each, in order.
    fn session(&self, calls: &[(&str, serde_json::Value)]) -> Vec<(bool, String)> {
        let mut c = bin().args(["mcp", "--compat", "--socket"]).arg(&self.sock).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut input = c.stdin.take().unwrap();
        let mut lines = vec![
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#.to_string(),
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_string(),
        ];
        for (i, (name, args)) in calls.iter().enumerate() {
            lines.push(serde_json::json!({"jsonrpc": "2.0", "id": 10 + i, "method": "tools/call", "params": {"name": name, "arguments": args}}).to_string());
        }
        input.write_all((lines.join("\n") + "\n").as_bytes()).unwrap();
        drop(input);
        let out = c.wait_with_output().unwrap();
        let mut got = vec![];
        for l in String::from_utf8_lossy(&out.stdout).lines() {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            if v["id"].as_u64().is_some_and(|i| i >= 10) {
                got.push((v["result"]["isError"].as_bool().unwrap_or(false), v["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string()));
            }
        }
        assert_eq!(got.len(), calls.len(), "one answer per call");
        got
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = (std::fs::remove_file(&self.sock), std::fs::remove_file(&self.audit));
    }
}

#[test]
fn old_names_reach_the_engine_through_the_daemon_and_are_audited() {
    let d = Daemon::start("run", &[]);
    let r = d.session(&[
        ("get_app_state", serde_json::json!({"app": "TextEdit"})),
        ("set_value", serde_json::json!({"element_id": "e4", "value": "via compat"})),
        ("edit_text", serde_json::json!({"element_id": "e4", "text": "!", "mode": "append", "return_state": true, "state_query": "TextArea"})),
        ("browser_upload_file", serde_json::json!({"tab_id": 1, "files": ["x"]})),
    ]);
    assert!(!r[0].0 && r[0].1.contains("TextArea"), "{:?}", r[0]);
    assert!(!r[1].0 && r[1].1.contains("verified"), "{:?}", r[1]);
    assert!(!r[2].0 && r[2].1.contains("via compat!"), "{:?}", r[2]);
    assert!(r[3].0 && r[3].1.contains("unsupported"), "{:?}", r[3]);
    let audit = std::fs::read_to_string(&d.audit).unwrap_or_default();
    assert!(audit.contains("set_value") || audit.contains("SetValue"), "the daemon saw the write: {audit}");
    assert!(!audit.contains("via compat"), "typed text is never in the audit log: {audit}");
}

#[test]
fn the_daemons_policy_applies_to_the_old_names() {
    let d = Daemon::start("deny", &["--deny", "TextEdit"]);
    let r = d.session(&[("get_app_state", serde_json::json!({"app": "TextEdit"})), ("screenshot", serde_json::json!({"app": "TextEdit"}))]);
    for (err, text) in r {
        assert!(err && text.contains("policy_blocked"), "{text}");
    }
}
