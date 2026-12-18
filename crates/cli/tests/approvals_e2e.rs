//! Approvals (R4.2) with the real binary: a fake-backend daemon that asks about TextEdit, an agent session, and the
//! person's side (`deskhand approvals ...`) on separate processes and connections.
use deskhand_core::{Action, Api, ElementId, ErrorCode};
use deskhand_rpc::Client;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

struct Daemon { child: Child, sock: PathBuf, audit: PathBuf, _stderr: BufReader<std::process::ChildStderr> }

impl Daemon {
    fn start(extra: &[&str]) -> Self {
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let sock = std::env::temp_dir().join(format!("dh-appr-{}-{n}.sock", std::process::id()));
        let audit = std::env::temp_dir().join(format!("dh-appr-{}-{n}.audit.jsonl", std::process::id()));
        let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
        let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).args(extra).stderr(Stdio::piped()).spawn().unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        stderr.read_line(&mut line).unwrap();
        assert!(line.contains("listening"), "daemon said: {line}");
        Daemon { child, sock, audit, _stderr: stderr }
    }

    fn cli(&self, args: &[&str]) -> (bool, String, String) {
        let o = bin().args(args).arg("--socket").arg(&self.sock).output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
    }

    fn agent(&self) -> Client { Client::connect_named(&self.sock, "agent").unwrap() }

    /// `deskhand approvals --watch`, which is what makes a connection an approver the daemon can ask.
    fn watcher(&self, count: &str) -> Child {
        bin().args(["approvals", "--watch", "--count", count, "--for", "20", "--socket"]).arg(&self.sock).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = (std::fs::remove_file(&self.sock), std::fs::remove_file(&self.audit));
    }
}

fn append(text: &str) -> Action { Action::AppendText(ElementId("0.1".into()), text.into()) }

/// Retry `act` until the daemon answers something other than `approval_denied`, which is what it says until the watcher
/// has connected (nobody to ask).
fn act_when_asked(c: &mut Client, a: &Action) -> ErrorCode {
    let t0 = Instant::now();
    loop {
        match c.act("TextEdit", a) {
            Err(ErrorCode::ApprovalDenied) if t0.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => return e,
            Ok(_) => panic!("the action ran without approval"),
        }
    }
}

