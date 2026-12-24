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
    fn start(extra: &[&str]) -> Self { Self::start_env(extra, &[]) }

    fn start_env(extra: &[&str], env: &[(&str, &str)]) -> Self {
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let sock = std::env::temp_dir().join(format!("dh-appr-{}-{n}.sock", std::process::id()));
        let audit = std::env::temp_dir().join(format!("dh-appr-{}-{n}.audit.jsonl", std::process::id()));
        let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
        let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).args(extra).envs(env.iter().copied()).stderr(Stdio::piped()).spawn().unwrap();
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

// ---- prompt mode: the daemon asks the person itself and takes no decision from the socket ----

/// Repeat `a` until it stops saying `approval_required` (the dialog has not been answered yet).
fn act_until_decided(c: &mut Client, a: &Action) -> Result<(), ErrorCode> {
    let t0 = Instant::now();
    loop {
        match c.act("TextEdit", a) {
            Err(ErrorCode::ApprovalRequired) if t0.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(100)),
            Ok(_) => return Ok(()),
            Err(e) => return Err(e),
        }
    }
}

#[test]
fn in_prompt_mode_the_dialog_decides_and_the_socket_cannot() {
    let d = Daemon::start_env(&["--ask", "TextEdit", "--approver", "prompt"], &[("DESKHAND_TEST_DIALOG", "approve"), ("DESKHAND_TEST_DIALOG_DELAY_MS", "1500")]); // still up while the socket tries
    let mut agent = d.agent();
    // the prompt is the approver, so the ask is parked at once (not refused for want of one)
    assert_eq!(agent.act("TextEdit", &append("hello")).unwrap_err(), ErrorCode::ApprovalRequired);
    let id = agent.approval_notice().unwrap().id;
    // a person's CLI over the socket is not the decider, whatever it says
    let (ok, _, err) = d.cli(&["approvals", "approve", &id, "--yes"]);
    assert!(!ok && err.contains("on-screen prompt"), "{err}");
    let (ok, _, err) = d.cli(&["approvals", "deny", &id]);
    assert!(!ok && err.contains("on-screen prompt"), "{err}");
    // the dialog said yes: the agent's repeat goes through, once
    assert_eq!(act_until_decided(&mut agent, &append("hello")), Ok(()));
    assert_eq!(agent.act("TextEdit", &append("hello")).unwrap_err(), ErrorCode::ApprovalRequired, "single use");
    // the refusals and the dialog's decision are on the record
    let log = std::fs::read_to_string(&d.audit).unwrap();
    assert!(log.contains("approval.decision") && log.contains("client prompt") && log.contains("takes decisions from its on-screen prompt only"), "{log}");
}

#[test]
fn a_no_in_the_dialog_is_a_no_and_the_dialog_app_is_off_limits_to_the_agent() {
    let d = Daemon::start_env(&["--ask", "TextEdit", "--approver", "prompt"], &[("DESKHAND_TEST_DIALOG", "deny")]);
    let mut agent = d.agent();
    assert_eq!(agent.act("TextEdit", &append("hello")).unwrap_err(), ErrorCode::ApprovalRequired);
    assert_eq!(act_until_decided(&mut agent, &append("hello")), Err(ErrorCode::ApprovalDenied));
    // deskhand's own tools can neither read the dialog nor press its buttons
    for app in ["osascript", "OSAScript"] {
        assert_eq!(agent.tree(app).unwrap_err(), ErrorCode::PolicyBlocked, "{app}");
    }
}

#[test]
fn a_dialog_that_cannot_be_shown_denies_and_then_ask_is_refused_outright() {
    let d = Daemon::start_env(&["--ask", "TextEdit", "--approver", "prompt"], &[("DESKHAND_TEST_DIALOG", "fail")]);
    let mut agent = d.agent();
    let t0 = Instant::now();
    let (mut seen_denied, mut n) = (false, 0);
    while t0.elapsed() < Duration::from_secs(15) {
        n += 1; // a request that was denied stays denied, so each try is a new one
        match agent.act("TextEdit", &append(&format!("x{n}"))) {
            Err(ErrorCode::ApprovalRequired) => {}
            Err(ErrorCode::ApprovalDenied) => seen_denied = true,
            other => panic!("{other:?}"),
        }
        std::thread::sleep(Duration::from_millis(100));
        if seen_denied && agent.error_detail().is_some_and(|d| d.contains("nobody is connected")) { return; }
    }
    panic!("never reached a daemon that refuses ask for want of a working prompt");
}

