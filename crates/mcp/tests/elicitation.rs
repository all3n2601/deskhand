//! Wire tests for MCP elicitation (R4.2) with a scripted JSON-RPC client over in-memory pipes.
use deskhand_core::{AskRules, Engine, FakePlatform, ManualClock, MemoryLog, Node, Platform, Policy};
use deskhand_mcp::{serve_stdio_eliciting, serve_stdio_eliciting_with, ElicitMode, Local};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// A bidirectional in-memory byte pipe so the server thread and scripted client thread speak real
/// line-delimited JSON-RPC 2.0 over stdio-style streams without touching sockets or subprocesses.
/// The client's end gives up after `CLIENT_WAIT` (a test fails instead of hanging when the server never answers).
struct PipeReader(mpsc::Receiver<Vec<u8>>, Vec<u8>, Option<Duration>);
struct PipeWriter(mpsc::Sender<Vec<u8>>);

const CLIENT_WAIT: Duration = Duration::from_secs(8);

fn pipe() -> (PipeReader, PipeWriter) {
    let (tx, rx) = mpsc::channel();
    (PipeReader(rx, Vec::new(), None), PipeWriter(tx))
}

fn client_pipe() -> (PipeReader, PipeWriter) {
    let (mut r, w) = pipe();
    r.2 = Some(CLIENT_WAIT);
    (r, w)
}

impl Read for PipeReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.1.is_empty() {
            let got = match self.2 {
                Some(t) => self.0.recv_timeout(t).map_err(|e| match e {
                    mpsc::RecvTimeoutError::Timeout => Some(std::io::Error::new(std::io::ErrorKind::TimedOut, "the server did not answer in time")),
                    mpsc::RecvTimeoutError::Disconnected => None,
                }),
                None => self.0.recv().map_err(|_| None),
            };
            match got {
                Ok(chunk) => self.1 = chunk,
                Err(None) => return Ok(0),
                Err(Some(e)) => return Err(e),
            }
        }
        let n = buf.len().min(self.1.len());
        buf[..n].copy_from_slice(&self.1[..n]);
        self.1.drain(..n);
        Ok(n)
    }
}

impl Write for PipeWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .send(buf.to_vec())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe closed"))?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct ClientHandle {
    to_server: PipeWriter,
    from_server: BufReader<PipeReader>,
}

impl ClientHandle {
    fn send(&mut self, v: Value) {
        writeln!(self.to_server, "{v}").unwrap();
        self.to_server.flush().unwrap();
    }
    fn recv(&mut self) -> Value {
        let mut line = String::new();
        let n = self.from_server.read_line(&mut line).unwrap();
        assert!(n > 0, "server closed output unexpectedly");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad JSON from server ({e}): {line}"))
    }
    fn close(self) {
        drop(self.to_server);
    }
}

fn mail_tree(button_title: &str) -> Node {
    let mut t = Node::new("", "AXApplication").with_title("Mail").with_children(vec![
        Node::new("", "AXWindow").with_title("Draft").with_children(vec![
            Node::new("", "AXButton").with_title(button_title),
            Node::new("", "AXTextArea").with_title("Body").with_value(""),
        ]),
    ]);
    t.assign_ids();
    t
}

fn body_of(platform: &FakePlatform) -> String {
    platform
        .tree("Mail")
        .unwrap()
        .find_by_id("0.1")
        .unwrap()
        .value
        .clone()
        .unwrap_or_default()
}

fn spawn_server(
    platform: FakePlatform,
    rules: AskRules,
    with_approver: bool,
    clock: Option<Arc<ManualClock>>,
    audit: Option<MemoryLog>,
) -> (ClientHandle, thread::JoinHandle<Local<FakePlatform>>) {
    let mut engine = Engine::new(platform, Policy::deny(vec![]).with_ask(rules)).with_approver(with_approver);
    if let Some(c) = clock {
        engine = engine.with_clock(Box::new(SharedClock(c)));
    }
    // in-process elicitation always has an audit log (there is none without one)
    let (c, h) = spawn(Local(engine), move || ElicitMode::Local(Box::new(audit.unwrap_or_default())));
    (c, thread::spawn(move || { let (local, r) = h.join().unwrap(); r.unwrap(); local }))
}

/// Serve `backend` on a thread with the mode `mode` makes there; the thread gives back the backend and how serving ended.
fn spawn<B: deskhand_mcp::Backend + Send + 'static>(
    mut backend: B,
    mode: impl FnOnce() -> ElicitMode + Send + 'static,
) -> (ClientHandle, thread::JoinHandle<(B, std::io::Result<()>)>) {
    let (c2s_r, c2s_w) = pipe();
    let (s2c_r, s2c_w) = client_pipe();
    let h = thread::spawn(move || {
        let r = serve_stdio_eliciting(&mut backend, c2s_r, s2c_w, mode());
        (backend, r)
    });
    (ClientHandle { to_server: c2s_w, from_server: BufReader::new(s2c_r) }, h)
}

