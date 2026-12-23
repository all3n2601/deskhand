//! Policy hot reload and the capability matrix (R4.1) with the real binary on the fake backend: a daemon and an in-process
//! `deskhand mcp` pick up an edited policy file without a restart, an invalid edit blocks everything until it is fixed, every
//! reload is in the daemon's audit log with its old and new hash, and `deskhand policy explain` says why.
use deskhand_core::{Api, ErrorCode};
use deskhand_rpc::Client;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

fn tmp(ext: &str) -> PathBuf {
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let p = std::env::temp_dir().join(format!("dh-polrl-{}-{n}.{ext}", std::process::id()));
    let _ = std::fs::remove_file(&p);
    p
}

/// Save the way an editor that saves atomically does: a new file renamed over the old one.
fn save(path: &Path, body: &str) {
    let t = path.with_extension("tmp");
    std::fs::write(&t, body).unwrap();
    std::fs::rename(&t, path).unwrap();
}

/// Wait (up to 5 s) until `f` is true.
fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(5), "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

struct Daemon { child: Child, sock: PathBuf, audit: PathBuf }

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = (std::fs::remove_file(&self.sock), std::fs::remove_file(&self.audit));
    }
}

fn daemon(policy: &Path) -> Daemon {
    let (sock, audit) = (tmp("sock"), tmp("audit.jsonl"));
    let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).arg("--policy-file").arg(policy)
        .env("DESKHAND_POLICY_POLL_MS", "50").stderr(Stdio::piped()).spawn().unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    assert!(line.contains("listening"), "daemon said: {line}");
    // keep reading stderr so the daemon never blocks on a full pipe
    std::thread::spawn(move || { let mut l = String::new(); while stderr.read_line(&mut l).is_ok_and(|n| n > 0) { l.clear(); } });
    Daemon { child, sock, audit }
}

fn reloads(audit: &Path) -> Vec<Value> {
    std::fs::read_to_string(audit).unwrap_or_default().lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["event"] == "policy.reload").collect()
}