#[test]
fn prompt_mode_has_to_be_asked_for_where_it_means_something() {
    // no dialog can be shown here, or the fake daemon was not told what to answer: it refuses to start, not to ask nobody
    let o = bin().args(["daemon", "--fake", "--ask", "TextEdit", "--approver", "prompt", "--socket"]).arg(std::env::temp_dir().join("dh-appr-nostart.sock")).arg("--audit").arg(std::env::temp_dir().join("dh-appr-nostart.jsonl")).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("DESKHAND_TEST_DIALOG"), "{}", String::from_utf8_lossy(&o.stderr));
    let o = bin().args(["mcp", "--fake", "--approver", "prompt"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stderr).contains("only apply to `daemon`"));
    let o = bin().args(["daemon", "--fake", "--approver", "maybe"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn auth_mode_decides_like_the_prompt_and_hides_the_authentication_processes_from_sessions() {
    let d = Daemon::start_env(&["--ask", "TextEdit", "--approver", "auth"], &[("DESKHAND_TEST_DIALOG", "approve"), ("DESKHAND_TEST_DIALOG_DELAY_MS", "1500")]);
    let mut agent = d.agent();
    assert_eq!(agent.act("TextEdit", &append("hello")).unwrap_err(), ErrorCode::ApprovalRequired);
    let id = agent.approval_notice().unwrap().id;
    let (ok, _, err) = d.cli(&["approvals", "approve", &id, "--yes"]);
    assert!(!ok && err.contains("on-screen prompt"), "the socket cannot decide in auth mode either: {err}");
    assert_eq!(act_until_decided(&mut agent, &append("hello")), Ok(()));
    for app in ["coreautha", "SecurityAgent", "LocalAuthenticationRemoteService", "osascript"] {
        assert_eq!(agent.tree(app).unwrap_err(), ErrorCode::PolicyBlocked, "{app}");
    }
    let o = bin().args(["mcp", "--fake", "--approver", "auth"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn foreground_ask_holds_a_click_on_an_app_behind_until_the_person_approves_and_the_log_has_the_bring_forward() {
    // the fake daemon's front app is Terminal, so a pointer action on TextEdit needs it brought forward
    let d = Daemon::start(&["--foreground", "ask"]);
    let mut keep = d.watcher("20");
    let mut agent = d.agent();
    let click = Action::Pointer(deskhand_core::Pointer::Click { at: deskhand_core::Spot::Point { x: 10, y: 20 }, button: deskhand_core::Button::Left, count: 1 });
    assert_eq!(act_when_asked(&mut agent, &click), ErrorCode::ApprovalRequired);
    let notice = agent.approval_notice().unwrap();
    assert!(notice.summary.contains("TextEdit") && notice.summary.contains("Terminal") && notice.summary.contains("click"), "{notice:?}");
    let (ok, _, err) = d.cli(&["approvals", "approve", &notice.id, "--yes"]);
    assert!(ok, "{err}");
    let o = agent.act("TextEdit", &click).unwrap();
    assert!(o.summary.contains("[foreground: brought TextEdit forward for this action (--foreground ask); the front was handed back to Terminal]"), "{}", o.summary);
    assert_eq!(agent.act("TextEdit", &click).unwrap_err(), ErrorCode::ApprovalRequired, "one approval, one use");
    drop(agent);
    let _ = keep.kill();
    let _ = keep.wait();
    let t0 = Instant::now();
    let log = loop {
        let raw = std::fs::read_to_string(&d.audit).unwrap_or_default();
        if raw.contains("session.close") { break raw; }
        assert!(t0.elapsed() < Duration::from_secs(5), "{raw}");
        std::thread::sleep(Duration::from_millis(20));
    };
    let line = log.lines().find(|l| l.contains("\"event\":\"foreground.bring\"")).unwrap_or_else(|| panic!("{log}"));
    assert!(line.contains("\"result\":\"ok\"") && line.contains("Terminal"), "{line}");
    // and a client cannot set the daemon's rule
    let o = bin().args(["mcp", "--foreground", "allow", "--socket"]).arg(&d.sock).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("daemon"), "{}", String::from_utf8_lossy(&o.stderr));
}

// ---- notify mode: OS notifications inform the person; socket decisions stay open ----

#[test]
fn notify_mode_emits_notification_leaves_socket_decisions_open_and_detaches_on_repeated_failure() {
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let out_file = std::env::temp_dir().join(format!("dh-notify-{}-{n}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&out_file);
    let d = Daemon::start_env(
        &["--ask", "TextEdit", "--approver", "notify"],
        &[("DESKHAND_TEST_NOTIFY", "ok"), ("DESKHAND_TEST_NOTIFY_OUT", out_file.to_str().unwrap())],
    );
    let mut agent = d.agent();
    assert_eq!(agent.act("TextEdit", &append("hello")).unwrap_err(), ErrorCode::ApprovalRequired);
    let id = agent.approval_notice().unwrap().id;
    let t0 = Instant::now();
    let line = loop {
        let raw = std::fs::read_to_string(&out_file).unwrap_or_default();
        if let Some(l) = raw.lines().next() { break l.to_string(); }
        assert!(t0.elapsed() < Duration::from_secs(5), "no notification emitted");
        std::thread::sleep(Duration::from_millis(25));
    };
    let v: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["approval_id"].as_str(), Some(id.as_str()));
    assert!(v["body"].as_str().unwrap().contains(&format!("deskhand approvals approve {id}")), "{v}");
    // A notification alone cannot approve; the person still decides over the socket.
    let (ok, _, err) = d.cli(&["approvals", "approve", &id, "--yes"]);
    assert!(ok, "{err}");
    assert!(agent.act("TextEdit", &append("hello")).unwrap().verified);
    assert_eq!(agent.act("TextEdit", &append("hello")).unwrap_err(), ErrorCode::ApprovalRequired);
    let log = std::fs::read_to_string(&d.audit).unwrap();
    assert!(log.contains("approver.attach") && log.contains("client=notify"), "{log}");
    drop(agent);
    drop(d);
    let _ = std::fs::remove_file(&out_file);

    // Repeated notification failures detach the notifier so ask fails closed.
    let d = Daemon::start_env(&["--ask", "TextEdit", "--approver", "notify"], &[("DESKHAND_TEST_NOTIFY", "fail")]);
    let mut agent = d.agent();
    let t0 = Instant::now();
    let mut i = 0;
    while t0.elapsed() < Duration::from_secs(10) {
        i += 1;
        let _ = agent.act("TextEdit", &append(&format!("n{i}")));
        if agent.error_detail().is_some_and(|m| m.contains("nobody is connected")) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("notifier never detached after repeated failures");
}

#[test]
fn notify_mode_validates_command_and_fake_env() {
    let o = bin().args(["mcp", "--fake", "--approver", "notify"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", String::from_utf8_lossy(&o.stderr));
    let o = bin().args(["daemon", "--fake", "--ask", "TextEdit", "--approver", "notify", "--socket"]).arg(std::env::temp_dir().join("dh-notify-nostart.sock")).arg("--audit").arg(std::env::temp_dir().join("dh-notify-nostart.jsonl")).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("DESKHAND_TEST_NOTIFY"));
}

#[test]
fn mcp_daemon_elicits_over_stdio_and_respects_prompt_only_daemon() {
    use std::io::Write;
    let d = Daemon::start(&["--ask", "TextEdit"]);
    let mut mcp = bin().args(["mcp", "--daemon", "--elicit-approvals", "--socket"]).arg(&d.sock)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let mut stdout = BufReader::new(mcp.stdout.take().unwrap());
    let mut send = |v: serde_json::Value| { writeln!(stdin, "{v}").unwrap(); stdin.flush().unwrap(); };
    let mut recv = || { let mut s = String::new(); assert!(stdout.read_line(&mut s).unwrap() > 0); serde_json::from_str::<serde_json::Value>(&s).unwrap() };

    send(serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}}
    }));
    assert_eq!(recv()["result"]["protocolVersion"], "2025-11-25");

    // the elicitation approver decides for its own session only: another agent's ask is refused at once, not parked
    let mut other = d.agent();
    assert_eq!(other.act("TextEdit", &append("other")).unwrap_err(), ErrorCode::ApprovalDenied);
    assert!(other.error_detail().unwrap().contains("nobody is connected"), "{:?}", other.error_detail());
    other.release("TextEdit").unwrap();

    send(serde_json::json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "append_text", "arguments": {"app": "TextEdit", "id": "0.1", "text": "elicited"}}
    }));
    let elicit = recv();
    assert_eq!(elicit["method"], "elicitation/create", "{elicit}");
    assert_eq!(elicit["params"]["mode"], "form");
    send(serde_json::json!({
        "jsonrpc": "2.0", "id": elicit["id"],
        "result": {"action": "accept", "content": {"decision": "approve", "reason": "e2e ok"}}
    }));
    let res = recv();
    assert_eq!(res["id"], 2);
    assert_eq!(res["result"]["isError"], false, "{res}");
    drop(stdin);
    assert!(mcp.wait().unwrap().success());

    let log = std::fs::read_to_string(&d.audit).unwrap();
    assert!(log.contains("client=mcp-elicitation") && log.contains(r#"reason=\"e2e ok\""#) && log.contains("approval.used"), "{log}");
    assert!(!log.contains("elicited"), "typed text must never appear in audit log: {log}");
    let vo = bin().args(["audit", "--verify", "--audit"]).arg(&d.audit).output().unwrap();
    assert!(vo.status.success(), "{}", String::from_utf8_lossy(&vo.stdout));
    drop(d);

    // Against a --approver prompt daemon, mcp --daemon must NOT elicit and falls back to approval_required.
    let d = Daemon::start_env(&["--ask", "TextEdit", "--approver", "prompt"], &[("DESKHAND_TEST_DIALOG", "deny"), ("DESKHAND_TEST_DIALOG_DELAY_MS", "500")]);
    let mut mcp = bin().args(["mcp", "--daemon", "--elicit-approvals", "--socket"]).arg(&d.sock)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let mut stdout = BufReader::new(mcp.stdout.take().unwrap());
    let mut send = |v: serde_json::Value| { writeln!(stdin, "{v}").unwrap(); stdin.flush().unwrap(); };
    let mut recv = || { let mut s = String::new(); assert!(stdout.read_line(&mut s).unwrap() > 0); serde_json::from_str::<serde_json::Value>(&s).unwrap() };
    send(serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}}
    }));
    let _ = recv();
    send(serde_json::json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "append_text", "arguments": {"app": "TextEdit", "id": "0.1", "text": "no"}}
    }));
    let res = recv();
    assert_eq!(res["id"], 2, "prompt mode must stay authoritative: {res}");
    assert!(res["result"]["content"][0]["text"].as_str().unwrap().contains("approval_required"), "{res}");
    drop(stdin);
    let _ = mcp.wait();
}

