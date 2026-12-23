//! R5.5 / F5: the bridge to the browser extension is called without the hub lock, so a page that does not answer holds up the call
//! that asked and nobody else. Against a stand-in for the extension whose `snapshot` (a read of a page) waits on a gate the test opens.
//!
//! Also: what the session scope does when two sessions' calls reach the bridge from different threads (`LiveSource::scope` is made on the
//! thread that makes the call), and the control: the same hung page with the whole hub lock (`Hub::with_whole_lock`) blocks the others.
use deskhand_browser::{BrowserBridge, BrowserPlatform, Composite, SitePolicy};
use deskhand_core::{capability_shared, BrowserOp, CapResult, Capability, Engine, FakeDesktop, FakePlatform, Hub, ManualClock, MemoryLog, Policy, SharedDesktop, TabOwner};
use deskhand_rpc::{handle_line_shared, ConnState, Stream};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const WAIT: Duration = Duration::from_secs(10);
const BLOCKED_FOR: Duration = Duration::from_millis(400);

struct Gate { open: Mutex<bool>, cv: Condvar, entered: Mutex<mpsc::Sender<()>> }
impl Gate {
    fn park(&self) {
        let _ = self.entered.lock().unwrap().send(());
        let mut o = self.open.lock().unwrap();
        while !*o { o = self.cv.wait(o).unwrap(); }
    }
    fn open(&self) { *self.open.lock().unwrap() = true; self.cv.notify_all(); }
}

struct Rig {
    hub: Arc<Mutex<Hub<Composite<SharedDesktop>>>>,
    gate: Arc<Gate>,
    entered: mpsc::Receiver<()>,
    stop: Arc<AtomicBool>,
    path: std::path::PathBuf,
    _ext: Stream,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.gate.open();
        self.stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(&self.path);
    }
}