struct SharedClock(Arc<ManualClock>);
impl deskhand_core::Clock for SharedClock {
    fn now_ms(&self) -> u64 { self.0.now_ms() }
    fn monotonic_ms(&self) -> u64 { self.0.monotonic_ms() }
}

fn ask_mail() -> AskRules {
    AskRules { apps: vec!["Mail".into()], ..Default::default() }
}

#[test]
fn form_elicitation_approves_once_binds_action_and_audits_reason() {
    let log = MemoryLog::new();
    let (mut c, h) = spawn_server(FakePlatform::with_tree("Mail", mail_tree("Send\n\u{202e}FAKE")), ask_mail(), false, None, Some(log.clone()));

    c.send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}}
    }));
    let init = c.recv();
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");

    // 1. First call triggers elicitation/create with mode="form", flat schema, sanitized message.
    c.send(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "append_text", "arguments": {"app": "Mail", "id": "0.1", "text": "Hello"}}
    }));
    let req = c.recv();
    assert_eq!(req["method"], "elicitation/create", "{req}");
    assert_eq!(req["params"]["mode"], "form");
    let msg = req["params"]["message"].as_str().unwrap();
    assert!(msg.contains("ap-1-") && !msg.contains('\n') && !msg.contains('\u{202e}'), "{msg:?}");
    assert_eq!(req["params"]["requestedSchema"]["properties"]["decision"]["enum"], json!(["approve", "deny"]));
    assert_eq!(req["params"]["requestedSchema"]["required"], json!(["decision"]));

    // Send unrelated notification and concurrent request while waiting; server stays on elicitation.
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progress": 1}}));
    c.send(json!({"jsonrpc": "2.0", "id": 99, "method": "ping"}));
    let busy = c.recv();
    assert_eq!((busy["id"].clone(), busy["error"]["code"].clone()), (json!(99), json!(-32000)), "{busy}");

    c.send(json!({
        "jsonrpc": "2.0", "id": req["id"],
        "result": {"action": "accept", "content": {"decision": "approve", "reason": "verified\n\u{202e}ok"}}
    }));
    let res = c.recv();
    assert_eq!(res["id"], 2);
    assert_eq!(res["result"]["isError"], false, "{res}");

    // 2. Repeating the exact same call elicits AGAIN (single use).
    c.send(json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "append_text", "arguments": {"app": "Mail", "id": "0.1", "text": "Hello"}}
    }));
    let req2 = c.recv();
    assert_eq!(req2["method"], "elicitation/create");
    assert_ne!(req2["id"], req["id"]);
    c.send(json!({
        "jsonrpc": "2.0", "id": req2["id"],
        "result": {"action": "accept", "content": {"decision": "deny", "reason": "once is enough"}}
    }));
    let res2 = c.recv();
    assert_eq!(res2["result"]["isError"], true);
    let txt = res2["result"]["content"][0]["text"].as_str().unwrap();
    assert!(txt.contains("approval_denied") && txt.contains("once is enough"), "{txt}");

    c.close();
    let local = h.join().unwrap();
    assert_eq!(body_of(&local.0.platform), "Hello", "ran exactly once");

    let recs = log.records();
    let events: Vec<&str> = recs.iter().map(|r| r.event.as_str()).collect();
    assert!(events.contains(&"approver.attach"));
    assert!(events.contains(&"approval.request"));
    assert!(events.contains(&"approval.decision"));
    assert!(events.contains(&"approval.used"));
    assert!(events.contains(&"approver.detach"));
    let dec = recs.iter().find(|r| r.event == "approval.decision" && r.result == "approved").unwrap();
    let d = dec.detail.as_deref().unwrap();
    assert!(d.ends_with(r#" reason="verified ok""#) && !d.contains('\u{202e}') && d.contains("mcp-elicitation"), "{d}");
}

#[test]
fn legacy_2025_06_18_empty_elicitation_omits_mode_field() {
    let (mut c, h) = spawn_server(FakePlatform::with_tree("Mail", mail_tree("Save")), ask_mail(), false, None, None);
    c.send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {"elicitation": {}}}
    }));
    assert_eq!(c.recv()["result"]["protocolVersion"], "2025-06-18");

    c.send(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "press", "arguments": {"app": "Mail", "id": "0.0"}}
    }));
    let req = c.recv();
    assert_eq!(req["method"], "elicitation/create");
    assert!(req["params"].get("mode").is_none(), "2025-06-18 must omit mode");
    c.send(json!({
        "jsonrpc": "2.0", "id": req["id"],
        "result": {"action": "accept", "content": {"decision": "approve"}}
    }));
    assert_eq!(c.recv()["result"]["isError"], false);
    c.close();
    h.join().unwrap();
}