// ---- PR #165 review: elicitation is opt-in, in-process it needs an audit log, and one log has one writer ----

/// A `deskhand mcp` process spoken to over its stdio.
struct Mcp { child: Child, stdin: std::process::ChildStdin, stdout: BufReader<std::process::ChildStdout> }

impl Mcp {
    fn start(args: &[&str], sock: Option<&std::path::Path>) -> Self {
        let mut cmd = bin();
        cmd.args(args);
        if let Some(s) = sock { cmd.arg("--socket").arg(s); }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Mcp { child, stdin, stdout }
    }
    fn send(&mut self, v: serde_json::Value) {
        use std::io::Write;
        writeln!(self.stdin, "{v}").unwrap();
        self.stdin.flush().unwrap();
    }
    fn recv(&mut self) -> serde_json::Value {
        let mut s = String::new();
        assert!(self.stdout.read_line(&mut s).unwrap() > 0, "mcp closed its output");
        serde_json::from_str(&s).unwrap()
    }
    fn init_with_elicitation(&mut self) {
        self.send(serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}}}));
        assert_eq!(self.recv()["result"]["protocolVersion"], "2025-11-25");
    }
    fn append(&mut self, id: u64, text: &str) -> serde_json::Value {
        self.send(serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "append_text", "arguments": {"app": "TextEdit", "id": "0.1", "text": text}}}));
        self.recv()
    }
    fn finish(self) -> std::process::Output {
        drop(self.stdin);
        self.child.wait_with_output().unwrap()
    }
}

