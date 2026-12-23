//! Window leases through the MCP tools (R7.6): two MCP bridges (each a `Client` session named `mcp`, as `deskhand mcp --daemon`
//! opens it) against a real daemon socket over the fake platform, scripted with `tools/call` requests. Each holds a window of the
//! same app with `manage_window` `lease` and they act side by side; neither may act in the other's window; the person takes a window
//! back and the agent is told so in words that say not to retry; a bridge that disconnects lets its windows go; the audit log keeps
//! every lease and refusal and its hash chain stays intact. Fake platform only: nothing here has run against a real app.
use deskhand_core::{Engine, FakePlatform, Hub, Node, Policy, SystemClock, TAKEN_BACK};
use deskhand_mcp::{handle, Local};
use deskhand_rpc::{bind, serve, verify_audit_chain, Client, FileLog};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const APP: &str = "TextEdit";

/// Two windows, each with a close button and a text area: `0` Notes and `1` Report, in `read_tree` and in `list_windows` alike.
fn two_windows() -> Node {
    let window = |n: u32, title: &str, x: i32| {
        let mut w = Node::new(n.to_string(), "AXWindow").with_title(title).with_children(vec![
            Node::new(format!("{n}.0"), "AXButton").with_title("Close"),
            Node::new(format!("{n}.1"), "AXTextArea").with_value(""),
        ]);
        w.bounds = Some(deskhand_core::Bounds::new(x, 25, 500, 400));
        w
    };
    Node::new("", "AXApplication").with_title(APP).with_children(vec![window(0, "Notes", 0), window(1, "Report", 600)])
}

struct Rig {
    sock: PathBuf,
    audit: PathBuf,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Rig {
    fn start(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!("dh-wl-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let (sock, audit) = (base.join("d.sock"), base.join("audit.jsonl"));
        let listener = bind(&sock).unwrap();
        let hub = Hub::new(Engine::new(FakePlatform::with_tree(APP, two_windows()), Policy::deny(vec![])), Box::new(SystemClock), Box::new(FileLog::open(&audit).unwrap()));
        let hub = Arc::new(Mutex::new(hub));
        let stop = Arc::new(AtomicBool::new(false));
        let s = Arc::clone(&stop);
        let handle = std::thread::spawn(move || { serve(listener, hub, s).unwrap(); });
        Rig { sock, audit, stop, handle: Some(handle) }
    }

    /// What `deskhand mcp --daemon` opens.
    fn bridge(&self) -> Client { Client::connect_named(&self.sock, "mcp").unwrap() }

    /// The person's own connection (`deskhand leases ...`): no session.
    fn person(&self) -> Client { Client::connect_bare(&self.sock).unwrap() }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() { let _ = h.join(); }
        let _ = std::fs::remove_dir_all(self.sock.parent().unwrap());
    }
}

/// One `tools/call` through the MCP handler: (text, is_error).
fn tool(c: &mut impl deskhand_mcp::Backend, name: &str, args: Value) -> (String, bool) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(c, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["result"]["isError"].as_bool().unwrap())
}

fn ok(c: &mut impl deskhand_mcp::Backend, name: &str, args: Value) -> String {
    let (t, e) = tool(c, name, args.clone());
    assert!(!e, "{name} {args} failed: {t}");
    t
}

fn err(c: &mut impl deskhand_mcp::Backend, name: &str, args: Value) -> String {
    let (t, e) = tool(c, name, args.clone());
    assert!(e, "{name} {args} should have been refused: {t}");
    t
}

fn lease(id: &str) -> Value { json!({"app": APP, "id": id, "op": "lease"}) }
fn release(id: &str) -> Value { json!({"app": APP, "id": id, "op": "release"}) }
fn append(id: &str, text: &str) -> Value { json!({"app": APP, "id": id, "text": text}) }

fn value(c: &mut Client, id: &str) -> String {
    let t = deskhand_core::Api::tree(c, APP).unwrap();
    t.find_by_id(id).and_then(|n| n.value.clone()).unwrap_or_default()
}

fn eventually(mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(5), "never happened");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The audit log once it has stopped growing (the daemon writes `session.close` after a client hung up): (session, event, detail, result).
fn audit(path: &std::path::Path) -> Vec<(String, String, String, String)> {
    let mut last = 0;
    let t0 = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let n = std::fs::read_to_string(path).map(|t| t.len()).unwrap_or(0);
        if n == last || t0.elapsed() > Duration::from_secs(3) { break; }
        last = n;
    }
    std::fs::read_to_string(path).unwrap().lines().map(|l| {
        let v: Value = serde_json::from_str(l).unwrap();
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        (s("session"), s("event"), s("detail"), s("result"))
    }).collect()
}