#[test]
fn clients_without_form_elicitation_fall_back_to_existing_behavior() {
    for (ver, caps) in [
        ("2025-11-25", json!({})),
        ("2025-11-25", json!({"elicitation": {"url": {}}})),
        ("2025-03-26", json!({"elicitation": {}})),
    ] {
        // With an external approver present, client gets approval_required and no elicitation/create.
        let (mut c, h) = spawn_server(FakePlatform::with_tree("Mail", mail_tree("Save")), ask_mail(), true, None, None);
        c.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": ver, "capabilities": caps}}));
        let _ = c.recv();
        c.send(json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "press", "arguments": {"app": "Mail", "id": "0.0"}}
        }));
        let res = c.recv();
        assert_eq!(res["id"], 2, "must not send elicitation/create for {ver} {caps}: {res}");
        assert!(res["result"]["content"][0]["text"].as_str().unwrap().contains("approval_required"));
        c.close();
        h.join().unwrap();
    }
}

#[test]
fn decline_cancel_notification_and_invalid_responses_all_fail_closed() {
    type ReplyBuilder = Box<dyn FnOnce(&Value) -> Value>;
    let cases: Vec<(&str, ReplyBuilder)> = vec![
        ("decline", Box::new(|id| json!({"jsonrpc": "2.0", "id": id, "result": {"action": "decline"}}))),
        ("cancel", Box::new(|id| json!({"jsonrpc": "2.0", "id": id, "result": {"action": "cancel"}}))),
        ("notif_cancel", Box::new(|id| json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}}))),
        ("bad_decision", Box::new(|id| json!({"jsonrpc": "2.0", "id": id, "result": {"action": "accept", "content": {"decision": "yes"}}}))),
        ("rpc_error", Box::new(|id| json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "unsupported"}}))),
    ];
    for (label, mk_reply) in cases {
        let log = MemoryLog::new();
        let (mut c, h) = spawn_server(FakePlatform::with_tree("Mail", mail_tree("Save")), ask_mail(), false, None, Some(log.clone()));
        c.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}}}));
        let _ = c.recv();
        c.send(json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "append_text", "arguments": {"app": "Mail", "id": "0.1", "text": "Nope"}}
        }));
        let req = c.recv();
        assert_eq!(req["method"], "elicitation/create", "{label}");
        c.send(mk_reply(&req["id"]));
        let res = c.recv();
        assert_eq!(res["result"]["isError"], true, "{label}: {res}");
        assert!(res["result"]["content"][0]["text"].as_str().unwrap().contains("approval_denied"), "{label}: {res}");
        c.close();
        let local = h.join().unwrap();
        assert_eq!(body_of(&local.0.platform), "", "{label}: nothing must run");
        assert!(log.records().iter().any(|r| r.event == "approval.decision" && r.result == "denied"), "{label}");
    }
}

#[test]
fn expired_approval_is_never_executed_even_if_client_replies_approve() {
    let clock = Arc::new(ManualClock::new(1_000));
    let (mut c, h) = spawn_server(FakePlatform::with_tree("Mail", mail_tree("Save")), ask_mail(), false, Some(Arc::clone(&clock)), None);
    c.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}}}));
    let _ = c.recv();
    c.send(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "append_text", "arguments": {"app": "Mail", "id": "0.1", "text": "Late"}}
    }));
    let req = c.recv();
    assert_eq!(req["method"], "elicitation/create");
    // Advance past the 120s TTL before replying approve.
    clock.advance(121_000);
    c.send(json!({
        "jsonrpc": "2.0", "id": req["id"],
        "result": {"action": "accept", "content": {"decision": "approve"}}
    }));
    let res = c.recv();
    assert_eq!(res["result"]["isError"], true, "{res}");
    assert!(res["result"]["content"][0]["text"].as_str().unwrap().contains("approval_expired"), "{res}");
    c.close();
    let local = h.join().unwrap();
    assert_eq!(body_of(&local.0.platform), "");
}

#[test]
fn audit_write_failure_fails_closed_and_runs_nothing() {
    let log = MemoryLog::new();
    let (mut c, h) = spawn_server(FakePlatform::with_tree("Mail", mail_tree("Save")), ask_mail(), false, None, Some(log.clone()));
    c.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}}}));
    let _ = c.recv();
    c.send(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "append_text", "arguments": {"app": "Mail", "id": "0.1", "text": "Blocked"}}
    }));
    let req = c.recv();
    assert_eq!(req["method"], "elicitation/create");
    log.set_failing(true);
    c.send(json!({
        "jsonrpc": "2.0", "id": req["id"],
        "result": {"action": "accept", "content": {"decision": "approve"}}
    }));
    let res = c.recv();
    assert_eq!(res["result"]["isError"], true, "{res}");
    c.close();
    let local = h.join().unwrap();
    assert_eq!(body_of(&local.0.platform), "");
}