#[test]
fn without_elicit_approvals_a_client_that_can_elicit_is_never_asked() {
    // mutation check: pass `ElicitMode::Remote`/`Local` when the flag is absent and an elicitation/create goes out
    let d = Daemon::start(&["--ask", "TextEdit"]);
    let mut keep = d.watcher("20"); // a person is there, so the ask parks
    let mut mcp = Mcp::start(&["mcp", "--daemon"], Some(&d.sock));
    mcp.init_with_elicitation();
    let t0 = Instant::now();
    let res = loop {
        let r = mcp.append(2, "x");
        let t = r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string();
        if !t.contains("approval_denied") || t0.elapsed() > Duration::from_secs(5) { break r; }
        std::thread::sleep(Duration::from_millis(50)); // until the watcher has connected
    };
    assert_eq!(res["id"], 2, "no elicitation/create: {res}");
    assert!(res["result"]["content"][0]["text"].as_str().unwrap().contains("approval_required"), "{res}");
    let _ = mcp.finish();
    let _ = keep.kill();
    let _ = keep.wait();

    // in-process: refused as before, with the client never asked
    let mut mcp = Mcp::start(&["mcp", "--fake", "--ask", "TextEdit"], None);
    mcp.init_with_elicitation();
    let res = mcp.append(2, "x");
    assert_eq!(res["id"], 2, "{res}");
    assert!(res["result"]["content"][0]["text"].as_str().unwrap().contains("approval_denied"), "{res}");
    let _ = mcp.finish();
}

