//! R5.5 (audit F5): one hung app must not hold the hub lock, so it cannot block reads, actions or the stop key of
//! other sessions on other apps.
//!
//! The platform here is a fake with two apps. Every call about `Hung` waits on a gate that the test opens by hand (a call
//! that never returns, as far as the rest of the system can tell); `Fine` answers at once. The sessions talk through
//! `handle_line_shared`, which is what each daemon connection thread runs. Nothing depends on timing for the claim being
//! proved: a read of `Fine` that finishes while `Hung`'s call is still parked can only have done so without the lock.
//!
//! The control (`a_backend_without_a_live_source_still_holds_the_lock_for_the_whole_read`) is the same scenario on the
//! old path, which does block: it shows these tests would fail against the single-lock code.
use deskhand_core::{
    Action, Check, Engine, ErrorCode, FakeDesktop, FakePlatform, Foreground, Hub, LiveSource, ManualClock, MemoryLog, Node, Outcome, Platform, Policy,
};
use deskhand_rpc::{handle_line, handle_line_shared, ConnState};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10); // only ever the ceiling of a wait that ends as soon as the thing happens
const BLOCKED_FOR: Duration = Duration::from_millis(400); // how long a call that must be blocked is watched

/// A gate: calls about the hung app park here until `open`, and say so (`entered`) when they arrive.
struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
    entered: Mutex<Sender<&'static str>>,
}

impl Gate {
    fn park(&self, what: &'static str) {
        let _ = self.entered.lock().unwrap().send(what);
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.cv.wait(open).unwrap();
        }
    }
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.cv.notify_all();
    }
}

fn text_app(name: &str) -> FakePlatform {
    let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title(name).with_children(vec![Node::new("", "AXTextArea").with_value("hello")])]);
    t.assign_ids();
    FakePlatform::with_tree(name, t)
}

/// Two apps. `live` says whether the backend gives the hub a handle for reading without its lock.
struct Gated {
    desk: FakeDesktop,
    gate: Arc<Gate>,
    live: bool,
    /// Whether the probe parks too (an action's quick look at the app) instead of the read.
    park_probe: bool,
    stop: Arc<AtomicBool>,
}

struct Live {
    gate: Arc<Gate>,
    trees: HashMap<String, Node>,
    park_probe: bool,
}

impl LiveSource for Live {
    fn tree_view(&self, app: &str, _menus: bool) -> Result<Node, ErrorCode> {
        if app == "Hung" { self.gate.park("read"); }
        self.trees.get(app).cloned().ok_or(ErrorCode::NotFound)
    }
    fn probe(&self, app: &str) -> Result<(), ErrorCode> {
        if self.park_probe && app == "Hung" {
            self.gate.park("probe");
            return Err(ErrorCode::Unavailable); // what a call that waited out the messaging timeout says
        }
        Ok(())
    }
}

impl Platform for Gated {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        if app == "Hung" && !self.park_probe { self.gate.park("read"); } // the old way: the read parks here, under the hub lock
        self.desk.tree(app)
    }
    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { self.desk.act(app, action) }
    fn foreground(&self, app: &str, action: &Action) -> Foreground { self.desk.foreground(app, action) }
    fn apps(&self) -> Result<Vec<String>, ErrorCode> { self.desk.apps() }
    fn aliases(&self, app: &str) -> Vec<String> { self.desk.aliases(app) }
    fn own_name(&self, app: &str) -> Option<String> { self.desk.own_name(app) }
    fn take_user_stop(&self) -> bool { self.stop.swap(false, Ordering::SeqCst) } // the key sampler's flag: no hub lock anywhere near it
    fn frontmost(&self) -> Option<String> { self.desk.frontmost() }
    fn diagnostics(&self) -> Vec<Check> { vec![] }
    fn live_source(&self) -> Option<Arc<dyn LiveSource>> {
        if !self.live { return None; }
        let trees = ["Hung", "Fine"].iter().map(|a| (a.to_string(), self.desk.tree(a).unwrap())).collect();
        Some(Arc::new(Live { gate: Arc::clone(&self.gate), trees, park_probe: self.park_probe }))
    }
}

struct Rig {
    hub: Arc<Mutex<Hub<Gated>>>,
    gate: Arc<Gate>,
    entered: Receiver<&'static str>,
    stop: Arc<AtomicBool>,
    log: MemoryLog,
}

fn rig(live: bool, park_probe: bool) -> Rig {
    let (tx, entered) = mpsc::channel();
    let gate = Arc::new(Gate { open: Mutex::new(false), cv: Condvar::new(), entered: Mutex::new(tx) });
    let stop = Arc::new(AtomicBool::new(false));
    let desk = FakeDesktop::new().with("Fine", text_app("Fine")).with("Hung", text_app("Hung"));
    let platform = Gated { desk, gate: Arc::clone(&gate), live, park_probe, stop: Arc::clone(&stop) };
    let log = MemoryLog::new();
    let hub = Hub::new(Engine::new(platform, Policy::deny(vec![])), Box::new(ManualClock::new(1_000)), Box::new(log.clone()));
    Rig { hub: Arc::new(Mutex::new(hub)), gate, entered, stop, log }
}