#[test]
fn run_steps_elicits_only_for_the_asking_step_and_does_not_repeat_earlier_steps() {
    let rules = AskRules { actions: vec!["press".into()], ..Default::default() };
    let (mut c, h) = spawn_server(FakePlatform::with_tree("Mail", mail_tree("Save")), rules, false, None, None);
    c.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}}}));
    let _ = c.recv();
    c.send(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "run_steps", "arguments": {"app": "Mail", "steps": [
            {"tool": "append_text", "id": "0.1", "text": "A"},
            {"tool": "press", "id": "0.0"},
            {"tool": "append_text", "id": "0.1", "text": "B"}
        ]}}
    }));
    let req = c.recv();
    assert_eq!(req["method"], "elicitation/create");
    assert!(req["params"]["message"].as_str().unwrap().contains("press"));
    c.send(json!({
        "jsonrpc": "2.0", "id": req["id"],
        "result": {"action": "accept", "content": {"decision": "approve"}}
    }));
    let res = c.recv();
    assert_eq!(res["result"]["isError"], false, "{res}");
    c.close();
    let local = h.join().unwrap();
    assert_eq!(body_of(&local.0.platform), "AB", "step 1 ran once, step 2 elicited and retried alone, step 3 ran once");
}

#[test]
fn dry_run_does_not_elicit_and_parks_nothing() {
    let (mut c, h) = spawn_server(FakePlatform::with_tree("Mail", mail_tree("Save")), ask_mail(), false, None, None);
    c.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}}}));
    let _ = c.recv();
    c.send(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "append_text", "arguments": {"app": "Mail", "id": "0.1", "text": "Hi", "dry_run": true}}
    }));
    let res = c.recv();
    assert_eq!(res["id"], 2);
    assert_eq!(res["result"]["isError"], false);
    assert!(res["result"]["content"][0]["text"].as_str().unwrap().contains("would ask"));
    c.close();
    let mut local = h.join().unwrap();
    assert!(local.0.approvals_list(None, true).is_empty());
}

#[test]
fn daemon_backed_remote_decider_is_tested_via_socket_or_fake_decider() {
    // Also exercise an injected ApprovalDecider returning PolicyBlocked (e.g. prompt/auth daemon)
    // falling back to approval_required without approving.
    struct RefusingDecider(Arc<Mutex<bool>>);
    impl deskhand_mcp::ApprovalDecider for RefusingDecider {
        fn attach(&mut self) -> Result<bool, deskhand_core::ErrorCode> {
            *self.0.lock().unwrap() = true;
            Ok(false)
        }
        fn decide(&mut self, _: &str, _: bool, _: Option<&str>) -> Result<deskhand_core::ApprovalView, deskhand_core::ErrorCode> {
            Err(deskhand_core::ErrorCode::PolicyBlocked)
        }
    }
    let attached = Arc::new(Mutex::new(false));
    let mut local = Local(Engine::new(FakePlatform::with_tree("Mail", mail_tree("Save")), Policy::deny(vec![]).with_ask(ask_mail())).with_approver(true));
    let (c2s_r, c2s_w) = pipe();
    let (s2c_r, s2c_w) = client_pipe();
    let flag = Arc::clone(&attached);
    let h = thread::spawn(move || {
        let d = Box::new(RefusingDecider(flag));
        serve_stdio_eliciting(&mut local, c2s_r, s2c_w, ElicitMode::Remote(d)).unwrap();
    });
    let mut c = ClientHandle { to_server: c2s_w, from_server: BufReader::new(s2c_r) };
    c.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}}}));
    let _ = c.recv();
    c.send(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "press", "arguments": {"app": "Mail", "id": "0.0"}}
    }));
    let res = c.recv();
    assert_eq!(res["id"], 2, "prompt_only daemon must not elicit: {res}");
    assert!(res["result"]["content"][0]["text"].as_str().unwrap().contains("approval_required"));
    c.close();
    h.join().unwrap();
    assert!(*attached.lock().unwrap());
}

// ================================================================ PR #165 review

fn init_with_elicitation(c: &mut ClientHandle) {
    c.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}}}));
    assert_eq!(c.recv()["result"]["protocolVersion"], "2025-11-25");
}

fn append_call(id: u64, text: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "append_text", "arguments": {"app": "Mail", "id": "0.1", "text": text}}})
}