#[test]
fn two_mcp_sessions_each_lease_a_window_of_one_app_and_act_side_by_side_but_not_in_each_others() {
    let rig = Rig::start("pair");
    let (mut a, mut b) = (rig.bridge(), rig.bridge());
    let (sa, sb) = (a.session_id().unwrap().to_string(), b.session_id().unwrap().to_string());

    // nobody leases anything yet: the listing is what it always was
    let listed = ok(&mut a, "list_windows", json!({"app": APP}));
    assert!(listed.contains("[0] \"Notes\"") && listed.contains("[1] \"Report\"") && !listed.contains("leases"), "{listed}");

    let t = ok(&mut a, "manage_window", lease("0"));
    assert!(t.contains("leased window [0] \"Notes\"") && t.contains("only this session may act in it") && t.contains("30 s"), "{t}");
    let t = ok(&mut b, "manage_window", lease("1"));
    assert!(t.contains("leased window [1] \"Report\""), "{t}");

    // each acts in its own window, at the same time, from two threads
    let n = 10;
    let threads: Vec<_> = [(a, "0.1", "a"), (b, "1.1", "b")].into_iter().map(|(mut c, id, s)| {
        std::thread::spawn(move || { for _ in 0..n { ok(&mut c, "append_text", append(id, s)); } c })
    }).collect();
    let mut back: Vec<Client> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    let (mut b, mut a) = (back.pop().unwrap(), back.pop().unwrap());
    assert_eq!((value(&mut a, "0.1"), value(&mut a, "1.1")), ("a".repeat(n), "b".repeat(n)), "every action of both landed in its own window");

    // neither reaches into the other's window, and nothing is written there
    let t = err(&mut a, "append_text", append("1.1", "x"));
    assert!(t.starts_with("error: no_lease:") && t.contains("manage_window `lease`") && t.contains(&format!("session {sb}")), "the refusal names the holder and what to do: {t}");
    let t = err(&mut b, "set_value", json!({"app": APP, "id": "0.1", "text": "overwritten"}));
    assert!(t.starts_with("error: no_lease:") && t.contains(&sa), "{t}");
    assert_eq!((value(&mut a, "0.1"), value(&mut a, "1.1")), ("a".repeat(n), "b".repeat(n)), "the refused actions changed nothing");
    // a window operation on the other's window is refused too, and the other's window cannot be leased
    let t = err(&mut a, "manage_window", json!({"app": APP, "id": "1", "op": "move", "x": 5, "y": 5}));
    assert!(t.contains("no_lease"), "{t}");
    let t = err(&mut a, "manage_window", lease("1"));
    assert!(t.starts_with("error: locked:") && t.contains(&sb), "{t}");
    // what is the app's and not a window's (an undo, a menu) needs the app's lease, which a window holder does not take by itself
    let t = err(&mut b, "undo", json!({"app": APP}));
    assert!(t.starts_with("error: no_lease:") && t.contains("release your window leases"), "{t}");

    // the listing says who holds which window
    let listed = ok(&mut a, "list_windows", json!({"app": APP}));
    assert!(listed.contains("[0] \"Notes\": you, ") && listed.contains(&format!("[1] \"Report\": session {sb}")), "{listed}");
    let listed = ok(&mut b, "list_windows", json!({"app": APP}));
    assert!(listed.contains(&format!("[0] \"Notes\": session {sa}")) && listed.contains("[1] \"Report\": you, "), "{listed}");

    // a third bridge that leased nothing cannot take the app (its first action asks for the app's lease) while windows are held
    let mut c = rig.bridge();
    let t = err(&mut c, "append_text", append("0.1", "c"));
    assert!(t.starts_with("error: locked:") && t.contains("list_windows shows the leases"), "{t}");

    // release: the window is free for the other
    let t = ok(&mut b, "manage_window", release("1"));
    assert!(t.contains("released window [1]"), "{t}");
    ok(&mut a, "manage_window", lease("1"));
    ok(&mut a, "append_text", append("1.1", "!"));
    drop((a, b, c));

    // the audit log has every lease, release and refusal, under the session that made it, and its chain is whole
    let log = audit(&rig.audit);
    let has = |sid: &str, ev: &str, detail: &str, res: &str| log.iter().any(|(s, e, d, r)| s == sid && e == ev && d.contains(detail) && r == res);
    assert!(has(&sa, "lease.acquire", "window 0", "ok") && has(&sb, "lease.acquire", "window 1", "ok"), "{log:?}");
    assert!(has(&sa, "lease.acquire", "window 1", "locked") && has(&sb, "lease.release", "window 1", "ok"), "{log:?}");
    assert!(log.iter().any(|(s, e, _, r)| *s == sa && e == "act" && r == "no_lease"), "a refused action is audited: {log:?}");
    assert!(!log.iter().any(|(_, _, d, _)| d.contains("Notes") || d.contains("Report")), "window titles are never written to the log");
    let report = verify_audit_chain(&rig.audit).unwrap();
    assert!(report.broken.is_none(), "{:?}", report.broken);
}