fn req(id: u64, method: &str, params: Value) -> String { json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string() }

fn call(hub: &Mutex<Hub<Gated>>, c: &mut ConnState, method: &str, params: Value) -> Value {
    serde_json::from_str(&handle_line_shared(hub, c, &req(1, method, params)).expect("a reply")).unwrap()
}

fn session(hub: &Mutex<Hub<Gated>>, name: &str) -> ConnState {
    let mut c = ConnState::default();
    let r = call(hub, &mut c, "session.open", json!({"name": name}));
    assert!(r["result"]["session"].is_string(), "{r}");
    c
}

/// A call made on its own thread, whose answer arrives on a channel: so a test can tell "still parked" from "answered".
fn spawn_call(rig: &Rig, mut conn: ConnState, method: &'static str, params: Value) -> Receiver<(ConnState, Value)> {
    let (tx, rx) = mpsc::channel();
    let hub = Arc::clone(&rig.hub);
    std::thread::spawn(move || {
        let r = call(&hub, &mut conn, method, params);
        let _ = tx.send((conn, r));
    });
    rx
}

/// A call that must be served while another app's call is parked: on its own thread, so that a lock that is held makes the
/// test fail after `WAIT` instead of hanging it.
fn served(rig: &Rig, c: &mut ConnState, method: &'static str, params: Value) -> Value {
    match spawn_call(rig, std::mem::take(c), method, params).recv_timeout(WAIT) {
        Ok((conn, r)) => { *c = conn; r }
        Err(_) => panic!("{method} was not served while another app's call was parked: the hub lock is held"),
    }
}

fn append(app: &str) -> Value { json!({"app": app, "action": {"type": "append_text", "id": "0.0", "text": "!"}}) }

#[test]
fn a_hung_read_does_not_block_reads_actions_or_the_stop_key_for_other_apps() {
    let rig = rig(true, false);
    let (a, mut b) = (session(&rig.hub, "a"), session(&rig.hub, "b"));
    assert!(call(&rig.hub, &mut b, "lease.acquire", json!({"app": "Fine"}))["result"].is_object());

    // session a reads the hung app: its platform call parks, and stays parked until the end of the test
    let hung = spawn_call(&rig, a, "tree", json!({"app": "Hung"}));
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok("read"), "the hung call is in the platform");

    // ... and session b is served all the same: a read of another app, an action in it
    let read = served(&rig, &mut b, "tree", json!({"app": "Fine"}));
    assert_eq!(read["result"]["role"], "AXApplication", "{read}");
    let act = served(&rig, &mut b, "act", append("Fine"));
    assert!(act["result"].is_object(), "{act}");
    assert!(hung.try_recv().is_err(), "the hung read is still parked");

    // the person presses Escape twice: b's next action is refused as stopped, and reads still work, while the hung call is still parked
    rig.stop.store(true, Ordering::SeqCst);
    let act = served(&rig, &mut b, "act", append("Fine"));
    assert_eq!(act["error"]["data"]["code"], "stopped", "{act}");
    assert_eq!(served(&rig, &mut b, "tree", json!({"app": "Fine"}))["result"]["role"], "AXApplication");
    assert!(hung.try_recv().is_err(), "still parked");

    // when the hung call does come back, its session gets the answer it asked for, counted and audited like any read
    rig.gate.open();
    let (mut a, answer) = hung.recv_timeout(WAIT).expect("the read finishes once the app answers");
    assert_eq!(answer["result"]["role"], "AXApplication", "{answer}");
    let m = call(&rig.hub, &mut a, "metrics", json!({}));
    assert_eq!((m["result"]["unlocked_reads"].as_u64(), m["result"]["reads"].as_u64()), (Some(3), Some(3)), "{m}");
    let reads = rig.log.records().iter().filter(|r| r.event == "tree" && r.result == "ok").count();
    assert_eq!(reads, 3, "one audit line per read, the hung one included");
}

#[test]
fn a_backend_without_a_live_source_still_holds_the_lock_for_the_whole_read() {
    // the control: the same hung read where the platform call is made under the hub lock, as the old code always did
    let rig = rig(false, false);
    let (a, mut b) = (session(&rig.hub, "a"), session(&rig.hub, "b"));
    let hung = spawn_call(&rig, a, "tree", json!({"app": "Hung"}));
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok("read"));
    let blocked = spawn_call(&rig, std::mem::take(&mut b), "tree", json!({"app": "Fine"}));
    assert!(blocked.recv_timeout(BLOCKED_FOR).is_err(), "b waits for the lock a's parked read holds: this is the old behaviour");
    rig.gate.open();
    assert!(hung.recv_timeout(WAIT).is_ok());
    let (_, r) = blocked.recv_timeout(WAIT).expect("b is served once the lock is free");
    assert_eq!(r["result"]["role"], "AXApplication");
}