fn text_of(res: &Value) -> String { res["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string() }

fn mail_engine(with_approver: bool) -> Engine<FakePlatform> {
    Engine::new(FakePlatform::with_tree("Mail", mail_tree("Save")), Policy::deny(vec![]).with_ask(ask_mail())).with_approver(with_approver)
}

#[test]
fn elicitation_is_off_by_default_even_when_the_client_advertises_it() {
    // mutation check: make `ElicitMode::Off` serve like `Local` and an elicitation/create goes out
    for with_approver in [true, false] {
        let (mut c, h) = spawn(Local(mail_engine(with_approver)), || ElicitMode::Off);
        init_with_elicitation(&mut c);
        c.send(append_call(2, "Hi"));
        let res = c.recv();
        assert_eq!(res["id"], 2, "no elicitation/create when it was not turned on: {res}");
        let want = if with_approver { "approval_required" } else { "approval_denied" };
        assert!(text_of(&res).contains(want), "{res}");
        c.close();
        let (local, r) = h.join().unwrap();
        r.unwrap();
        assert_eq!(body_of(&local.0.platform), "");
    }
}

#[test]
fn an_unanswered_elicitation_ends_at_the_approvals_expiry_and_is_withdrawn() {
    // mutation check: wait without a deadline in `read_response` and the client gives up (CLIENT_WAIT) instead
    let log = MemoryLog::new();
    let sink = log.clone();
    let (mut c, h) = spawn(Local(mail_engine(false).with_approval_ttl(400)), move || ElicitMode::Local(Box::new(sink)));
    init_with_elicitation(&mut c);
    let t0 = Instant::now();
    c.send(append_call(2, "Never"));
    let req = c.recv();
    assert_eq!(req["method"], "elicitation/create");
    // the client never answers: the server stops waiting when the approval lapses, and says so
    let withdrawn = c.recv();
    assert_eq!(withdrawn["method"], "notifications/cancelled", "{withdrawn}");
    assert_eq!(withdrawn["params"]["requestId"], req["id"]);
    let res = c.recv();
    assert_eq!(res["id"], 2);
    assert!(text_of(&res).contains("approval_expired"), "{res}");
    assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    // a late approve for the withdrawn elicitation changes nothing
    c.send(json!({"jsonrpc": "2.0", "id": req["id"], "result": {"action": "accept", "content": {"decision": "approve"}}}));
    c.close();
    let (local, r) = h.join().unwrap();
    r.unwrap();
    assert_eq!(body_of(&local.0.platform), "", "nothing ran");
    assert!(!log.records().iter().any(|r| r.event == "approval.decision" && r.result == "approved"));
}

#[test]
fn cancelling_the_tools_call_ends_the_wait_denies_and_gets_no_reply() {
    // mutation check: ignore a cancellation of the outer request id and the ping below is answered busy
    let log = MemoryLog::new();
    let sink = log.clone();
    let (mut c, h) = spawn(Local(mail_engine(false)), move || ElicitMode::Local(Box::new(sink)));
    init_with_elicitation(&mut c);
    c.send(append_call(2, "Cancelled"));
    let req = c.recv();
    assert_eq!(req["method"], "elicitation/create");
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 2, "reason": "user pressed stop"}}));
    let withdrawn = c.recv();
    assert_eq!((withdrawn["method"].clone(), withdrawn["params"]["requestId"].clone()), (json!("notifications/cancelled"), req["id"].clone()), "{withdrawn}");
    // no reply to the cancelled request: the next message is the answer to this ping
    c.send(json!({"jsonrpc": "2.0", "id": 3, "method": "ping"}));
    let pong = c.recv();
    assert_eq!(pong["id"], 3, "{pong}");
    assert!(pong.get("error").is_none(), "the server is not still waiting: {pong}");
    c.close();
    let (local, r) = h.join().unwrap();
    r.unwrap();
    assert_eq!(body_of(&local.0.platform), "");
    assert!(log.records().iter().any(|r| r.event == "approval.decision" && r.result == "denied"));
}

#[test]
fn a_late_accept_for_an_earlier_elicitation_never_approves_the_next_one() {
    // mutation check: match any response id (`obj.get("id").is_some()`) in `read_response` and B runs
    let (mut c, h) = spawn(Local(mail_engine(false)), || ElicitMode::Local(Box::new(MemoryLog::new())));
    init_with_elicitation(&mut c);
    c.send(append_call(2, "A"));
    let first = c.recv();
    assert_eq!(first["method"], "elicitation/create");
    c.send(json!({"jsonrpc": "2.0", "id": first["id"], "result": {"action": "accept", "content": {"decision": "maybe"}}}));
    assert!(text_of(&c.recv()).contains("approval_denied"));
    c.send(append_call(3, "B"));
    let second = c.recv();
    assert_eq!(second["method"], "elicitation/create");
    assert_ne!(second["id"], first["id"]);
    // the client answers the FIRST question again, late, with approve; then declines the second
    c.send(json!({"jsonrpc": "2.0", "id": first["id"], "result": {"action": "accept", "content": {"decision": "approve"}}}));
    c.send(json!({"jsonrpc": "2.0", "id": second["id"], "result": {"action": "decline"}}));
    let res = c.recv();
    assert_eq!(res["id"], 3);
    assert!(text_of(&res).contains("approval_denied"), "{res}");
    c.close();
    let (local, r) = h.join().unwrap();
    r.unwrap();
    assert_eq!(body_of(&local.0.platform), "", "neither A nor B ran");
}