#[test]
fn a_window_the_person_takes_back_is_refused_with_words_that_say_not_to_retry_and_comes_back_after() {
    let rig = Rig::start("person");
    let (mut a, mut b) = (rig.bridge(), rig.bridge());
    ok(&mut a, "manage_window", lease("0"));
    ok(&mut b, "manage_window", lease("1"));
    let mut person = rig.person();
    let dropped = person.take_back(APP, Some("0"), Some(60_000)).unwrap();
    assert_eq!(dropped.len(), 1);

    // the agent's next action and its attempt to lease again are refused, and told it is the person's, not another agent's
    let t = err(&mut a, "append_text", append("0.1", "late"));
    assert!(t.starts_with("error: no_lease: the person has taken this back") && t.contains("Do not retry") && t.contains(TAKEN_BACK), "{t}");
    let t = err(&mut a, "manage_window", lease("0"));
    assert!(t.starts_with("error: locked: the person has taken this back"), "{t}");
    let listed = ok(&mut a, "list_windows", json!({"app": APP}));
    assert!(listed.contains(&format!("[0] \"Notes\": {TAKEN_BACK}")), "{listed}");
    assert_eq!(value(&mut a, "0.1"), "", "nothing was written after the take-back");
    // the other agent's window is untouched by it
    ok(&mut b, "append_text", append("1.1", "still mine"));

    // the person gives it back: the agent leases it again and goes on
    person.give_back(APP, Some("0")).unwrap();
    ok(&mut a, "manage_window", lease("0"));
    ok(&mut a, "append_text", append("0.1", "back"));
    assert_eq!(value(&mut a, "0.1"), "back");
}

#[test]
fn a_bridge_that_disconnects_lets_its_windows_go() {
    let rig = Rig::start("drop");
    let mut b = rig.bridge();
    {
        let mut a = rig.bridge();
        ok(&mut a, "manage_window", lease("0"));
        assert!(err(&mut b, "manage_window", lease("0")).starts_with("error: locked:"));
    }
    eventually(|| !tool(&mut b, "manage_window", lease("0")).1);
    ok(&mut b, "append_text", append("0.1", "mine now"));
}

#[test]
fn without_a_daemon_there_is_nothing_to_lease_and_a_lease_is_not_a_step() {
    let mut local = Local(Engine::new(FakePlatform::with_tree(APP, two_windows()), Policy::deny(vec![])));
    let t = err(&mut local, "manage_window", lease("0"));
    assert!(t.starts_with("error: unsupported:") && t.contains("daemon"), "{t}");
    // the window listing says nothing of leases where there are none to say
    assert!(!ok(&mut local, "list_windows", json!({"app": APP})).contains("lease"));
    let t = err(&mut local, "run_steps", json!({"app": APP, "steps": [{"tool": "manage_window", "id": "0", "op": "lease"}]}));
    assert!(t.contains("invalid_input") && t.contains("not a step"), "{t}");
    // a dry run says what it would do and does it not
    let t = ok(&mut local, "manage_window", json!({"app": APP, "id": "0", "op": "lease", "dry_run": true}));
    assert!(t.starts_with("dry run: would lease window [0]"), "{t}");
}

/// The person's hint is never given on words alone: a session may name itself anything, and a refusal's detail carries that name.
#[test]
fn a_session_that_calls_itself_the_person_does_not_get_its_lease_read_as_a_take_back() {
    let rig = Rig::start("spoof");
    let mut a = rig.bridge();
    let mut spoof = Client::connect_named(&rig.sock, TAKEN_BACK).unwrap();
    ok(&mut spoof, "manage_window", lease("1"));
    ok(&mut a, "manage_window", lease("0"));
    let t = err(&mut a, "append_text", append("1.1", "x"));
    assert!(t.starts_with("error: no_lease: this session's lease does not cover this") && !t.contains("Do not retry"), "{t}");
    let t = err(&mut a, "manage_window", lease("1"));
    assert!(t.starts_with("error: locked: another agent holds this app"), "{t}");
}