#[test]
fn the_daemon_reloads_an_edited_policy_file_and_an_invalid_edit_blocks_everything() {
    let policy = tmp("json");
    save(&policy, r#"{"deny":[]}"#);
    let d = daemon(&policy);
    let mut agent = Client::connect_named(&d.sock, "agent").unwrap();
    assert!(agent.tree("TextEdit").is_ok(), "allowed at start");
    // a valid edit: reading TextEdit is now denied, without a restart
    save(&policy, r#"{"version":2,"capabilities":{"read":"deny"}}"#);
    eventually("the read capability to be denied", || agent.tree("TextEdit").err() == Some(ErrorCode::PolicyBlocked));
    assert!(agent.error_detail().unwrap_or_default().contains("read capability"));
    // an invalid edit: everything stays blocked (not the previous rules, not "no rules")
    save(&policy, r#"{"deny":[}"#);
    eventually("the invalid edit to be written down", || reloads(&d.audit).len() >= 2);
    assert_eq!(agent.tree("TextEdit").err(), Some(ErrorCode::PolicyBlocked));
    // fixed: back to work
    save(&policy, r#"{"deny":[]}"#);
    eventually("the fixed file to allow reads again", || agent.tree("TextEdit").is_ok());
    // every reload is in the audit log, chained old -> new
    let r = reloads(&d.audit);
    assert_eq!(r.len(), 3, "{r:?}");
    let detail = |i: usize| r[i]["detail"].as_str().unwrap().to_string();
    assert!(detail(0).contains("applied") && detail(0).contains("read=deny"), "{}", detail(0));
    assert!(detail(1).contains("invalid") && r[1]["result"] == "policy_blocked", "{}", detail(1));
    assert!(detail(2).contains("applied") && r[2]["result"] == "ok");
    let new_of = |i: usize| detail(i).split(" new=").nth(1).unwrap().split(' ').next().unwrap().to_string();
    let old_of = |i: usize| detail(i).split(" old=").nth(1).unwrap().split(' ').next().unwrap().to_string();
    assert_eq!(old_of(1), new_of(0));
    assert_eq!(old_of(2), new_of(1));
    // the chain of the audit log still verifies with the reload lines in it
    let o = bin().args(["audit", "--verify", "--audit"]).arg(&d.audit).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let _ = std::fs::remove_file(&policy);
}

#[test]
fn an_in_process_mcp_reloads_before_the_next_request() {
    let policy = tmp("json");
    save(&policy, r#"{"deny":[]}"#);
    let mut child = bin().arg("mcp").arg("--fake").arg("--policy-file").arg(&policy).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut id = 0;
    let mut call = |name: &str, args: Value| -> (String, bool) {
        id += 1;
        writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}})).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        (v["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), v["result"]["isError"].as_bool().unwrap_or(false))
    };
    let (t, e) = call("read_tree", json!({"app": "TextEdit"}));
    assert!(!e, "{t}");
    save(&policy, r#"{"version":2,"capabilities":{"apps":{"TextEdit":{"read":"deny"}}}}"#);
    let (t, e) = call("read_tree", json!({"app": "TextEdit"}));
    assert!(e && t.contains("policy_blocked") && t.contains("read capability"), "the very next request is judged by the new file: {t}");
    save(&policy, "not json");
    let (t, e) = call("read_tree", json!({"app": "TextEdit"}));
    assert!(e && t.contains("policy_blocked"), "{t}");
    save(&policy, "{}");
    let (t, e) = call("read_tree", json!({"app": "TextEdit"}));
    assert!(!e, "{t}");
    drop(stdin);
    assert!(child.wait().unwrap().success());
    let mut err = String::new();
    std::io::Read::read_to_string(child.stderr.as_mut().unwrap(), &mut err).unwrap();
    assert_eq!(err.matches("policy: reloaded").count(), 2, "{err}");
    assert_eq!(err.matches("error: policy:").count(), 1, "{err}");
    let _ = std::fs::remove_file(&policy);
}

#[test]
fn policy_explain_and_check_say_how_the_file_decides() {
    let policy = tmp("json");
    std::fs::write(&policy, r#"{"version":2,"capabilities":{"screenshot":"ask","apps":{"Mail":{"screenshot":"deny"}}}}"#).unwrap();
    let o = bin().args(["policy", "explain", "Mail", "screenshot", "--policy-file"]).arg(&policy).output().unwrap();
    let s = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success() && s.contains("Mail / screenshot: deny") && s.contains("capabilities.apps[Mail].screenshot = deny"), "{s}");
    let o = bin().args(["policy", "check", "--policy-file"]).arg(&policy).output().unwrap();
    assert!(o.status.success() && String::from_utf8_lossy(&o.stdout).contains("screenshot=ask"));
    std::fs::write(&policy, r#"{"capabilities":{"screenshot":"ask"}}"#).unwrap();
    let o = bin().args(["policy", "check", "--policy-file"]).arg(&policy).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("version"), "a v1 file with capabilities is refused");
    let _ = std::fs::remove_file(&policy);
}

#[test]
fn no_policy_reload_reads_the_file_once() {
    let policy = tmp("json");
    save(&policy, r#"{"deny":[]}"#);
    let mut child = bin().arg("mcp").arg("--fake").arg("--policy-file").arg(&policy).arg("--no-policy-reload").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    // the server is up (it has read the file) once it answers
    writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": 0, "method": "tools/list", "params": {}})).unwrap();
    stdin.flush().unwrap();
    let mut first = String::new();
    out.read_line(&mut first).unwrap();
    save(&policy, r#"{"deny":["TextEdit"]}"#);
    writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "read_tree", "arguments": {"app": "TextEdit"}}})).unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["result"]["isError"], json!(false), "the edit is not read: {line}");
    drop(stdin);
    assert!(child.wait().unwrap().success());
    let o = bin().args(["daemon", "--fake", "--no-policy-reload"]).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("--no-policy-reload only applies"), "needs a policy file");
    let _ = std::fs::remove_file(&policy);
}