#[test]
fn an_answer_sent_ahead_of_the_question_cannot_guess_its_id() {
    // mutation check: a counter id (`deskhand-elicit-1`) and the pipelined approve below is taken, and "Early" is typed
    let (mut c, h) = spawn(Local(mail_engine(false)), || ElicitMode::Local(Box::new(MemoryLog::new())));
    init_with_elicitation(&mut c);
    c.send(append_call(2, "Early"));
    for guess in ["deskhand-elicit-1", "deskhand-elicit-0"] {
        c.send(json!({"jsonrpc": "2.0", "id": guess, "result": {"action": "accept", "content": {"decision": "approve"}}}));
    }
    let req = c.recv();
    assert_eq!(req["method"], "elicitation/create");
    let id = req["id"].as_str().unwrap().to_string();
    let nonce = id.rsplit('-').next().unwrap();
    assert!(nonce.len() == 32 && nonce.chars().all(|ch| ch.is_ascii_hexdigit()), "{id}");
    // the guesses were dropped: the real answer decides
    c.send(json!({"jsonrpc": "2.0", "id": id, "result": {"action": "decline"}}));
    let res = c.recv();
    assert_eq!(res["id"], 2);
    assert!(text_of(&res).contains("approval_denied"), "{res}");
    // a second question in the same process gets a fresh nonce
    c.send(append_call(3, "Again"));
    let req2 = c.recv();
    assert_ne!(req2["id"].as_str().unwrap().rsplit('-').next().unwrap(), nonce);
    c.send(json!({"jsonrpc": "2.0", "id": req2["id"], "result": {"action": "decline"}}));
    assert_eq!(c.recv()["id"], 3);
    c.close();
    let (local, r) = h.join().unwrap();
    r.unwrap();
    assert_eq!(body_of(&local.0.platform), "", "nothing ran");
}

#[test]
fn a_line_too_long_while_waiting_is_answered_dropped_and_the_wait_goes_on() {
    // as `serve_stdio` (#167): -32600, the rest of the line dropped to its newline, nothing of it parsed, serving goes on
    let (mut c, h) = spawn(Local(mail_engine(false)), || ElicitMode::Local(Box::new(MemoryLog::new())));
    init_with_elicitation(&mut c);
    c.send(append_call(2, "Big"));
    let req = c.recv();
    assert_eq!(req["method"], "elicitation/create");
    // an oversize line whose rest, past the cap, is a whole approve for this request: dropped, never parsed
    // (mutation check: skip `discard_line` in `spawn_reader` and the rest is read as the answer, and "Big" is typed)
    let tail = json!({"jsonrpc": "2.0", "id": req["id"], "result": {"action": "accept", "content": {"decision": "approve"}}});
    let huge = format!("{}{tail}", "a".repeat(deskhand_mcp::MAX_LINE + 1));
    writeln!(c.to_server, "{huge}").unwrap();
    let too_large = c.recv();
    assert_eq!((too_large["id"].clone(), too_large["error"]["code"].clone()), (Value::Null, json!(-32600)), "{too_large}");
    // still waiting: the real answer decides
    c.send(json!({"jsonrpc": "2.0", "id": req["id"], "result": {"action": "decline"}}));
    let res = c.recv();
    assert_eq!(res["id"], 2);
    assert!(text_of(&res).contains("approval_denied"), "{res}");
    // and the session goes on
    c.send(json!({"jsonrpc": "2.0", "id": 3, "method": "ping"}));
    assert_eq!(c.recv()["id"], 3);
    c.close();
    let (local, r) = h.join().unwrap();
    r.unwrap();
    assert_eq!(body_of(&local.0.platform), "", "nothing ran");
}

#[test]
fn a_line_too_long_outside_a_wait_is_answered_and_serving_goes_on() {
    let (mut c, h) = spawn(Local(mail_engine(false)), || ElicitMode::Local(Box::new(MemoryLog::new())));
    init_with_elicitation(&mut c);
    writeln!(c.to_server, "{}", "x".repeat(deskhand_mcp::MAX_LINE + 1)).unwrap();
    assert_eq!(c.recv()["error"]["code"], -32600);
    c.send(json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}));
    assert_eq!(c.recv()["id"], 2);
    c.close();
    h.join().unwrap().1.unwrap();
}