#[test]
fn an_action_on_an_app_that_does_not_answer_is_refused_before_the_lock_and_nothing_is_sent() {
    let rig = rig(true, true);
    let (mut a, mut b) = (session(&rig.hub, "a"), session(&rig.hub, "b"));
    assert!(call(&rig.hub, &mut a, "lease.acquire", json!({"app": "Hung"}))["result"].is_object());
    assert!(call(&rig.hub, &mut b, "lease.acquire", json!({"app": "Fine"}))["result"].is_object());

    // a's action waits in the probe (outside the lock) ...
    let hung = spawn_call(&rig, a, "act", append("Hung"));
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok("probe"));
    // ... and b reads and acts meanwhile
    assert_eq!(served(&rig, &mut b, "tree", json!({"app": "Fine"}))["result"]["role"], "AXApplication");
    assert!(served(&rig, &mut b, "act", append("Fine"))["result"].is_object());
    assert!(hung.try_recv().is_err());

    // the probe times out: unavailable, with why, audited, counted, and the app was never touched
    rig.gate.open();
    let (mut a, answer) = hung.recv_timeout(WAIT).unwrap();
    assert_eq!(answer["error"]["data"]["code"], "unavailable", "{answer}");
    assert!(answer["error"]["data"]["detail"].as_str().unwrap().contains("nothing was sent"), "{answer}");
    let hub = rig.hub.lock().unwrap();
    assert!(hub.platform().desk.app("Hung").unwrap().sent.borrow().is_empty(), "nothing reached the hung app");
    drop(hub);
    let refused: Vec<_> = rig.log.records().into_iter().filter(|r| r.event == "act" && r.app.as_deref() == Some("Hung")).collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].result, "unavailable");
    assert!(refused[0].detail.as_deref().unwrap().contains("did not answer a probe"));
    assert!(!rig.log.records().iter().any(|r| r.event == "act.request" && r.app.as_deref() == Some("Hung")), "no intent was written for an action that never started");
    let m = call(&rig.hub, &mut a, "metrics", json!({}));
    assert_eq!(m["result"]["hung_app_refusals"], 1);
}

#[test]
fn a_probe_is_only_for_what_the_session_may_do_so_a_refusal_never_touches_the_app() {
    // no lease, a denied app, a launch, a key: none of them is probed, so none of them can park here
    let rig = rig(true, true);
    let mut a = session(&rig.hub, "a");
    let no_lease = call(&rig.hub, &mut a, "act", append("Hung"));
    assert_eq!(no_lease["error"]["data"]["code"], "no_lease", "{no_lease}");
    assert!(rig.entered.try_recv().is_err(), "a call without a lease was not probed");
    assert!(call(&rig.hub, &mut a, "lease.acquire", json!({"app": "Hung"}))["result"].is_object());
    let key = call(&rig.hub, &mut a, "act", json!({"app": "Hung", "action": {"type": "key", "key": "Return"}}));
    assert!(key["error"]["data"]["code"] != "unavailable", "{key}");
    assert!(rig.entered.try_recv().is_err(), "a key does not need the app's accessibility elements: not probed");
}

#[test]
fn a_read_through_the_live_path_answers_exactly_as_one_under_the_lock() {
    // the same requests down both paths: the replies, the audit lines and every counter but `unlocked_reads` agree
    let run = |shared: bool| {
        let rig = rig(true, false);
        rig.gate.open(); // nothing parks
        let mut c = session(&rig.hub, "same");
        let requests = [
            ("tree", json!({"app": "Fine"})),
            ("tree", json!({"app": "Fine", "menus": false})),
            ("tree", json!({"app": "Fine", "versioned": true})),
            ("tree", json!({"app": "Fine", "since_latest": true})),
            ("tree", json!({"app": "Nope"})),
        ];
        let mut replies = vec![];
        for (m, p) in requests {
            let line = req(7, m, p);
            let r = if shared { handle_line_shared(&rig.hub, &mut c, &line) } else { handle_line(&mut *rig.hub.lock().unwrap(), &mut c, &line) };
            replies.push(r.unwrap());
        }
        let mut metrics = call(&rig.hub, &mut c, "metrics", json!({}))["result"].clone();
        let unlocked = metrics["unlocked_reads"].as_u64().unwrap();
        for k in ["unlocked_reads", "read_ms"] { metrics.as_object_mut().unwrap().remove(k); }
        let audit: Vec<_> = rig.log.records().into_iter().map(|r| (r.event, r.app, r.result)).collect();
        (replies, metrics, audit, unlocked)
    };
    let (locked, shared) = (run(false), run(true));
    assert_eq!(locked.0, shared.0, "the answers");
    assert_eq!(locked.1, shared.1, "the counters");
    assert_eq!(locked.2, shared.2, "the audit log");
    assert_eq!((locked.3, shared.3), (0, 5), "every read went the live way (a failed one too), none on the old path");
}