#[test]
fn ask_with_nobody_watching_is_refused_and_with_a_watcher_it_waits_for_the_person() {
    let d = Daemon::start(&["--ask", "TextEdit"]);
    let mut agent = d.agent();
    // nobody connected: refused, not parked, and it says why
    assert_eq!(agent.act("TextEdit", &append("hello")).unwrap_err(), ErrorCode::ApprovalDenied);
    assert!(agent.error_detail().unwrap().contains("nobody is connected"));
    // the person starts a watcher
    let mut w = d.watcher("1");
    let e = act_when_asked(&mut agent, &append("hello"));
    assert_eq!(e, ErrorCode::ApprovalRequired);
    let notice = agent.approval_notice().expect("the wire carries the typed notice");
    assert!(notice.summary.contains("append 5 characters (\"hello\")") && notice.expires_in_ms > 100_000, "{notice:?}");
    // the watcher printed it, with the id to act on
    let mut line = String::new();
    BufReader::new(w.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert!(line.starts_with(&notice.id) && line.contains("append 5 characters"), "{line}");
    assert!(w.wait().unwrap().success(), "--count 1 stops after one request");
    // not run yet
    let (ok, out, _) = d.cli(&["tree", "TextEdit"]);
    assert!(ok && !out.contains("hello"), "{out}");
    // the person approves from another process; the agent repeats the call and it runs, once
    let mut keep = d.watcher("5"); // an approver stays connected while the decision is made
    std::thread::sleep(Duration::from_millis(300));
    let (ok, out, err) = d.cli(&["approvals", "approve", &notice.id, "--yes"]);
    assert!(ok, "{err}");
    assert!(out.contains(&format!("approved {}", notice.id)) && out.contains("good for one use"), "{out}");
    assert!(agent.act("TextEdit", &append("hello")).unwrap().verified);
    assert_eq!(agent.act("TextEdit", &append("hello")).unwrap_err(), ErrorCode::ApprovalRequired, "single use");
    let (_, out, _) = d.cli(&["tree", "TextEdit"]);
    assert_eq!(out.matches("hello").count(), 1, "{out}");
    let _ = keep.kill();
    let _ = keep.wait();
}

#[test]
fn deny_list_json_and_the_errors_the_person_can_get() {
    let d = Daemon::start(&["--ask-actions", "type_text"]);
    let mut keep = d.watcher("20");
    let mut agent = d.agent();
    let a = Action::TypeText("rm -rf".into());
    let t0 = Instant::now();
    while agent.act("TextEdit", &a).unwrap_err() != ErrorCode::ApprovalRequired { assert!(t0.elapsed() < Duration::from_secs(5)); std::thread::sleep(Duration::from_millis(25)); }
    let id = agent.approval_notice().unwrap().id;
    let (ok, out, err) = d.cli(&["approvals", "list"]);
    assert!(ok && out.contains(&id) && out.contains("type 6 characters") && out.contains("the policy asks about type_text"), "{out}{err}");
    let (ok, out, _) = d.cli(&["approvals", "list", "--json"]);
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!((v[0]["id"].as_str(), v[0]["state"].as_str()), (Some(id.as_str()), Some("pending")), "{out}");
    assert!(ok);
    let (ok, out, err) = d.cli(&["approvals", "deny", &id]);
    assert!(ok && out.starts_with(&format!("denied {id}")), "{out}{err}");
    assert_eq!(agent.act("TextEdit", &a).unwrap_err(), ErrorCode::ApprovalDenied);
    assert!(agent.error_detail().unwrap().contains("denied"));
    let (ok, _, err) = d.cli(&["approvals", "approve", &id, "--yes"]);
    assert!(!ok && err.contains("already decided"), "{err}");
    let (ok, _, err) = d.cli(&["approvals", "approve", "ap-99-000000", "--yes"]);
    assert!(!ok && err.contains("no such request"), "{err}");
    let (ok, out, _) = d.cli(&["approvals", "list"]);
    assert!(ok && out.contains("nothing is waiting"), "{out}");
    let _ = keep.kill();
    let _ = keep.wait();
}

#[test]
fn an_agents_own_connection_cannot_approve_and_the_audit_log_tells_the_whole_story() {
    let d = Daemon::start(&["--ask", "TextEdit"]);
    let mut keep = d.watcher("20");
    let mut agent = d.agent();
    assert_eq!(act_when_asked(&mut agent, &append("hello")), ErrorCode::ApprovalRequired);
    let id = agent.approval_notice().unwrap().id;
    // the agent's session tries to list and to approve its own request
    for (m, p) in [("approvals.list", serde_json::json!({})), ("approvals.decide", serde_json::json!({"id": id, "decision": "approve"}))] {
        assert_eq!(agent.call(m, p).unwrap_err(), ErrorCode::PolicyBlocked, "{m}");
    }
    assert_eq!(agent.act("TextEdit", &append("hello")).unwrap_err(), ErrorCode::ApprovalRequired, "still not approved");
    let (ok, _, err) = d.cli(&["approvals", "approve", &id, "--yes"]);
    assert!(ok, "{err}");
    agent.act("TextEdit", &append("hello")).unwrap();
    drop(agent);
    let _ = keep.kill();
    let _ = keep.wait();
    // wait for the daemon to have written the session's close, then read the log
    let t0 = Instant::now();
    let log = loop {
        let raw = std::fs::read_to_string(&d.audit).unwrap_or_default();
        if raw.contains("session.close") && raw.contains("approver.detach") { break raw; }
        assert!(t0.elapsed() < Duration::from_secs(5), "{raw}");
        std::thread::sleep(Duration::from_millis(20));
    };
    for ev in ["approver.attach", "approval.request", "approval.decision", "approval.used", "approver.detach"] { assert!(log.contains(&format!("\"event\":\"{ev}\"")), "{ev} in {log}"); }
    assert!(log.contains("\"event\":\"approvals.decide\"") && log.contains("policy_blocked"), "the agent's attempt is on the record: {log}");
    assert!(!log.contains("hello"), "the text is never logged: {log}");
    let decision = log.lines().find(|l| l.contains("approval.decision")).unwrap();
    assert!(decision.contains("by approver-") && decision.contains("client cli") && decision.contains("\"result\":\"approved\""), "{decision}");
    // the hash chain holds across all of it
    let o = bin().args(["audit", "--verify", "--audit"]).arg(&d.audit).output().unwrap();
    assert!(o.status.success() && String::from_utf8_lossy(&o.stdout).contains("hash chain intact"), "{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn approving_without_a_terminal_needs_yes_and_prints_what_is_approved() {
    let d = Daemon::start(&["--ask", "TextEdit"]);
    let mut keep = d.watcher("20");
    let mut agent = d.agent();
    let a = append("sure?");
    assert_eq!(act_when_asked(&mut agent, &a), ErrorCode::ApprovalRequired);
    let id = agent.approval_notice().unwrap().id;
    // stdin is not a terminal here: refused, with the summary printed, and nothing was approved
    let (ok, out, err) = d.cli(&["approvals", "approve", &id]);
    assert!(!ok && err.contains("--yes") && err.contains("terminal"), "{err}");
    assert!(out.contains("append 5 characters (\"sure?\")"), "the whole summary comes first: {out}");
    assert_eq!(agent.act("TextEdit", &a).unwrap_err(), ErrorCode::ApprovalRequired, "still waiting");
    let (ok, out, _) = d.cli(&["approvals", "approve", &id, "--yes"]);
    assert!(ok && out.matches("append 5 characters").count() == 2, "before and after: {out}");
    assert!(agent.act("TextEdit", &a).is_ok());
    let _ = keep.kill();
    let _ = keep.wait();
}

#[test]
fn json_output_is_one_json_document_and_nothing_else() {
    let d = Daemon::start(&["--ask", "TextEdit"]);
    let mut keep = d.watcher("20");
    let mut agent = d.agent();
    assert_eq!(act_when_asked(&mut agent, &append("one")), ErrorCode::ApprovalRequired);
    let id = agent.approval_notice().unwrap().id;
    let (ok, out, err) = d.cli(&["approvals", "approve", &id, "--yes", "--json"]);
    assert!(ok, "{err}");
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("stdout is not one JSON document ({e}): {out:?}"));
    assert_eq!((v["id"].as_str(), v["state"].as_str()), (Some(id.as_str()), Some("approved")));
    assert!(err.contains("append 3 characters"), "the summary that was approved went to stderr: {err}");
    let (ok, out, _) = d.cli(&["approvals", "list", "--json"]);
    assert!(ok && serde_json::from_str::<serde_json::Value>(out.trim()).is_ok(), "{out}");
    let _ = keep.kill();
    let _ = keep.wait();
}

#[test]
fn a_bad_policy_file_stops_the_daemon_and_a_good_one_asks() {
    let dir = std::env::temp_dir();
    let bad = dir.join(format!("dh-appr-bad-{}.json", std::process::id()));
    std::fs::write(&bad, r#"{"ask":{"apps":["TextEdit"],"action":["press"]}}"#).unwrap();
    let sock = dir.join(format!("dh-appr-badsock-{}.sock", std::process::id()));
    let o = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--policy-file").arg(&bad).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stderr).contains("not a valid policy file") && !sock.exists());
    let good = dir.join(format!("dh-appr-good-{}.json", std::process::id()));
    std::fs::write(&good, r#"{"ask":{"apps":["TextEdit"]}}"#).unwrap();
    let d = Daemon::start(&["--policy-file", good.to_str().unwrap()]);
    let mut agent = d.agent();
    assert_eq!(agent.act("TextEdit", &append("x")).unwrap_err(), ErrorCode::ApprovalDenied, "asked about, and nobody to ask");
    let _ = (std::fs::remove_file(&bad), std::fs::remove_file(&good));
}

#[test]
fn an_in_process_server_has_nobody_to_ask_so_it_refuses() {
    use std::io::Write;
    let mut child = bin().args(["mcp", "--fake", "--ask", "TextEdit"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}", serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "press", "arguments": {"app": "TextEdit", "id": "0.0"}}})).unwrap();
    drop(stdin);
    let o = child.wait_with_output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("approval_denied") && out.contains("nobody is connected"), "{out}");
    assert!(String::from_utf8_lossy(&o.stderr).contains("nobody who can approve"));
}