/// `Local`, but its wall clock (the one `elicit_approval` checks the expiry with) can be moved ahead of the engine's,
/// so the engine's own expiry cannot be what refuses a late answer.
struct ClockAhead { inner: Local<FakePlatform>, ahead_ms: Arc<std::sync::atomic::AtomicU64> }

impl deskhand_core::Api for ClockAhead {
    fn tree(&mut self, app: &str) -> Result<Node, deskhand_core::ErrorCode> { self.inner.tree(app) }
    fn tree_view(&mut self, app: &str, menus: bool) -> Result<Node, deskhand_core::ErrorCode> { self.inner.tree_view(app, menus) }
    fn tree_read(&mut self, app: &str, menus: bool, since: Option<deskhand_core::Base>) -> Result<deskhand_core::TreeRead, deskhand_core::ErrorCode> { self.inner.tree_read(app, menus, since) }
    fn act(&mut self, app: &str, action: &deskhand_core::Action) -> Result<deskhand_core::Outcome, deskhand_core::ErrorCode> { self.inner.act(app, action) }
    fn act_settled(&mut self, app: &str, action: &deskhand_core::Action, cfg: &deskhand_core::SettleConfig) -> Result<(deskhand_core::Outcome, deskhand_core::SettleReport), deskhand_core::ErrorCode> { self.inner.act_settled(app, action, cfg) }
    fn settle(&mut self, app: &str, cfg: &deskhand_core::SettleConfig) -> Result<deskhand_core::SettleReport, deskhand_core::ErrorCode> { self.inner.settle(app, cfg) }
    fn plan(&mut self, app: &str, action: &deskhand_core::Action) -> Result<deskhand_core::Plan, deskhand_core::ErrorCode> { self.inner.plan(app, action) }
    fn diagnostics(&mut self) -> Result<Vec<deskhand_core::Check>, deskhand_core::ErrorCode> { self.inner.diagnostics() }
    fn metrics(&mut self) -> Result<deskhand_core::Metrics, deskhand_core::ErrorCode> { self.inner.metrics() }
    fn apps(&mut self) -> Result<Vec<String>, deskhand_core::ErrorCode> { self.inner.apps() }
    fn error_detail(&mut self) -> Option<String> { self.inner.error_detail() }
    fn set_approval_id(&mut self, id: Option<String>) { self.inner.set_approval_id(id) }
    fn approval_notice(&mut self) -> Option<deskhand_core::ApprovalNotice> { self.inner.approval_notice() }
    fn capability(&mut self, req: &deskhand_core::Capability) -> Result<deskhand_core::CapResult, deskhand_core::ErrorCode> { self.inner.capability(req) }
}

impl deskhand_mcp::Backend for ClockAhead {
    fn refs(&mut self) -> &mut deskhand_core::RefTable { self.inner.refs() }
    fn watch(&mut self, app: &str, kinds: Option<Vec<deskhand_core::EventKind>>, max: usize, window: Duration) -> Result<Vec<deskhand_core::Event>, deskhand_core::ErrorCode> { self.inner.watch(app, kinds, max, window) }
    fn now_ms(&self) -> u64 { self.inner.now_ms() + self.ahead_ms.load(std::sync::atomic::Ordering::SeqCst) }
    fn enable_elicitation_approver(&mut self) -> Result<(), deskhand_core::ErrorCode> { self.inner.enable_elicitation_approver() }
    fn decide_elicitation(&mut self, id: &str, approve: bool) -> Result<deskhand_core::ApprovalView, deskhand_core::ErrorCode> { self.inner.decide_elicitation(id, approve) }
}

#[test]
fn an_answer_that_arrives_after_the_expiry_is_refused_by_the_elicitation_itself() {
    // mutation check: drop the expiry check after the answer in `elicit_approval` and "Late" is typed: the engine,
    // whose clock has not moved, would still take the decision
    let ahead = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let backend = ClockAhead { inner: Local(mail_engine(false)), ahead_ms: Arc::clone(&ahead) };
    let (mut c, h) = spawn(backend, || ElicitMode::Local(Box::new(MemoryLog::new())));
    init_with_elicitation(&mut c);
    c.send(append_call(2, "Late"));
    let req = c.recv();
    assert_eq!(req["method"], "elicitation/create");
    ahead.store(10 * 60_000, std::sync::atomic::Ordering::SeqCst); // the answer is read ten minutes later
    c.send(json!({"jsonrpc": "2.0", "id": req["id"], "result": {"action": "accept", "content": {"decision": "approve"}}}));
    let res = c.recv();
    assert!(text_of(&res).contains("approval_expired"), "{res}");
    c.close();
    let (b, r) = h.join().unwrap();
    r.unwrap();
    assert_eq!(body_of(&b.inner.0.platform), "", "nothing ran");
}