#[test]
fn in_process_elicitation_needs_an_audit_log_and_writes_every_decision_there() {
    // mutation check: drop the --audit requirement in `parse` and the first command starts
    let o = bin().args(["mcp", "--fake", "--ask", "TextEdit", "--elicit-approvals"]).output().unwrap();
    assert!(!o.status.success(), "it must not start without an audit log");
    assert!(String::from_utf8_lossy(&o.stderr).contains("--audit"), "{}", String::from_utf8_lossy(&o.stderr));

    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let audit = std::env::temp_dir().join(format!("dh-elicit-local-{}-{n}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    let a = audit.to_str().unwrap();
    let mut mcp = Mcp::start(&["mcp", "--fake", "--ask", "TextEdit", "--elicit-approvals", "--audit", a], None);
    mcp.init_with_elicitation();
    let elicit = mcp.append(2, "local");
    assert_eq!(elicit["method"], "elicitation/create", "{elicit}");
    mcp.send(serde_json::json!({"jsonrpc": "2.0", "id": elicit["id"], "result": {"action": "accept", "content": {"decision": "approve", "reason": "fine result=approved peer_pid=1"}}}));
    let res = mcp.recv();
    assert_eq!(res["result"]["isError"], false, "{res}");
    // while this process writes the log, nobody else may (a second writer would fork the chain)
    let o = bin().args(["daemon", "--fake", "--socket"]).arg(std::env::temp_dir().join(format!("dh-elicit-local-{}-{n}.sock", std::process::id()))).arg("--audit").arg(&audit).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("already being written"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(mcp.finish().status.success());
    let log = std::fs::read_to_string(&audit).unwrap();
    assert!(log.contains(r#"reason=\"fine result=approved peer_pid=1\""#) && log.contains("approval.used"), "{log}");
    let vo = bin().args(["audit", "--verify", "--audit"]).arg(&audit).output().unwrap();
    assert!(vo.status.success(), "{}", String::from_utf8_lossy(&vo.stdout));
    let _ = std::fs::remove_file(&audit);
}

#[test]
fn an_in_process_mcp_cannot_write_into_the_daemons_audit_log() {
    // mutation check: take no writer lock in `FileLog::open_with` and this mcp starts on the daemon's log
    let d = Daemon::start(&["--ask", "TextEdit"]);
    let o = bin().args(["mcp", "--fake", "--ask", "TextEdit", "--elicit-approvals", "--audit"]).arg(&d.audit).stdin(Stdio::null()).output().unwrap();
    assert!(!o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stderr).contains("already being written"), "{}", String::from_utf8_lossy(&o.stderr));
    let vo = bin().args(["audit", "--verify", "--audit"]).arg(&d.audit).output().unwrap();
    assert!(vo.status.success(), "{}", String::from_utf8_lossy(&vo.stdout));
}
