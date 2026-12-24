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
fn two_windows() -> Node { windows(&["Notes", "Report"]) }

/// Windows with these titles, side by side, each with a close button and a text area.
fn windows(titles: &[&str]) -> Node {
    let window = |n: usize, title: &str, x: i32| {
        let mut w = Node::new(n.to_string(), "AXWindow").with_title(title).with_children(vec![
            Node::new(format!("{n}.0"), "AXButton").with_title("Close"),
            Node::new(format!("{n}.1"), "AXTextArea").with_value(""),
        ]);
        w.bounds = Some(deskhand_core::Bounds::new(x, 25, 500, 400));
        w
    };
    Node::new("", "AXApplication").with_title(APP).with_children(titles.iter().enumerate().map(|(i, t)| window(i, t, 600 * i as i32)).collect())
}

struct Rig {
    hub: Arc<Mutex<Hub<FakePlatform>>>,
    sock: PathBuf,
    audit: PathBuf,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Rig {
    fn start(tag: &str) -> Self { Self::start_with(tag, two_windows()) }

    fn start_with(tag: &str, tree: Node) -> Self {
        let base = std::env::temp_dir().join(format!("dh-wl-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let (sock, audit) = (base.join("d.sock"), base.join("audit.jsonl"));
        let listener = bind(&sock).unwrap();
        let hub = Hub::new(Engine::new(FakePlatform::with_tree(APP, tree).with_menus(vec![deskhand_core::FakeMenu::menu("File", vec![deskhand_core::FakeMenu::item("Close")])]), Policy::deny(vec![])), Box::new(SystemClock), Box::new(FileLog::open(&audit).unwrap()));
        let hub = Arc::new(Mutex::new(hub));
        let stop = Arc::new(AtomicBool::new(false));
        let s = Arc::clone(&stop);
        let h = Arc::clone(&hub);
        let handle = std::thread::spawn(move || { serve(listener, h, s).unwrap(); });
        Rig { hub, sock, audit, stop, handle: Some(handle) }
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

/// The person's hint is never given on words alone: a session may name itself anything and an app may title a window anything, and a
/// refusal's detail carries both. Here the person really holds a window of the app, and another session, named with the person's
/// words, holds a window titled with them: only a refusal the person's hold caused gets the hint (the daemon's `error.data.holder`).
#[test]
fn a_session_or_a_title_that_spells_the_persons_words_is_not_taken_for_the_person_even_while_the_person_holds_a_window() {
    let spoofed = format!("Q3 {TAKEN_BACK}");
    let rig = Rig::start_with("spoof", windows(&["Notes", &spoofed, "Draft"]));
    let mut a = rig.bridge();
    let mut spoof = Client::connect_named(&rig.sock, TAKEN_BACK).unwrap();
    ok(&mut spoof, "manage_window", lease("1"));
    ok(&mut a, "manage_window", lease("2"));
    rig.person().take_back(APP, Some("0"), Some(60_000)).unwrap();
    // in the spoofer's window: the detail spells the person's words twice (name and title), and it is still another agent's
    let t = err(&mut a, "append_text", append("1.1", "x"));
    assert!(t.contains(TAKEN_BACK) && t.starts_with("error: no_lease: this session's lease does not cover this") && !t.contains("Do not retry"), "{t}");
    let t = err(&mut a, "manage_window", lease("1"));
    assert!(t.starts_with("error: locked: another agent holds this app") && !t.contains("Do not retry"), "{t}");
    // in the person's window: the hint, for an action and for a lease
    let t = err(&mut a, "append_text", append("0.1", "x"));
    assert!(t.starts_with("error: no_lease: the person has taken this back") && t.contains("Do not retry"), "{t}");
    let t = err(&mut a, "manage_window", lease("0"));
    assert!(t.starts_with("error: locked: the person has taken this back"), "{t}");
    // its own window still works
    ok(&mut a, "append_text", append("2.1", "mine"));
}

/// A bridge never believes it holds a window it does not: after the ids renumbered under its lease, after its lease lapsed, or after
/// the person took it, letting go (or being refused) reads what it holds again, so it is not stuck refusing every later action.
#[test]
fn a_lease_holder_is_never_stuck_after_a_renumbering_a_lapse_or_a_release_of_nothing() {
    let rig = Rig::start("stuck");
    let (mut a, mut b) = (rig.bridge(), rig.bridge());
    // a holds Report (1); b holds Notes (0) and closes it: Report is window 0 now
    ok(&mut a, "manage_window", lease("1"));
    ok(&mut b, "manage_window", lease("0"));
    ok(&mut b, "manage_window", json!({"app": APP, "id": "0", "op": "close"}));
    ok(&mut b, "manage_window", release("0"));
    let listed = ok(&mut a, "list_windows", json!({"app": APP}));
    assert!(listed.contains("[0] \"Report\": you, "), "the lease is shown under the id its window has now: {listed}");
    // a lets go by the id it sees now, which is not the id it leased: nothing of it is left on either side
    let t = ok(&mut a, "manage_window", release("0"));
    assert!(t.contains("released window [0]") || t.contains("nothing to release"), "{t}");
    assert!(a.leases(Some(APP)).unwrap().is_empty());
    // and its next action takes the app's lease as for any agent that holds no window
    ok(&mut a, "append_text", append("0.1", "after"));
    assert_eq!(value(&mut a, "0.1"), "after");
    a.release(APP).unwrap();

    // a lease that lapses: the refusal is the last one, and release says there is nothing to let go of
    a.lease_window(APP, "0", Some(1_000)).unwrap();
    std::thread::sleep(Duration::from_millis(1_200));
    let t = err(&mut a, "append_text", append("0.1", "late"));
    assert!(t.starts_with("error: no_lease:"), "{t}");
    let t = ok(&mut a, "manage_window", release("0"));
    assert!(t.starts_with("nothing to release"), "{t}");
    ok(&mut a, "append_text", append("0.1", "!"));
    a.release(APP).unwrap();
    // the same with no release in between: the refusal itself sets the bridge straight
    a.lease_window(APP, "0", Some(1_000)).unwrap();
    std::thread::sleep(Duration::from_millis(1_200));
    assert!(err(&mut a, "append_text", append("0.1", "late")).starts_with("error: no_lease:"));
    ok(&mut a, "append_text", append("0.1", "?"));
    assert_eq!(value(&mut a, "0.1"), "after!?");
}

/// What is the app's and not a window's, done by a capability (an Open panel's file, a browser tab), never widens a window holder to
/// the whole app: it is refused, and no app lease is left behind.
#[test]
fn a_window_holder_is_not_widened_to_the_app_by_a_capability_write() {
    let rig = Rig::start("widen");
    let mut a = rig.bridge();
    ok(&mut a, "manage_window", lease("0"));
    let own = a.session_id().unwrap().to_string();
    let pick = deskhand_core::Capability::FilePickerChoose { app: APP.into(), picker_id: "p0".into(), path: Some("/tmp/x".into()), timeout_ms: 100 };
    assert_eq!(deskhand_core::Api::capability(&mut a, &pick).unwrap_err(), deskhand_core::ErrorCode::NoLease);
    let held = a.leases(Some(APP)).unwrap();
    assert!(held.iter().all(|l| !(l.holder == own && l.scope == "app")), "no app lease was taken: {held:?}");
    assert!(held.iter().any(|l| l.holder == own && l.scope == "window"), "the window lease is kept: {held:?}");
}

/// A window the platform cannot place in the tree (`xN`: an X11 window no top-level element carries the title of) is not leased.
#[test]
fn a_window_with_no_place_in_the_tree_is_refused_with_a_reason() {
    let rig = Rig::start("xn");
    rig.hub.lock().unwrap().platform().edit_windows(|ws| ws.push(deskhand_core::FakeWindow::new("Inspector").at(10, 10, 200, 200)));
    let mut a = rig.bridge();
    let listed = ok(&mut a, "list_windows", json!({"app": APP}));
    assert!(listed.contains("[x2] \"Inspector\""), "{listed}");
    let t = err(&mut a, "manage_window", lease("x2"));
    assert!(t.starts_with("error: unsupported: this window cannot be leased") && t.contains("lease the app instead"), "{t}");
    assert!(a.leases(Some(APP)).unwrap().is_empty());
}

/// Every kind of action is held to the window it lands in, over MCP as in the hub: b holds Report and nothing of Notes, where the keyboard
/// focus is. A key or typed text goes to the focused window; a point lands in the window under it; a menu and an undo are the app's.
#[test]
fn every_kind_of_action_into_a_window_held_by_another_is_refused_over_mcp() {
    let rig = Rig::start("matrix");
    let (mut a, mut b) = (rig.bridge(), rig.bridge());
    ok(&mut a, "manage_window", lease("0"));
    ok(&mut b, "manage_window", lease("1"));
    let refused: Vec<(&str, Value)> = vec![
        ("type_text", json!({"app": APP, "text": "x"})),
        ("press_key", json!({"app": APP, "key": "return"})),
        ("click_at", json!({"app": APP, "x": 100, "y": 100})),
        ("hover", json!({"app": APP, "x": 100, "y": 100})),
        ("drag", json!({"app": APP, "x": 700, "y": 100, "to_x": 100, "to_y": 100})),
        ("scroll", json!({"app": APP, "x": 100, "y": 100, "dy": 3})),
        ("press", json!({"app": APP, "id": "0.0"})),
        ("perform", json!({"app": APP, "id": "0.1", "verb": "focus"})),
        ("set_value", json!({"app": APP, "id": "0.1", "text": "x"})),
        ("menu_action", json!({"app": APP, "path": ["File", "Close"]})),
        ("undo", json!({"app": APP})),
        ("run_steps", json!({"app": APP, "steps": [{"tool": "append_text", "id": "0.1", "text": "x"}]})),
    ];
    for (name, args) in refused {
        let t = err(&mut b, name, args);
        assert!(t.contains("no_lease"), "{name}: {t}");
    }
    assert_eq!(value(&mut a, "0.1"), "", "nothing reached a's window");
    // and the same in b's own window goes through
    ok(&mut b, "append_text", append("1.1", "mine"));
    ok(&mut b, "click_at", json!({"app": APP, "x": 700, "y": 100}));
}

/// A daemon from before window leases (protocol 0.13) ignores `window` and grants the whole app. The bridge must not report a window
/// lease it does not have, and must not keep the app lease it was handed instead.
#[test]
fn a_daemon_from_before_window_leases_is_not_taken_for_one_and_the_app_lease_it_gave_is_let_go() {
    use std::io::{BufRead, BufReader, Write};
    let base = std::env::temp_dir().join(format!("dh-wl-old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let sock = base.join("old.sock");
    let listener = bind(&sock).unwrap();
    let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        let stream = listener.accept().unwrap();
        let mut out = stream.try_clone().unwrap();
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            let req: Value = serde_json::from_str(&line).unwrap();
            let (method, params) = (req["method"].as_str().unwrap_or_default().to_string(), req["params"].clone());
            log.lock().unwrap().push((method.clone(), params));
            let result = match method.as_str() {
                "hello" => json!({"protocol_version": "0.13.0"}),
                "session.open" => json!({"session": "old-1"}),
                "lease.acquire" => json!({"ttl_ms": 30_000}), // the old answer: the app, whatever `window` said
                _ => json!({}),
            };
            if writeln!(out, "{}", json!({"jsonrpc": "2.0", "id": req["id"], "result": result})).is_err() { break; }
        }
    });
    let mut a = Client::connect_named(&sock, "mcp").unwrap();
    let t = err(&mut a, "manage_window", lease("0"));
    assert!(t.starts_with("error: unsupported:") && t.contains("older than protocol 0.14.0") && !t.contains("leased window"), "{t}");
    let calls = seen.lock().unwrap().clone();
    let release = calls.iter().find(|(m, _)| m == "lease.release").unwrap_or_else(|| panic!("the app lease was not let go: {calls:?}"));
    assert_eq!(release.1, json!({"app": APP}), "the whole app's lease, the one the old daemon gave");
    drop(a);
    let _ = std::fs::remove_dir_all(&base);
}

/// The same flow through `serve_stdio_eliciting` with elicitation turned on (PR #165): the elicitation wrapper must hand
/// window leases, lease listings and the person's take-back on to the daemon client, or they read as unsupported or lost.
#[test]
fn window_leases_and_a_take_back_work_the_same_with_elicitation_on() {
    // mutation check: drop any of the three forwards in `Eliciting`'s `Backend` impl and this fails
    use std::io::{BufRead, BufReader, Write};
    let rig = Rig::start("eliciting");
    let (mut to_server, server_in) = {
        let (r, w) = std::io::pipe().unwrap();
        (w, r)
    };
    let (server_out_r, server_out_w) = std::io::pipe().unwrap();
    let mut bridge = rig.bridge();
    let sid = bridge.session_id().unwrap().to_string();
    let sock = rig.sock.clone();
    let server = std::thread::spawn(move || {
        let mode = deskhand_mcp::ElicitMode::Remote(Box::new(deskhand_mcp::RemoteDecider::new(sock, sid)));
        deskhand_mcp::serve_stdio_eliciting(&mut bridge, server_in, server_out_w, mode).unwrap();
    });
    let mut from_server = BufReader::new(server_out_r);
    let mut n = 0;
    let mut call = |method: &str, params: Value| -> Value {
        n += 1;
        writeln!(to_server, "{}", json!({"jsonrpc": "2.0", "id": n, "method": method, "params": params})).unwrap();
        to_server.flush().unwrap();
        let mut line = String::new();
        from_server.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let r = call("initialize", json!({"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}}));
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25");
    let text = |r: &Value| r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string();
    let t = text(&call("tools/call", json!({"name": "manage_window", "arguments": lease("0")})));
    assert!(t.starts_with("leased window [0]"), "{t}");
    let t = text(&call("tools/call", json!({"name": "list_windows", "arguments": {"app": APP}})));
    assert!(t.contains("[0] \"Notes\": you,"), "the lease listing: {t}");
    rig.person().take_back(APP, Some("0"), Some(60_000)).unwrap();
    let t = text(&call("tools/call", json!({"name": "append_text", "arguments": append("0.1", "late")})));
    assert!(t.starts_with("error: no_lease: the person has taken this back"), "{t}");
    drop(to_server);
    server.join().unwrap();
}