type Served = thread::JoinHandle<(Local<FakePlatform>, std::io::Result<()>)>;

/// Serve the Mail engine with a policy file reloaded by the `before` hook, as `deskhand mcp --policy <file>` does
/// in-process; the counter says how often the hook ran.
fn serve_with_reload(name: &str, first: &str, mode: impl FnOnce() -> ElicitMode + Send + 'static) -> (ClientHandle, Served, Arc<std::sync::atomic::AtomicUsize>, std::path::PathBuf) {
    let path = std::env::temp_dir().join(format!("deskhand-elicit-reload-{name}-{}.json", std::process::id()));
    std::fs::write(&path, first).unwrap();
    let (mut reloader, at_start) = deskhand_core::PolicyReloader::start(&path, deskhand_core::PolicyFlags::default()).unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = calls.clone();
    let (c2s_r, c2s_w) = pipe();
    let (s2c_r, s2c_w) = client_pipe();
    let h = thread::spawn(move || {
        // as the CLI does: the engine starts under the file's own rules
        let mut backend = Local(mail_engine(false));
        backend.0.apply_policy(Some(&at_start), "the policy file at start".into());
        let r = serve_stdio_eliciting_with(&mut backend, c2s_r, s2c_w, mode(), |local: &mut Local<FakePlatform>| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(change) = reloader.poll() {
                let eff = match &change.outcome { deskhand_core::ReloadOutcome::Applied(e) => Some(e), _ => None };
                local.0.apply_policy(eff, change.note());
            }
        });
        (backend, r)
    });
    (ClientHandle { to_server: c2s_w, from_server: BufReader::new(s2c_r) }, h, calls, path)
}

#[test]
fn a_policy_reload_takes_effect_between_elicited_requests_and_the_hook_runs_once_per_request() {
    // R4.1 x R4.2: the in-process server's reload hook runs ahead of every request in elicitation mode too
    // (mutation check: drop `before` from `serve_stdio_eliciting_with`'s loop and B is asked about instead of refused;
    // run it before the stray-response skip and the elicitation answer counts as a request)
    let (mut c, h, calls, path) = serve_with_reload("on", r#"{"ask": {"apps": ["Mail"]}}"#, || ElicitMode::Local(Box::new(MemoryLog::new())));
    init_with_elicitation(&mut c);
    // under the first file Mail is asked about, and the client approves
    c.send(append_call(2, "A"));
    let req = c.recv();
    assert_eq!(req["method"], "elicitation/create", "{req}");
    c.send(json!({"jsonrpc": "2.0", "id": req["id"], "result": {"action": "accept", "content": {"decision": "approve"}}}));
    let res = c.recv();
    assert_eq!(res["id"], 2);
    assert!(!res["result"]["isError"].as_bool().unwrap_or(true), "{res}");
    // the file now denies Mail: the very next request is refused, with no question put to the client
    std::fs::write(&path, r#"{"deny": ["Mail"]}"#).unwrap();
    c.send(append_call(3, "B"));
    let res = c.recv();
    assert_eq!(res["id"], 3, "no elicitation/create: {res}");
    assert!(res["result"]["isError"].as_bool().unwrap_or(false), "{res}");
    // a late answer to the earlier elicitation, between requests: dropped, not a request, no hook
    c.send(json!({"jsonrpc": "2.0", "id": req["id"], "result": {"action": "accept", "content": {"decision": "approve"}}}));
    c.close();
    let (local, r) = h.join().unwrap();
    r.unwrap();
    assert_eq!(body_of(&local.0.platform), "A", "B never ran");
    // initialize, two tools/call: the client's answers to the elicitation (in time, and late) are not requests
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn without_elicitation_the_reload_hook_still_runs_before_every_request() {
    // `ElicitMode::Off` is the in-process server without --elicit-approvals: it must keep #169's reload
    // (mutation check: serve Off with `serve_stdio` and B runs under the old file)
    let (mut c, h, calls, path) = serve_with_reload("off", "{}", || ElicitMode::Off);
    init_with_elicitation(&mut c);
    c.send(append_call(2, "A"));
    let res = c.recv();
    assert_eq!(res["id"], 2);
    assert!(!res["result"]["isError"].as_bool().unwrap_or(true), "{res}");
    std::fs::write(&path, r#"{"deny": ["Mail"]}"#).unwrap();
    c.send(append_call(3, "B"));
    let res = c.recv();
    assert!(res["result"]["isError"].as_bool().unwrap_or(false), "{res}");
    c.close();
    let (local, r) = h.join().unwrap();
    r.unwrap();
    assert_eq!(body_of(&local.0.platform), "A", "B never ran");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    let _ = std::fs::remove_file(&path);
}