fn rig(name: &str, whole_lock: bool) -> Rig {
    let path = std::env::temp_dir().join(format!("dh-lock-{name}-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = deskhand_rpc::bind(&path).unwrap();
    let bridge = BrowserBridge::new(SitePolicy::allow_all()).with_auth(deskhand_browser::BridgeAuth::for_tests(SECRET));
    let stop = Arc::new(AtomicBool::new(false));
    let (b, s) = (bridge.clone(), Arc::clone(&stop));
    std::thread::spawn(move || { let _ = b.serve(listener, s); });
    // the stand-in extension: one tab; a page read waits on the gate; tabs it opens are numbered from 50
    let (tx, entered) = mpsc::channel();
    let gate = Arc::new(Gate { open: Mutex::new(false), cv: Condvar::new(), entered: Mutex::new(tx) });
    let sock = Stream::connect(&path).unwrap();
    writeln!(&sock, "{}", deskhand_browser::peer::auth_line(SECRET).trim_end()).unwrap();
    let mut w = sock.try_clone().unwrap();
    writeln!(w, "{}", json!({"type": "hello", "browser": "chrome"})).unwrap();
    let (g, mut reply) = (Arc::clone(&gate), sock.try_clone().unwrap());
    let tabs = Arc::new(Mutex::new(vec![json!({"tab": 41, "title": "Mine", "url": "https://a.test/home", "active": true, "showing": true})]));
    std::thread::spawn(move || {
        let mut next = 50;
        for line in BufReader::new(sock).lines() {
            let Ok(line) = line else { break };
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["type"] == "ready" { continue; }
            let id = v["id"].clone();
            let ans = match v["cmd"].as_str().unwrap_or("") {
                "tabs" => json!({"id": id, "ok": tabs.lock().unwrap().clone()}),
                "snapshot" => { g.park(); json!({"id": id, "ok": {"id": "", "role": "AXWebArea", "title": "Mine", "value": "https://a.test/home", "children": []}}) }
                "open_tab" => {
                    next += 1;
                    let url = v["url"].as_str().unwrap().to_string();
                    tabs.lock().unwrap().push(json!({"tab": next, "title": "t", "url": url, "active": false, "showing": false}));
                    json!({"id": id, "ok": {"tab": next, "url": url, "title": "t", "loading": false}})
                }
                _ => json!({"id": id, "err": "unsupported"}),
            };
            let _ = writeln!(reply, "{ans}");
        }
    });
    let t0 = Instant::now();
    while bridge.get("Chrome").is_none() { assert!(t0.elapsed() < Duration::from_secs(3), "Chrome never attached"); std::thread::sleep(Duration::from_millis(5)); }
    let desk = FakeDesktop::new().with("Fine", FakePlatform::new("Fine"));
    let composite = Composite { inner: SharedDesktop::new(desk), browser: BrowserPlatform::new(bridge) };
    let clock = ManualClock::new(1_000);
    let mut hub = Hub::new(Engine::new(composite, Policy::deny(vec![])).with_clock(Box::new(clock.clone())), Box::new(clock), Box::new(MemoryLog::new()));
    if whole_lock { hub = hub.with_whole_lock(); }
    Rig { hub: Arc::new(Mutex::new(hub)), gate, entered, stop, path, _ext: w }
}

fn call(hub: &Mutex<Hub<Composite<SharedDesktop>>>, c: &mut ConnState, method: &str, params: Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
    serde_json::from_str(&handle_line_shared(hub, c, &line).expect("a reply")).unwrap()
}

fn spawn_call(rig: &Rig, mut conn: ConnState, method: &'static str, params: Value) -> mpsc::Receiver<(ConnState, Value)> {
    let (tx, rx) = mpsc::channel();
    let hub = Arc::clone(&rig.hub);
    std::thread::spawn(move || { let r = call(&hub, &mut conn, method, params); let _ = tx.send((conn, r)); });
    rx
}

fn session(hub: &Mutex<Hub<Composite<SharedDesktop>>>, name: &str) -> ConnState {
    let mut c = ConnState::default();
    assert!(call(hub, &mut c, "session.open", json!({"name": name}))["result"]["session"].is_string());
    c
}

#[test]
fn a_page_that_does_not_answer_holds_up_its_own_read_and_not_a_native_apps() {
    let r = rig("hung", false);
    let (a, mut b) = (session(&r.hub, "a"), session(&r.hub, "b"));
    let hung = spawn_call(&r, a, "tree", json!({"app": "Chrome"}));
    r.entered.recv_timeout(WAIT).expect("the page read is in the extension");
    let served = spawn_call(&r, std::mem::take(&mut b), "tree", json!({"app": "Fine"}));
    let (mut b, answer) = served.recv_timeout(WAIT).expect("a read of another app is served while the page is parked: the hub lock is not held");
    assert_eq!(answer["result"]["role"], "AXApplication", "{answer}");
    assert!(call(&r.hub, &mut b, "lease.acquire", json!({"app": "Fine"}))["result"].is_object());
    let act = spawn_call(&r, std::mem::take(&mut b), "act", json!({"app": "Fine", "action": {"type": "append_text", "id": "0.0", "text": "!"}}));
    assert!(act.recv_timeout(WAIT).is_ok(), "and so is an action in it");
    assert!(hung.try_recv().is_err(), "the page read is still parked");
    r.gate.open();
    let (mut a, answer) = hung.recv_timeout(WAIT).expect("the read finishes once the page answers");
    assert_eq!(answer["result"]["children"][0]["role"], "AXWebArea", "{answer}");
    let m = call(&r.hub, &mut a, "metrics", json!({}));
    assert!(m["result"]["unlocked_reads"].as_u64().unwrap() >= 2, "the page read went the unlocked way: {m}");
}

#[test]
fn control_with_the_whole_lock_a_page_that_does_not_answer_blocks_every_other_app() {
    let r = rig("whole", true);
    let (a, b) = (session(&r.hub, "a"), session(&r.hub, "b"));
    let hung = spawn_call(&r, a, "tree", json!({"app": "Chrome"}));
    r.entered.recv_timeout(WAIT).expect("the page read is in the extension");
    let blocked = spawn_call(&r, b, "tree", json!({"app": "Fine"}));
    assert!(blocked.recv_timeout(BLOCKED_FOR).is_err(), "the hub lock is held for the whole read: this is the old behaviour");
    r.gate.open();
    assert!(hung.recv_timeout(WAIT).is_ok());
    assert!(blocked.recv_timeout(WAIT).is_ok());
}

#[test]
fn tabs_opened_through_the_unlocked_path_belong_to_the_session_that_opened_them() {
    // each call is scoped to its session on the thread that makes it: one session's tab is not given to another
    let r = rig("scope", false);
    r.gate.open();
    let (mut a, mut b) = (session(&r.hub, "a"), session(&r.hub, "b"));
    let (sa, sb) = (a.session.clone().unwrap(), b.session.clone().unwrap());
    let open = |sid: &str, url: &str| -> CapResult {
        let (hub, sid, req) = (Arc::clone(&r.hub), sid.to_string(), Capability::Browser { app: "Chrome".into(), op: BrowserOp::OpenTab { url: url.into() } });
        std::thread::spawn(move || capability_shared(&hub, &sid, &req, |_| {}, |_, r| r)).join().unwrap().unwrap()
    };
    let list = |sid: &str| -> Vec<(i64, Option<TabOwner>)> {
        let (hub, sid) = (Arc::clone(&r.hub), sid.to_string());
        let req = Capability::Browser { app: "Chrome".into(), op: BrowserOp::Tabs };
        match std::thread::spawn(move || capability_shared(&hub, &sid, &req, |_| {}, |_, r| r)).join().unwrap().unwrap() {
            CapResult::Tabs { tabs } => tabs.into_iter().map(|t| (t.id, t.owner)).collect(),
            o => panic!("{o:?}"),
        }
    };
    assert!(call(&r.hub, &mut a, "lease.acquire", json!({"app": "Chrome"}))["result"].is_object());
    let CapResult::Tab(ta) = open(&sa, "https://x.test/") else { panic!() };
    assert!(call(&r.hub, &mut a, "lease.release", json!({"app": "Chrome"}))["result"].is_object());
    assert!(call(&r.hub, &mut b, "lease.acquire", json!({"app": "Chrome"}))["result"].is_object());
    let CapResult::Tab(tb) = open(&sb, "https://y.test/") else { panic!() };
    let (la, lb) = (list(&sa), list(&sb));
    assert!(la.contains(&(ta.id, Some(TabOwner::Created))) && la.contains(&(tb.id, None)), "a's own tab is its own, b's is not: {la:?}");
    assert!(lb.contains(&(tb.id, Some(TabOwner::Created))) && lb.contains(&(ta.id, None)), "and the other way round: {lb:?}");
}
