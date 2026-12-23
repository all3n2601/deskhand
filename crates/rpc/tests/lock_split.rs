//! R5.5 (audit F5): one hung app must not hold the hub lock, so it cannot block reads, actions or the stop key of
//! other sessions on other apps.
//!
//! The platform here is a fake with two apps. Every call about `Hung` waits on a gate that the test opens by hand (a call
//! that never returns, as far as the rest of the system can tell); `Fine` answers at once. The sessions talk through
//! `handle_line_shared`, which is what each daemon connection thread runs. Nothing depends on timing for the claim being
//! proved: a read of `Fine` that finishes while `Hung`'s call is still parked can only have done so without the lock.
//!
//! F5 (below the read tests): the same for actions. `SharedDesktop` is a fake whose actions can be made from any thread, and whose
//! `act` for the app `Hung` parks on the gate. An action on `Hung` is then parked in the platform; the tests show another app's read,
//! action and the stop flag are served meanwhile, that two actions on `Hung` still take turns, and that the same scenario on a
//! backend without a `LiveSource` blocks (the control).
//!
//! The control (`a_backend_without_a_live_source_still_holds_the_lock_for_the_whole_read`) is the same scenario on the
//! old path, which does block: it shows these tests would fail against the single-lock code.
use deskhand_core::{
    act_shared, Action, Check, Engine, ErrorCode, FakeDesktop, FakePlatform, Foreground, Hub, LiveSource, ManualClock, MemoryLog, Node, Outcome, Platform, Policy, SharedDesktop,
};
use deskhand_rpc::{handle_line, handle_line_shared, ConnState};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

struct Rig<P: Platform + Send + 'static> {
    hub: Arc<Mutex<Hub<P>>>,
    gate: Arc<Gate>,
    entered: Receiver<&'static str>,
    stop: Arc<AtomicBool>,
    log: MemoryLog,
}

fn rig(live: bool, park_probe: bool) -> Rig<Gated> {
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

fn call<P: Platform>(hub: &Mutex<Hub<P>>, c: &mut ConnState, method: &str, params: Value) -> Value {
    serde_json::from_str(&handle_line_shared(hub, c, &req(1, method, params)).expect("a reply")).unwrap()
}

fn session<P: Platform>(hub: &Mutex<Hub<P>>, name: &str) -> ConnState {
    let mut c = ConnState::default();
    let r = call(hub, &mut c, "session.open", json!({"name": name}));
    assert!(r["result"]["session"].is_string(), "{r}");
    c
}

/// A call made on its own thread, whose answer arrives on a channel: so a test can tell "still parked" from "answered".
fn spawn_call<P: Platform + Send + 'static>(rig: &Rig<P>, mut conn: ConnState, method: &'static str, params: Value) -> Receiver<(ConnState, Value)> {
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
fn served<P: Platform + Send + 'static>(rig: &Rig<P>, c: &mut ConnState, method: &'static str, params: Value) -> Value {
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
        for k in ["unlocked_reads", "read_ms", "hub_lock"] { metrics.as_object_mut().unwrap().remove(k); }
        let audit: Vec<_> = rig.log.records().into_iter().map(|r| (r.event, r.app, r.result)).collect();
        (replies, metrics, audit, unlocked)
    };
    let (locked, shared) = (run(false), run(true));
    assert_eq!(locked.0, shared.0, "the answers");
    assert_eq!(locked.1, shared.1, "the counters");
    assert_eq!(locked.2, shared.2, "the audit log");
    assert_eq!((locked.3, shared.3), (0, 5), "every read went the live way (a failed one too), none on the old path");
}

// ---------------------------------------------------------------- F5: actions

/// Two apps again, on a desktop whose platform calls can be made from any thread. `act` calls about `Hung` park on the gate (and
/// are counted while they are inside it); `live` says whether the backend gives the hub a handle for acting without its lock.
struct ActRig {
    rig: Rig<SharedDesktop>,
    clock: ManualClock,
    /// The most calls about `Hung` that were ever inside the platform together.
    max_inside: Arc<AtomicUsize>,
    /// A call about `Boom` panics once, while this is set.
    boom: Arc<AtomicBool>,
}

fn act_rig(live: bool) -> ActRig {
    let (tx, entered) = mpsc::channel();
    let gate = Arc::new(Gate { open: Mutex::new(false), cv: Condvar::new(), entered: Mutex::new(tx) });
    let (inside, max_inside, boom) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
    let hook: deskhand_core::CallHook = {
        let (gate, inside, max_inside, boom) = (Arc::clone(&gate), Arc::clone(&inside), Arc::clone(&max_inside), Arc::clone(&boom));
        Arc::new(move |kind, app| {
            if kind == "act" && app == "Boom" && boom.swap(false, Ordering::SeqCst) { panic!("the platform call panicked"); }
            if kind == "act" && app == "Hung" {
                max_inside.fetch_max(inside.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                gate.park("act");
                inside.fetch_sub(1, Ordering::SeqCst);
            }
        })
    };
    let desk = FakeDesktop::new().with("Fine", text_app("Fine")).with("Hung", text_app("Hung")).with("Boom", text_app("Boom"));
    let mut shared = SharedDesktop::new(desk).with_hook(hook);
    if !live { shared = shared.without_live(); }
    let stop = shared.stop_flag();
    let (log, clock) = (MemoryLog::new(), ManualClock::new(1_000));
    let hub = Hub::new(Engine::new(shared, Policy::deny(vec![])).with_clock(Box::new(clock.clone())), Box::new(clock.clone()), Box::new(log.clone()));
    ActRig { rig: Rig { hub: Arc::new(Mutex::new(hub)), gate, entered, stop, log }, clock, max_inside, boom }
}

fn lease(rig: &Rig<SharedDesktop>, c: &mut ConnState, app: &str) { assert!(served(rig, c, "lease.acquire", json!({"app": app}))["result"].is_object()); } // `served`: a held lock fails the test instead of hanging it

fn events(rig: &Rig<SharedDesktop>) -> Vec<String> {
    rig.log.records().into_iter().filter(|r| matches!(r.event.as_str(), "act" | "act.request")).map(|r| format!("{} {} {}", r.event, r.app.unwrap_or_default(), r.result)).collect()
}

#[test]
fn a_hung_action_does_not_block_reads_actions_or_the_stop_key_for_other_apps() {
    let r = act_rig(true);
    let rig = &r.rig;
    let (mut a, mut b) = (session(&rig.hub, "a"), session(&rig.hub, "b"));
    lease(rig, &mut a, "Hung");
    lease(rig, &mut b, "Fine");

    // session a acts on the hung app: its platform call parks, and stays parked until the end of the test
    let hung = spawn_call(rig, a, "act", append("Hung"));
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok("act"), "the hung call is in the platform");

    // ... and session b is served all the same: a read of another app, two actions in it
    assert_eq!(served(rig, &mut b, "tree", json!({"app": "Fine"}))["result"]["role"], "AXApplication");
    assert!(served(rig, &mut b, "act", append("Fine"))["result"].is_object());
    assert!(served(rig, &mut b, "act", json!({"app": "Fine", "action": {"type": "set_value", "id": "0.0", "text": "x"}}))["result"].is_object());
    assert!(hung.try_recv().is_err(), "the hung action is still parked");

    // the person presses Escape twice: b's next action is refused as stopped and reads still work, while the hung call is still parked
    rig.stop.store(true, Ordering::SeqCst);
    let act = served(rig, &mut b, "act", append("Fine"));
    assert_eq!(act["error"]["data"]["code"], "stopped", "{act}");
    assert_eq!(served(rig, &mut b, "tree", json!({"app": "Fine"}))["result"]["role"], "AXApplication");
    assert!(hung.try_recv().is_err(), "still parked");

    // while it is parked, the audit log already holds its intent and none of its result, and b's actions are written around it
    let mid = events(rig);
    assert_eq!(mid.first().map(String::as_str), Some("act.request Hung pending"), "{mid:?}");
    assert!(!mid.contains(&"act Hung ok".to_string()), "{mid:?}");
    assert!(mid.contains(&"act Fine ok".to_string()), "{mid:?}");

    // when the hung call does come back, its session gets the answer it asked for, recorded like any action
    rig.gate.open();
    let (mut a, answer) = hung.recv_timeout(WAIT).expect("the action finishes once the app answers");
    assert!(answer["result"]["verified"].as_bool().unwrap(), "{answer}");
    let all = events(rig);
    let (req, done) = (all.iter().position(|e| e == "act.request Hung pending").unwrap(), all.iter().position(|e| e == "act Hung ok").unwrap());
    let fine = all.iter().position(|e| e == "act Fine ok").unwrap();
    assert!(req < fine && fine < done, "b's action is between a's intent and a's result: {all:?}");
    let m = call(&rig.hub, &mut a, "metrics", json!({}));
    assert_eq!(m["result"]["unlocked_actions"], 3, "the hung action and b's two actions that ran, none of the refused: {m}");
    assert_eq!(m["result"]["actions"], 3, "{m}");
    assert_eq!(m["result"]["stopped_refusals"], 1, "{m}");
}

#[test]
fn a_backend_without_a_live_source_still_holds_the_lock_for_the_whole_action() {
    // the control: the same hung action where the platform call is made under the hub lock, as the old code always did
    let r = act_rig(false);
    let rig = &r.rig;
    let (mut a, mut b) = (session(&rig.hub, "a"), session(&rig.hub, "b"));
    lease(rig, &mut a, "Hung");
    lease(rig, &mut b, "Fine");
    let hung = spawn_call(rig, a, "act", append("Hung"));
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok("act"));
    let blocked = spawn_call(rig, std::mem::take(&mut b), "act", append("Fine"));
    assert!(blocked.recv_timeout(BLOCKED_FOR).is_err(), "b waits for the lock a's parked action holds: this is the old behaviour");
    rig.gate.open();
    assert!(hung.recv_timeout(WAIT).is_ok());
    let (mut b, reply) = blocked.recv_timeout(WAIT).expect("b is served once the lock is free");
    assert!(reply["result"].is_object());
    let m = call(&rig.hub, &mut b, "metrics", json!({}));
    assert_eq!(m["result"]["unlocked_actions"], 0, "no call was made without the lock: {m}");
}

#[test]
fn two_actions_on_one_app_take_turns_and_never_run_in_it_together() {
    let r = act_rig(true);
    let rig = &r.rig;
    let (mut a, mut b) = (session(&rig.hub, "a"), session(&rig.hub, "b"));
    lease(rig, &mut a, "Hung");
    let first = spawn_call(rig, a, "act", append("Hung"));
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok("act"));

    // a's lease lapses while its action is parked and b takes the app: b's action is legitimate, and must wait its turn
    r.clock.advance(31_000);
    lease(rig, &mut b, "Hung");
    let second = spawn_call(rig, b, "act", append("Hung"));
    assert!(rig.entered.recv_timeout(BLOCKED_FOR).is_err(), "b's action must not reach the platform while a's is in it");
    assert!(second.try_recv().is_err(), "and is not answered");
    assert_eq!(r.max_inside.load(Ordering::SeqCst), 1);

    rig.gate.open(); // a's call returns; b's goes in (the gate stays open)
    let (mut a, one) = first.recv_timeout(WAIT).unwrap();
    assert!(one["result"].is_object(), "{one}");
    let (_, two) = second.recv_timeout(WAIT).expect("b's turn comes");
    assert!(two["result"].is_object(), "{two}");
    assert_eq!(r.max_inside.load(Ordering::SeqCst), 1, "never two in the app together");
    let all = events(rig);
    let pos = |e: &str| all.iter().position(|x| x == e).unwrap_or_else(|| panic!("{e} not in {all:?}"));
    assert!(pos("act Hung ok") < all.iter().rposition(|x| x == "act.request Hung pending").unwrap(), "a's result is written before b's intent: {all:?}");
    let m = call(&rig.hub, &mut a, "metrics", json!({}));
    assert_eq!(m["result"]["lane_waits"], 1, "{m}");
}

#[test]
fn the_plugin_hosts_path_waits_for_the_app_too() {
    // `act_shared` is what the plugin host calls; it must not run in an app a connection's action is in
    let r = act_rig(true);
    let rig = &r.rig;
    let (mut a, mut p) = (session(&rig.hub, "a"), session(&rig.hub, "plugin"));
    lease(rig, &mut a, "Hung");
    let first = spawn_call(rig, a, "act", append("Hung"));
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok("act"));
    r.clock.advance(31_000);
    lease(rig, &mut p, "Hung");
    let psid = p.session.clone().unwrap();
    let hub = Arc::clone(&rig.hub);
    let (tx, plugin) = mpsc::channel();
    std::thread::spawn(move || {
        let action = Action::AppendText(deskhand_core::ElementId("0.0".into()), "!".into());
        let _ = tx.send(act_shared(&hub, &psid, "Hung", &action, |_| {}, |_, r| r));
    });
    assert!(rig.entered.recv_timeout(BLOCKED_FOR).is_err(), "the plugin's action waits for the app's turn");
    assert!(plugin.try_recv().is_err());
    rig.gate.open();
    assert!(first.recv_timeout(WAIT).is_ok());
    assert!(plugin.recv_timeout(WAIT).expect("its turn comes").is_ok());
    assert_eq!(r.max_inside.load(Ordering::SeqCst), 1);
}

#[test]
fn a_panic_in_the_platform_call_closes_the_intent_and_frees_the_apps_turn() {
    let r = act_rig(true);
    let rig = &r.rig;
    let mut a = session(&rig.hub, "a");
    lease(rig, &mut a, "Boom");
    r.boom.store(true, Ordering::SeqCst);
    let (hub, line) = (Arc::clone(&rig.hub), req(1, "act", append("Boom")));
    let mut conn = std::mem::take(&mut a);
    let t = std::thread::spawn(move || { let _ = handle_line_shared(&hub, &mut conn, &line); conn });
    assert!(t.join().is_err(), "the panic goes on to the thread, as it always did");
    let acts: Vec<_> = rig.log.records().into_iter().filter(|x| x.app.as_deref() == Some("Boom") && x.event.starts_with("act")).map(|x| format!("{} {}", x.event, x.result)).collect();
    assert_eq!(acts, ["act.request pending", "act unavailable"], "the intent has its closing line");
    // the app's turn was given back and the hub is usable: the next action on it goes through
    let mut a2 = session(&rig.hub, "a2");
    r.clock.advance(31_000);
    lease(rig, &mut a2, "Boom");
    assert!(served(rig, &mut a2, "act", append("Boom"))["result"].is_object());
}

#[test]
fn an_action_through_the_unlocked_path_answers_exactly_as_one_under_the_lock() {
    // the same requests down both paths: the replies, the audit lines and every counter but the ones about where the call was made agree
    let run = |shared: bool| {
        let r = act_rig(true);
        r.rig.gate.open();
        let rig = &r.rig;
        let mut c = session(&rig.hub, "same");
        for app in ["Fine", "Hung"] { lease(rig, &mut c, app); }
        let requests = [
            ("act", append("Fine")),
            ("act", json!({"app": "Fine", "action": {"type": "set_value", "id": "0.0", "text": "v"}})),
            ("act", json!({"app": "Fine", "action": {"type": "undo"}})),
            ("act", json!({"app": "Fine", "action": {"type": "click", "id": "9.9"}})),
            ("act", json!({"app": "Fine", "action": {"type": "key", "key": "Return"}})),
            ("act", json!({"app": "Fine", "action": {"type": "type_text", "text": "hi"}})),
            ("act", append("Hung")),
            ("act", json!({"app": "Nope", "action": {"type": "click", "id": "0.0"}})),
            ("act", json!({"app": "Fine", "action": {"type": "nonsense"}})),
        ];
        let mut replies = vec![];
        for (m, p) in requests {
            let line = req(7, m, p);
            let reply = if shared { handle_line_shared(&rig.hub, &mut c, &line) } else { handle_line(&mut *rig.hub.lock().unwrap(), &mut c, &line) };
            let mut v: Value = serde_json::from_str(&reply.unwrap()).unwrap();
            if let Some(o) = v["result"].as_object_mut() { o.remove("elapsed_ms"); }
            replies.push(v);
        }
        let mut metrics = call(&rig.hub, &mut c, "metrics", json!({}))["result"].clone();
        let unlocked = metrics["unlocked_actions"].as_u64().unwrap();
        for k in ["unlocked_actions", "action_ms", "read_ms", "lane_waits", "front_lane_waits", "unlocked_decide_reads", "unlocked_capabilities", "hub_lock"] { metrics.as_object_mut().unwrap().remove(k); }
        let audit: Vec<_> = rig.log.records().into_iter().map(|x| (x.event, x.app, x.detail, x.result)).collect();
        (replies, metrics, audit, unlocked)
    };
    let (locked, shared) = (run(false), run(true));
    assert_eq!(locked.0, shared.0, "the answers");
    assert_eq!(locked.1, shared.1, "the counters");
    assert_eq!(locked.2, shared.2, "the audit log");
    assert_eq!((locked.3, shared.3), (0, 7), "seven actions were let through to the platform, each through the unlocked path, none on the old one");
}

// ---------------------------------------------------------------- F5, the rest: bring-forward, quit, secrets, capability, decide reads

const VAULT_VALUE: &str = "vault-fixture-value-1";

/// Two apps (and a third), where the calls of the kinds in `parks` about `Hung` park on the gate. `shape` changes what the backend says yes to.
fn park_rig(parks: &'static [&'static str], shape: impl FnOnce(&mut deskhand_core::LiveCaps), rule: deskhand_core::ForegroundRule) -> ActRig {
    let (tx, entered) = mpsc::channel();
    let gate = Arc::new(Gate { open: Mutex::new(false), cv: Condvar::new(), entered: Mutex::new(tx) });
    let (inside, max_inside) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let hook: deskhand_core::CallHook = {
        let (gate, inside, max_inside) = (Arc::clone(&gate), Arc::clone(&inside), Arc::clone(&max_inside));
        Arc::new(move |kind, app| {
            if app == "Hung" && parks.contains(&kind) {
                max_inside.fetch_max(inside.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                gate.park(kind);
                inside.fetch_sub(1, Ordering::SeqCst);
            }
        })
    };
    let field = |name: &str| { let p = text_app(name); p.set_focus("AXSecureTextField", true); p }; // the only kind of field a secret goes to
    let desk = FakeDesktop::new().with("Fine", field("Fine")).with("Hung", field("Hung"));
    let shared = SharedDesktop::new(desk).with_hook(hook).with_caps(shape);
    let stop = shared.stop_flag();
    let secrets = deskhand_core::Secrets::memory(vec![("vault".into(), vec!["Hung".into(), "Fine".into()])], vec![("vault".into(), VAULT_VALUE.into())]);
    let (log, clock) = (MemoryLog::new(), ManualClock::new(1_000));
    let engine = Engine::new(shared, Policy::deny(vec![])).with_clock(Box::new(clock.clone())).with_secrets(secrets).with_foreground(rule).with_risky(deskhand_core::RiskyMode::Deny); // the risky gate reads the target in the decide step
    let hub = Hub::new(engine, Box::new(clock.clone()), Box::new(log.clone()));
    ActRig { rig: Rig { hub: Arc::new(Mutex::new(hub)), gate, entered, stop, log }, clock, max_inside, boom: Arc::new(AtomicBool::new(false)) }
}

/// What must hold while a call about `Hung` of this kind is parked in the platform: another session reads, acts and asks for a window
/// listing on another app. Returns the rig, the parked call's channel and the other session.
fn parked(parks: &'static [&'static str], shape: impl FnOnce(&mut deskhand_core::LiveCaps), rule: deskhand_core::ForegroundRule, action: Value, kind: &'static str) -> (ActRig, Receiver<(ConnState, Value)>, ConnState) {
    let r = park_rig(parks, shape, rule);
    let (mut a, mut b) = (session(&r.rig.hub, "a"), session(&r.rig.hub, "b"));
    lease(&r.rig, &mut a, "Hung");
    lease(&r.rig, &mut b, "Fine");
    let hung = spawn_call(&r.rig, a, "act", json!({"app": "Hung", "action": action}));
    assert_eq!(r.rig.entered.recv_timeout(WAIT), Ok(kind), "the hung call is in the platform");
    (r, hung, b)
}

/// The others are served while the call is parked: read, plain action, capability, stop key.
fn others_are_served(r: &ActRig, b: &mut ConnState) { others_are_served_with(r, b, true) }

fn others_are_served_with(r: &ActRig, b: &mut ConnState, stop: bool) {
    let rig = &r.rig;
    assert_eq!(served(rig, b, "tree", json!({"app": "Fine"}))["result"]["role"], "AXApplication");
    assert!(served(rig, b, "act", append("Fine"))["result"].is_object());
    let w = served(rig, b, "capability", json!({"type": "windows", "app": "Fine"}));
    assert_eq!(w["result"]["type"], "windows", "{w}");
    // `doctor` (the diagnostics method) answers too
    assert!(served(rig, b, "diagnostics", json!({}))["result"].is_array());
    if stop {
        rig.stop.store(true, Ordering::SeqCst);
        assert_eq!(served(rig, b, "act", append("Fine"))["error"]["data"]["code"], "stopped");
    }
}

fn finish(r: &ActRig, hung: Receiver<(ConnState, Value)>) -> Value {
    assert!(hung.try_recv().is_err(), "the hung call is still parked");
    r.rig.gate.open();
    hung.recv_timeout(WAIT).expect("the call finishes once the app answers").1
}

use deskhand_core::ForegroundRule;

#[test]
fn a_hung_bring_forward_does_not_block_other_apps() {
    // `--foreground allow`: a chord that needs the app in front first activates it: that activation is the call that parks
    let (r, hung, mut b) = parked(&["act"], |c| c.input_is_global = true, ForegroundRule::Allow, json!({"type": "key", "key": "cmd+s"}), "act");
    others_are_served(&r, &mut b);
    let answer = finish(&r, hung);
    assert!(answer["result"].is_object() || answer["error"].is_object(), "{answer}");
    let hub = r.rig.hub.lock().unwrap();
    assert!(hub.platform().with_desk(|d| d.app("Hung").unwrap().sent.borrow().iter().any(|s| s.contains("activate"))), "the app was brought forward before the chord");
}

#[test]
fn a_hung_activate_does_not_block_other_apps_but_two_uses_of_the_front_take_turns() {
    let (r, hung, mut b) = parked(&["act"], |c| c.input_is_global = true, ForegroundRule::Block, json!({"type": "activate"}), "act");
    let rig = &r.rig;
    // an action on another app that also uses the front waits for the front: only one such action at a time, whichever app it is in
    let second = spawn_call(rig, std::mem::take(&mut b), "act", json!({"app": "Fine", "action": {"type": "activate"}}));
    assert!(second.recv_timeout(BLOCKED_FOR).is_err(), "the second use of the front waits for the first");
    // ... while what does not use it is served
    let mut c = session(&rig.hub, "c");
    assert_eq!(served(rig, &mut c, "tree", json!({"app": "Fine"}))["result"]["role"], "AXApplication");
    assert!(hung.try_recv().is_err());
    rig.gate.open();
    assert!(hung.recv_timeout(WAIT).is_ok());
    let (mut b, reply) = second.recv_timeout(WAIT).expect("its turn comes");
    assert!(reply["result"].is_object() || reply["error"].is_object(), "{reply}");
    assert_eq!(r.max_inside.load(Ordering::SeqCst), 1);
    let m = call(&rig.hub, &mut b, "metrics", json!({}));
    assert!(m["result"]["front_lane_waits"].as_u64().unwrap() >= 1, "{m}");
}

#[test]
fn a_hung_quit_does_not_block_other_apps() {
    let (r, hung, mut b) = parked(&["quit"], |_| {}, ForegroundRule::Block, json!({"type": "quit"}), "quit");
    others_are_served(&r, &mut b);
    let answer = finish(&r, hung);
    assert!(answer["result"].is_object() || answer["error"].is_object(), "{answer}");
    let mut b = b;
    let m = call(&r.rig.hub, &mut b, "metrics", json!({}));
    assert!(m["result"]["unlocked_actions"].as_u64().unwrap() >= 2, "the quit went the unlocked way: {m}");
}

#[test]
fn a_hung_typed_secret_does_not_block_other_apps_and_the_value_is_never_logged() {
    // the backend here puts the value into its own answer (summary, before and after, delivery): none of it may reach the reply or the log
    let (r, hung, mut b) = parked(&["secret"], |c| c.leak_secret = true, ForegroundRule::Block, json!({"type": "type_secret", "name": "vault"}), "secret");
    others_are_served(&r, &mut b);
    let answer = finish(&r, hung);
    assert!(answer["result"].is_object(), "{answer}");
    let everything = format!("{answer} {:?}", r.rig.log.records());
    assert!(!everything.contains(VAULT_VALUE), "the secret is in the reply or the audit log");
    assert!(everything.contains("type_secret vault"), "the name is: {everything}");
}

#[test]
fn a_hung_capability_does_not_block_other_apps() {
    let r = park_rig(&["capability"], |_| {}, ForegroundRule::Block);
    let rig = &r.rig;
    let (a, mut b) = (session(&rig.hub, "a"), session(&rig.hub, "b"));
    let hung = spawn_call(rig, a, "capability", json!({"type": "windows", "app": "Hung"}));
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok("capability"));
    lease(rig, &mut b, "Fine");
    assert_eq!(served(rig, &mut b, "tree", json!({"app": "Fine"}))["result"]["role"], "AXApplication");
    assert!(served(rig, &mut b, "act", append("Fine"))["result"].is_object());
    let w = served(rig, &mut b, "capability", json!({"type": "windows", "app": "Fine"}));
    assert_eq!(w["result"]["type"], "windows", "{w}");
    assert!(hung.try_recv().is_err());
    rig.gate.open();
    let (mut a, answer) = hung.recv_timeout(WAIT).unwrap();
    assert_eq!(answer["result"]["type"], "windows", "{answer}");
    let m = call(&rig.hub, &mut a, "metrics", json!({}));
    assert_eq!(m["result"]["unlocked_capabilities"], 2, "{m}");
    let audited = rig.log.records().iter().filter(|x| x.event == "capability" && x.app.as_deref() == Some("Hung")).count();
    assert_eq!(audited, 1, "one audit line for the hung one, written when it came back");
}

#[test]
fn a_hung_read_in_the_decide_step_does_not_block_other_apps() {
    // a click reads the target's tree to judge it (the risky-control check): that read is made before the lock, so a hung app parks there
    let (r, hung, mut b) = parked(&["read"], |_| {}, ForegroundRule::Block, json!({"type": "click", "id": "0.0"}), "read");
    others_are_served_with(&r, &mut b, false); // (a stop now would refuse the parked action's own decision: that is its own test)
    let _ = finish(&r, hung);
    let m = call(&r.rig.hub, &mut b, "metrics", json!({}));
    assert!(m["result"]["unlocked_decide_reads"].as_u64().unwrap() >= 1, "{m}");
}

#[test]
fn controls_a_backend_that_cannot_make_these_calls_unlocked_still_blocks_on_them() {
    // each kind again with the backend's say taken away: the same hung call now holds the hub lock, so the others wait
    type Take = fn(&mut deskhand_core::LiveCaps);
    let cases: [(&'static str, Value, Take); 3] = [
        ("quit", json!({"type": "quit"}), |c| c.quit = false),
        ("secret", json!({"type": "type_secret", "name": "vault"}), |c| c.secret = false),
        ("act", json!({"type": "append_text", "id": "0.0", "text": "!"}), |c| c.act = false),
    ];
    for (kind, action, shape) in cases {
        let parks: &'static [&'static str] = match kind { "quit" => &["quit"], "secret" => &["secret"], _ => &["act"] };
        let (r, hung, b) = parked(parks, shape, ForegroundRule::Block, action, kind);
        let blocked = spawn_call(&r.rig, b, "tree", json!({"app": "Fine"}));
        assert!(blocked.recv_timeout(BLOCKED_FOR).is_err(), "{kind}: without the backend's say the call is made under the lock and the others wait");
        r.rig.gate.open();
        assert!(hung.recv_timeout(WAIT).is_ok());
        assert!(blocked.recv_timeout(WAIT).is_ok(), "{kind}: served once the lock is free");
    }
    // the same for a capability
    let r = park_rig(&["capability"], |c| c.capability = false, ForegroundRule::Block);
    let (a, b) = (session(&r.rig.hub, "a"), session(&r.rig.hub, "b"));
    let hung = spawn_call(&r.rig, a, "capability", json!({"type": "windows", "app": "Hung"}));
    assert_eq!(r.rig.entered.recv_timeout(WAIT), Ok("capability"));
    let blocked = spawn_call(&r.rig, b, "tree", json!({"app": "Fine"}));
    assert!(blocked.recv_timeout(BLOCKED_FOR).is_err(), "capability: the same");
    r.rig.gate.open();
    assert!(hung.recv_timeout(WAIT).is_ok());
    assert!(blocked.recv_timeout(WAIT).is_ok());
}

#[test]
fn the_new_unlocked_paths_answer_exactly_as_the_whole_lock_does() {
    // activate, a chord that brings the app forward, a quit, a typed secret, a window listing and a risky-gated click: down both paths
    let run = |shared: bool| {
        let r = park_rig(&[], |c| c.input_is_global = true, ForegroundRule::Allow);
        let rig = &r.rig;
        let mut c = session(&rig.hub, "same");
        for app in ["Fine", "Hung"] { lease(rig, &mut c, app); }
        let requests = [
            ("act", json!({"app": "Fine", "action": {"type": "activate"}})),
            ("act", json!({"app": "Fine", "action": {"type": "key", "key": "cmd+s"}})),
            ("act", json!({"app": "Fine", "action": {"type": "type_secret", "name": "vault"}})),
            ("act", json!({"app": "Fine", "action": {"type": "type_secret", "name": "nope"}})),
            ("act", json!({"app": "Fine", "action": {"type": "click", "id": "0.0"}})),
            ("capability", json!({"type": "windows", "app": "Fine"})),
            ("capability", json!({"type": "windows", "app": "Nope"})),
            ("act", json!({"app": "Hung", "action": {"type": "quit"}})),
        ];
        let mut replies = vec![];
        for (m, p) in requests {
            let line = req(7, m, p);
            let reply = if shared { handle_line_shared(&rig.hub, &mut c, &line) } else { handle_line(&mut *rig.hub.lock().unwrap(), &mut c, &line) };
            let mut v: Value = serde_json::from_str(&reply.unwrap()).unwrap();
            if let Some(o) = v["result"].as_object_mut() { o.remove("elapsed_ms"); }
            replies.push(v);
        }
        let mut metrics = call(&rig.hub, &mut c, "metrics", json!({}))["result"].clone();
        let unlocked = (metrics["unlocked_actions"].as_u64().unwrap(), metrics["unlocked_capabilities"].as_u64().unwrap());
        for k in ["unlocked_actions", "action_ms", "read_ms", "lane_waits", "front_lane_waits", "unlocked_decide_reads", "unlocked_capabilities", "unlocked_reads", "hub_lock"] { metrics.as_object_mut().unwrap().remove(k); }
        let audit: Vec<_> = rig.log.records().into_iter().map(|x| (x.event, x.app, x.detail, x.result)).collect();
        (replies, metrics, audit, unlocked)
    };
    let (locked, shared) = (run(false), run(true));
    assert_eq!(locked.0, shared.0, "the answers");
    assert_eq!(locked.1, shared.1, "the counters");
    assert_eq!(locked.2, shared.2, "the audit log");
    assert_eq!(locked.3, (0, 0), "nothing was made without the lock the old way");
    assert!(shared.3 .0 >= 5 && shared.3 .1 == 2, "the new kinds went the unlocked way: {:?}", shared.3);
    assert!(!format!("{:?}", shared.2).contains(VAULT_VALUE));
}

// ---------------------------------------------------------------- the person taking an app back while a call is in it

fn take_back(app: &str) -> Value { json!({"app": app, "ttl_ms": 60000}) }

#[test]
fn taking_an_app_back_waits_for_a_call_decided_under_the_old_lease_to_return() {
    let r = act_rig(true);
    let rig = &r.rig;
    let mut a = session(&rig.hub, "a");
    lease(rig, &mut a, "Hung");
    let hung = spawn_call(rig, a, "act", append("Hung"));
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok("act"), "the action decided under a's lease is in the platform");
    // the person takes the app back (a connection that never had a session): the answer waits for that call
    let back = spawn_call(rig, ConnState::default(), "lease.take_back", take_back("Hung"));
    assert!(back.recv_timeout(BLOCKED_FOR).is_err(), "the lease is not taken while the call decided under it is still in the app");
    // ... and everything else is served meanwhile: the wait holds no hub lock
    let mut b = session(&rig.hub, "b");
    assert_eq!(served(rig, &mut b, "tree", json!({"app": "Fine"}))["result"]["role"], "AXApplication");
    rig.gate.open();
    let (_, answer) = back.recv_timeout(WAIT).expect("the take-back is answered once the call has returned");
    assert_eq!(answer["result"]["dropped"][0]["scope"], "app", "{answer}");
    let (mut a, done) = hung.recv_timeout(WAIT).unwrap();
    assert!(done["result"].is_object(), "the call decided before the take-back finished as it was decided: {done}");
    let records = rig.log.records();
    let acted = records.iter().position(|x| x.event == "act" && x.app.as_deref() == Some("Hung")).expect("the action is audited");
    let took = records.iter().position(|x| x.event == "lease.take_back").expect("the take-back is audited");
    assert!(acted < took, "the action's result is written before the take-back's line");
    // and nothing lands after: the session that had the app is refused now
    let again = served(rig, &mut a, "act", append("Hung"));
    assert_eq!(again["error"]["data"]["code"], "no_lease", "{again}");
    assert_eq!(rig.log.records().iter().filter(|x| x.event == "lease.take_back.wait").count(), 0, "it did not have to give up waiting");
}

#[test]
fn taking_an_app_back_does_not_wait_for_a_hung_call_for_ever() {
    let r = act_rig(true);
    let rig = &r.rig;
    let mut a = session(&rig.hub, "a");
    lease(rig, &mut a, "Hung");
    let hung = spawn_call(rig, a, "act", append("Hung"));
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok("act"));
    let t0 = std::time::Instant::now();
    let back = spawn_call(rig, ConnState::default(), "lease.take_back", take_back("Hung"));
    let (_, answer) = back.recv_timeout(WAIT).expect("the person gets their app back though the call never returns");
    assert!(t0.elapsed() >= deskhand_rpc::TAKE_BACK_WAIT - Duration::from_millis(200), "it did wait for the bound first: {:?}", t0.elapsed());
    assert_eq!(answer["result"]["dropped"][0]["scope"], "app", "{answer}");
    let waits: Vec<_> = rig.log.records().into_iter().filter(|x| x.event == "lease.take_back.wait").collect();
    assert_eq!(waits.len(), 1, "the log says the call was still in the app: {waits:?}");
    // a session that never had a session, and takes back an app no call is in, does not wait at all
    let t1 = std::time::Instant::now();
    let idle = spawn_call(rig, ConnState::default(), "lease.take_back", take_back("Fine"));
    assert!(idle.recv_timeout(WAIT).is_ok());
    assert!(t1.elapsed() < Duration::from_secs(2), "an idle app is taken back at once");
    rig.gate.open();
    assert!(hung.recv_timeout(WAIT).is_ok());
}

// ---------------------------------------------------------------- the rest of F5: listings, watches, plans, pixels; the time under the lock

/// A pixel provider that tells the rig's hook (kind `pixels`) before it reads, so a read of pixels parks like any platform call.
struct HookedPixels(deskhand_core::CallHook);

impl deskhand_core::PixelProvider for HookedPixels {
    fn read(&self, app: &str) -> Result<Vec<Node>, ErrorCode> {
        (self.0)("pixels", app);
        Ok(vec![Node::new("", "AXPixelText").with_title("Archive")])
    }
}

/// Two apps on a desktop whose calls of the kinds in `parks` about `Hung` (or about no app: a listing, `*`) park on the gate, with a pixel
/// provider that parks the same way. `blank`: `Hung` has an empty tree (a read of it falls back to its pixels). `whole`: the daemon runs
/// with `DESKHAND_HUB_LOCK=whole`.
fn rest_rig(parks: &[&'static str], shape: impl FnOnce(&mut deskhand_core::LiveCaps), whole: bool, blank: bool) -> ActRig {
    rest_rig_with(parks, shape, whole, blank, Extra::default())
}

/// What a test of the rest can change in `rest_rig`'s world.
#[derive(Default)]
struct Extra {
    /// The pixel provider, in place of one that parks like a platform call.
    pixels: Option<Box<dyn deskhand_core::PixelProvider>>,
    /// When set, calls park only while it is true (so the test can set the world up first).
    armed: Option<Arc<AtomicBool>>,
    /// The apps, in place of the two plain text apps.
    fine: Option<FakePlatform>,
    hung: Option<FakePlatform>,
    /// Told of every platform call first, before any park.
    on_call: Option<deskhand_core::CallHook>,
}

fn rest_rig_with(parks: &[&'static str], shape: impl FnOnce(&mut deskhand_core::LiveCaps), whole: bool, blank: bool, extra: Extra) -> ActRig {
    let (tx, entered) = mpsc::channel();
    let gate = Arc::new(Gate { open: Mutex::new(false), cv: Condvar::new(), entered: Mutex::new(tx) });
    let (inside, max_inside) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let parks = parks.to_vec();
    let (armed, on_call) = (extra.armed.clone(), extra.on_call.clone());
    let hook: deskhand_core::CallHook = {
        let (gate, inside, max_inside) = (Arc::clone(&gate), Arc::clone(&inside), Arc::clone(&max_inside));
        Arc::new(move |kind, app| {
            if let Some(f) = &on_call { f(kind, app); }
            if (app == "Hung" || app == "*") && parks.contains(&kind) && armed.as_ref().is_none_or(|a| a.load(Ordering::SeqCst)) {
                max_inside.fetch_max(inside.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                gate.park(kind);
                inside.fetch_sub(1, Ordering::SeqCst);
            }
        })
    };
    let hung = extra.hung.unwrap_or_else(|| if blank { FakePlatform::with_tree("Hung", Node::new("", "AXApplication")) } else { text_app("Hung") });
    let desk = FakeDesktop::new().with("Fine", extra.fine.unwrap_or_else(|| text_app("Fine"))).with("Hung", hung);
    let shared = SharedDesktop::new(desk).with_hook(Arc::clone(&hook)).with_caps(shape);
    let stop = shared.stop_flag();
    let (log, clock) = (MemoryLog::new(), ManualClock::new(1_000));
    let pixels = extra.pixels.unwrap_or_else(|| Box::new(HookedPixels(hook)));
    let engine = Engine::new(shared, Policy::deny(vec![])).with_clock(Box::new(clock.clone())).with_pixels(pixels);
    let mut hub = Hub::new(engine, Box::new(clock.clone()), Box::new(log.clone()));
    if whole { hub = hub.with_whole_lock(); }
    ActRig { rig: Rig { hub: Arc::new(Mutex::new(hub)), gate, entered, stop, log }, clock, max_inside, boom: Arc::new(AtomicBool::new(false)) }
}

/// Session a makes `method`, whose platform call of `kind` parks. Meanwhile session b reads and acts in another app, lists its windows, runs
/// `doctor` and is stopped by the person's key: all served. Then the gate opens and a's answer comes back.
fn hung_rest(r: &ActRig, method: &'static str, params: Value, kind: &'static str) -> (ConnState, Value) {
    let rig = &r.rig;
    let (a, mut b) = (session(&rig.hub, "a"), session(&rig.hub, "b"));
    lease(rig, &mut b, "Fine");
    let hung = spawn_call(rig, a, method, params);
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok(kind), "{method}: the hung call is in the platform");
    others_are_served(r, &mut b);
    assert!(hung.try_recv().is_err(), "{method}: the hung call is still parked");
    rig.gate.open();
    hung.recv_timeout(WAIT).expect("the call finishes once the app answers")
}

fn hub_lock_paths(m: &Value) -> Vec<String> { m["hub_lock"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default() }

#[test]
fn a_hung_app_listing_does_not_block_other_sessions() {
    for method in ["apps", "app_infos"] {
        let r = rest_rig(&["apps"], |_| {}, false, false);
        let (mut a, answer) = hung_rest(&r, method, json!({}), "apps");
        let listed = answer["result"].to_string();
        assert!(listed.contains("Fine") && listed.contains("Hung"), "{method}: {answer}");
        assert_eq!(r.rig.log.records().iter().filter(|x| x.event == "apps").count(), 1, "{method}: one audit line, written when it came back");
        let m = call(&r.rig.hub, &mut a, "metrics", json!({}))["result"].clone();
        let paths = hub_lock_paths(&m);
        assert!(paths.contains(&"apps.decide".to_string()) && paths.contains(&"apps.record".to_string()) && !paths.contains(&"apps.whole".to_string()), "{method}: {paths:?}");
    }
}

#[test]
fn a_hung_watch_start_does_not_block_other_sessions() {
    let r = rest_rig(&["subscribe"], |_| {}, false, false);
    let (_, answer) = hung_rest(&r, "subscribe", json!({"app": "Hung"}), "subscribe");
    assert!(answer["result"]["subscription"].is_string(), "{answer}");
    let lines: Vec<_> = r.rig.log.records().into_iter().filter(|x| x.event == "subscribe").collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!((lines[0].app.as_deref(), lines[0].result.as_str()), (Some("Hung"), "ok"));
}

#[test]
fn a_hung_read_for_a_plan_does_not_block_other_sessions_and_the_plan_is_judged_after_it() {
    let r = rest_rig(&["read"], |_| {}, false, false);
    let (_, answer) = hung_rest(&r, "plan", json!({"app": "Hung", "action": {"type": "click", "id": "0.0"}}), "read");
    // the person stopped everything while the read was parked: the plan, judged under the lock after it, says so
    assert_eq!((answer["result"]["verdict"].as_str(), answer["result"]["code"].as_str()), (Some("refused"), Some("stopped")), "{answer}");
}

#[test]
fn a_hung_text_read_from_pixels_does_not_block_other_sessions() {
    let r = rest_rig(&["pixels"], |_| {}, false, false);
    let (mut a, answer) = hung_rest(&r, "capability", json!({"type": "ocr", "app": "Hung"}), "pixels");
    assert_eq!(answer["result"]["type"], "pixels", "{answer}");
    assert!(answer["result"].to_string().contains("Archive"), "{answer}");
    let m = call(&r.rig.hub, &mut a, "metrics", json!({}))["result"].clone();
    assert_eq!(m["pixel_reads"], 1, "{m}");
    assert!(m["unlocked_capabilities"].as_u64().unwrap() >= 2, "the ocr read and b's window listing: {m}");
    assert_eq!(r.rig.log.records().iter().filter(|x| x.event == "capability" && x.app.as_deref() == Some("Hung")).count(), 1);
}

#[test]
fn a_hung_empty_tree_fallback_to_pixels_does_not_block_other_sessions() {
    let r = rest_rig(&["pixels"], |_| {}, false, true);
    let (mut a, answer) = hung_rest(&r, "tree", json!({"app": "Hung"}), "pixels");
    assert!(answer["result"].to_string().contains("Archive"), "the empty tree was filled from the pixels: {answer}");
    let m = call(&r.rig.hub, &mut a, "metrics", json!({}))["result"].clone();
    assert_eq!((m["pixel_reads"].as_u64(), m["pixel_fallbacks"].as_u64()), (Some(1), Some(1)), "{m}");
}

#[test]
fn the_plugin_hosts_read_and_watch_wait_for_the_app_without_the_lock() {
    // the plugin host calls `read_shared` and `subscribe_shared` directly (crates/plugins/src/host.rs)
    for kind in ["read", "subscribe"] {
        let r = rest_rig(&[kind], |_| {}, false, false);
        let rig = &r.rig;
        let sid = rig.hub.lock().unwrap().open_session("plugin", Policy::deny(vec![])).unwrap();
        // the other session is opened first: from here on every call is made where a held lock fails the test instead of hanging it
        let mut b = session(&rig.hub, "b");
        lease(rig, &mut b, "Fine");
        let (hub, tx) = (Arc::clone(&rig.hub), mpsc::channel());
        let (done_tx, done) = tx;
        std::thread::spawn(move || {
            let ok = if kind == "read" {
                deskhand_core::read_shared(&hub, &sid, "Hung", true, deskhand_core::ReadMode::View, |_| {}, |_, r| r.is_ok())
            } else {
                deskhand_core::subscribe_shared(&hub, &sid, "Hung", Arc::new(|_| {}), |_| {}, |_, r| r.is_ok())
            };
            let _ = done_tx.send(ok);
        });
        assert_eq!(rig.entered.recv_timeout(WAIT), Ok(kind));
        others_are_served(&r, &mut b);
        assert!(done.try_recv().is_err(), "{kind}: still parked");
        rig.gate.open();
        assert_eq!(done.recv_timeout(WAIT), Ok(true), "{kind}");
    }
}

#[test]
fn controls_the_rest_still_blocks_where_the_backend_says_no_or_the_lock_is_whole() {
    type Shape = fn(&mut deskhand_core::LiveCaps);
    let none: Shape = |_| {};
    let cases: [(&'static str, Value, &'static str, Shape, bool, bool); 6] = [
        ("apps", json!({}), "apps", |c| c.apps = false, false, false),
        ("subscribe", json!({"app": "Hung"}), "subscribe", |c| c.subscribe = false, false, false),
        ("plan", json!({"app": "Hung", "action": {"type": "click", "id": "0.0"}}), "read", none, true, false),
        ("capability", json!({"type": "ocr", "app": "Hung"}), "pixels", none, true, false),
        ("tree", json!({"app": "Hung"}), "pixels", none, true, true),
        ("apps", json!({}), "apps", none, true, false),
    ];
    for (method, params, kind, shape, whole, blank) in cases {
        let r = rest_rig(&[kind], shape, whole, blank);
        let (a, b) = (session(&r.rig.hub, "a"), session(&r.rig.hub, "b"));
        let hung = spawn_call(&r.rig, a, method, params);
        assert_eq!(r.rig.entered.recv_timeout(WAIT), Ok(kind), "{method}");
        let blocked = spawn_call(&r.rig, b, "tree", json!({"app": "Fine"}));
        assert!(blocked.recv_timeout(BLOCKED_FOR).is_err(), "{method} (whole: {whole}): made under the lock, so the others wait");
        r.rig.gate.open();
        assert!(hung.recv_timeout(WAIT).is_ok());
        assert!(blocked.recv_timeout(WAIT).is_ok(), "{method}: served once the lock is free");
    }
}

#[test]
fn a_plan_reads_nothing_before_the_lock_when_it_is_going_to_be_refused() {
    // every read of `Hung` parks: a plan that read anything here would never answer (`served` fails the test after `WAIT`)
    let r = rest_rig(&["read"], |_| {}, false, false);
    let rig = &r.rig;
    let (mut a, mut b) = (session(&rig.hub, "a"), session(&rig.hub, "b"));
    let click = json!({"app": "Hung", "action": {"type": "click", "id": "0.0"}});
    // another session holds the app
    lease(rig, &mut b, "Hung");
    let p = served(rig, &mut a, "plan", click.clone());
    assert_eq!(p["result"]["code"], "locked", "{p}");
    assert!(served(rig, &mut b, "lease.release", json!({"app": "Hung"}))["result"].is_object());
    // this session's own policy does not allow the app
    let mut denied = ConnState::default();
    assert!(served(rig, &mut denied, "session.open", json!({"name": "denied", "deny": ["Hung"]}))["result"]["session"].is_string());
    let p = served(rig, &mut denied, "plan", click.clone());
    assert_eq!(p["result"]["code"], "policy_blocked", "{p}");
    // the person stopped everything
    rig.stop.store(true, Ordering::SeqCst);
    let p = served(rig, &mut a, "plan", click);
    assert_eq!(p["result"]["code"], "stopped", "{p}");
    assert!(rig.entered.try_recv().is_err(), "nothing was read of the app for a plan that was refused");
}

#[test]
fn the_rest_answers_exactly_as_the_whole_lock_does() {
    let run = |whole: bool| {
        let r = rest_rig(&[], |_| {}, whole, true);
        let rig = &r.rig;
        let mut c = session(&rig.hub, "same");
        lease(rig, &mut c, "Fine");
        let requests = [
            ("apps", json!({})),
            ("app_infos", json!({})),
            ("plan", json!({"app": "Fine", "action": {"type": "click", "id": "0.0"}})),
            ("plan", json!({"app": "Fine", "action": {"type": "click", "id": "9.9"}})),
            ("plan", json!({"app": "Fine", "action": {"type": "undo"}})),
            ("plan", json!({"app": "Nope", "action": {"type": "click", "id": "0.0"}})),
            ("act", append("Fine")),
            ("plan", json!({"app": "Fine", "action": {"type": "undo"}})),
            ("capability", json!({"type": "ocr", "app": "Fine"})),
            ("capability", json!({"type": "ocr", "app": "Nope"})),
            ("tree", json!({"app": "Hung"})),
            ("subscribe", json!({"app": "Fine"})),
            ("subscribe", json!({"app": "Nope"})),
        ];
        let mut replies = vec![];
        for (m, p) in requests {
            let mut v: Value = serde_json::from_str(&handle_line_shared(&rig.hub, &mut c, &req(7, m, p)).unwrap()).unwrap();
            if let Some(o) = v["result"].as_object_mut() { o.remove("elapsed_ms"); }
            replies.push(v);
        }
        let mut metrics = call(&rig.hub, &mut c, "metrics", json!({}))["result"].clone();
        let unlocked = (metrics["unlocked_capabilities"].as_u64().unwrap(), metrics["unlocked_decide_reads"].as_u64().unwrap());
        for k in ["unlocked_actions", "action_ms", "read_ms", "lane_waits", "front_lane_waits", "unlocked_decide_reads", "unlocked_capabilities", "unlocked_reads", "hub_lock"] { metrics.as_object_mut().unwrap().remove(k); }
        let audit: Vec<_> = rig.log.records().into_iter().map(|x| (x.event, x.app, x.detail, x.result)).collect();
        (replies, metrics, audit, unlocked)
    };
    let (whole, split) = (run(true), run(false));
    assert_eq!(whole.0, split.0, "the answers");
    assert_eq!(whole.1, split.1, "the counters");
    assert_eq!(whole.2, split.2, "the audit log");
    assert_eq!(whole.3, (0, 0), "nothing was made without the lock the whole way");
    assert!(split.3 .0 >= 2 && split.3 .1 >= 3, "the ocr reads went the unlocked way, and the plans took their reads from before the lock: {:?}", split.3);
}

/// How long a hung call is held in the platform before it answers, for the hold-time test: far longer than any hold of the hub lock.
const HANG: Duration = Duration::from_millis(300);

#[test]
fn no_path_holds_the_hub_lock_while_an_app_hangs_and_the_metrics_show_it() {
    // (method, params, the call that parks, whether the caller needs the lease, whether Hung's tree is empty, a path the call must hold under)
    let cases: [(&'static str, Value, &'static str, bool, bool, &'static str); 9] = [
        ("act", append("Hung"), "act", true, false, "act.record"),
        ("act", json!({"app": "Hung", "action": {"type": "quit"}}), "quit", true, false, "act.record"),
        ("tree", json!({"app": "Hung"}), "read", false, false, "tree.record"),
        ("tree", json!({"app": "Hung"}), "pixels", false, true, "tree.record"),
        ("capability", json!({"type": "windows", "app": "Hung"}), "capability", false, false, "capability.record"),
        ("capability", json!({"type": "ocr", "app": "Hung"}), "pixels", false, false, "capability.record"),
        ("apps", json!({}), "apps", false, false, "apps.record"),
        ("subscribe", json!({"app": "Hung"}), "subscribe", false, false, "subscribe.record"),
        ("plan", json!({"app": "Hung", "action": {"type": "click", "id": "0.0"}}), "read", false, false, "plan.decide"),
    ];
    let limit = (HANG / 2).as_micros() as u64;
    for (method, params, kind, leased, blank, held) in cases {
        let r = rest_rig(&[kind], |_| {}, false, blank);
        let mut a = session(&r.rig.hub, "a");
        if leased { lease(&r.rig, &mut a, "Hung"); }
        let hung = spawn_call(&r.rig, a, method, params);
        assert_eq!(r.rig.entered.recv_timeout(WAIT), Ok(kind), "{method}");
        std::thread::sleep(HANG);
        r.rig.gate.open();
        let (mut a, _) = hung.recv_timeout(WAIT).unwrap();
        let m = call(&r.rig.hub, &mut a, "metrics", json!({}))["result"].clone();
        let holds = m["hub_lock"].as_object().unwrap_or_else(|| panic!("{method}: no hub_lock in {m}"));
        for (path, h) in holds {
            let max = h["max_us"].as_u64().unwrap();
            assert!(max < limit, "{method}/{kind}: {path} held the hub lock for {max} us while the app hung for {} ms", HANG.as_millis());
            assert_eq!(h["buckets"].as_array().unwrap().iter().map(|b| b.as_u64().unwrap()).sum::<u64>(), h["holds"].as_u64().unwrap());
        }
        assert!(holds.contains_key(held), "{method}/{kind}: no {held} hold in {holds:?}");
    }
    // the control: with the whole lock the same hung action is one hold of the hub lock as long as the hang, and the metrics say so
    let r = rest_rig(&["act"], |_| {}, true, false);
    let mut a = session(&r.rig.hub, "a");
    lease(&r.rig, &mut a, "Hung");
    let hung = spawn_call(&r.rig, a, "act", append("Hung"));
    assert_eq!(r.rig.entered.recv_timeout(WAIT), Ok("act"));
    std::thread::sleep(HANG);
    r.rig.gate.open();
    let (mut a, _) = hung.recv_timeout(WAIT).unwrap();
    let m = call(&r.rig.hub, &mut a, "metrics", json!({}))["result"].clone();
    let whole = m["hub_lock"]["act.whole"]["max_us"].as_u64().unwrap_or(0);
    assert!(whole >= HANG.as_micros() as u64, "the whole-lock action held the lock through the hang: {}", m["hub_lock"]);
}

/// A recogniser slower than a decision may take a read made before the lock (150 ms), that counts its runs.
struct SlowOcr {
    runs: Arc<AtomicUsize>,
    delay: Duration,
}

impl deskhand_core::PixelProvider for SlowOcr {
    fn read(&self, _app: &str) -> Result<Vec<Node>, ErrorCode> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(self.delay);
        let mut n = Node::new("", "AXPixelText").with_title("Archive");
        n.bounds = Some(deskhand_core::Bounds { x: 20, y: 40, w: 60, h: 20 });
        Ok(vec![n])
    }
}

fn max_hold(m: &Value, path: &str) -> u64 { m["hub_lock"][path]["max_us"].as_u64().unwrap_or_else(|| panic!("no {path} hold in {}", m["hub_lock"])) }

#[test]
fn a_slow_text_read_for_a_click_or_a_plan_on_it_is_made_once_and_before_the_lock() {
    let runs = Arc::new(AtomicUsize::new(0));
    let fine = text_app("Fine");
    fine.set_frontmost("Fine"); // a pointer action needs the app in front: it is, so nothing is brought forward
    let extra = Extra { pixels: Some(Box::new(SlowOcr { runs: Arc::clone(&runs), delay: Duration::from_millis(250) })), fine: Some(fine), ..Extra::default() };
    // pointer input goes to whatever is in front (as on Windows and Linux), so the daemon takes the front's turn for the click
    let r = rest_rig_with(&[], |c| c.input_is_global = true, false, false, extra);
    let rig = &r.rig;
    let mut a = session(&rig.hub, "a");
    lease(rig, &mut a, "Fine");
    let read = served(rig, &mut a, "capability", json!({"type": "ocr", "app": "Fine"}));
    assert!(read.to_string().contains("o0"), "{read}");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    let click = json!({"type": "pointer", "kind": "click", "id": "o0"});
    let done = served(rig, &mut a, "act", json!({"app": "Fine", "action": click}));
    assert!(done["result"].is_object(), "the click on the text read from pixels was made: {done}");
    assert_eq!(runs.load(Ordering::SeqCst), 2, "the click's read of the pixels was made once, before the lock, and used though it took 250 ms");
    let m = call(&rig.hub, &mut a, "metrics", json!({}))["result"].clone();
    assert!(max_hold(&m, "act.decide") < 100_000, "the decision did not read the pixels under the lock: {}", m["hub_lock"]);
    let plan = served(rig, &mut a, "plan", json!({"app": "Fine", "action": click}));
    assert_ne!(plan["result"]["verdict"], "refused", "{plan}");
    assert_eq!(runs.load(Ordering::SeqCst), 3, "the plan's read too: {plan}");
    let m = call(&rig.hub, &mut a, "metrics", json!({}))["result"].clone();
    assert!(max_hold(&m, "plan.decide") < 100_000, "the plan did not read the pixels under the lock: {}", m["hub_lock"]);
    assert!(m["unlocked_decide_reads"].as_u64().unwrap() >= 2, "{m}");
}

#[test]
fn a_plan_or_an_action_on_an_app_with_a_leased_window_lists_the_windows_once_and_without_the_lock() {
    // (who calls: the session holding the window, or another; method; params; what the answer must say)
    for holder_calls in [false, true] {
        let armed = Arc::new(AtomicBool::new(false));
        let hung = text_app("Hung").with_windows(vec![deskhand_core::FakeWindow::new("Hung").at(0, 25, 500, 400)]);
        let extra = Extra { armed: Some(Arc::clone(&armed)), hung: Some(hung), ..Extra::default() };
        let r = rest_rig_with(&["capability"], |_| {}, false, false, extra);
        let rig = &r.rig;
        let (a, mut b, mut c) = (session(&rig.hub, "a"), session(&rig.hub, "b"), session(&rig.hub, "c"));
        lease(rig, &mut b, "Fine");
        // session c holds the app's one window
        let ws = served(rig, &mut c, "capability", json!({"type": "windows", "app": "Hung"}));
        let wid = ws["result"]["windows"][0]["id"].as_str().unwrap_or_else(|| panic!("{ws}")).to_string();
        assert_eq!(served(rig, &mut c, "lease.acquire", json!({"app": "Hung", "window": wid}))["result"]["scope"], "window");
        armed.store(true, Ordering::SeqCst);
        let click = json!({"type": "click", "id": "0.0"});
        let hung = if holder_calls {
            spawn_call(rig, c, "act", json!({"app": "Hung", "action": click}))
        } else {
            spawn_call(rig, a, "plan", json!({"app": "Hung", "action": click}))
        };
        assert_eq!(rig.entered.recv_timeout(WAIT), Ok("capability"), "the window list is made, and parks");
        others_are_served_with(&r, &mut b, false);
        std::thread::sleep(HANG);
        rig.gate.open();
        let (mut x, answer) = hung.recv_timeout(WAIT).expect("judged once the window list comes back");
        if holder_calls {
            assert!(answer["result"].is_object(), "the holder's click lands in its window: {answer}");
        } else {
            assert_eq!((answer["result"]["verdict"].as_str(), answer["result"]["code"].as_str()), (Some("refused"), Some("locked")), "{answer}");
        }
        let more: Vec<_> = rig.entered.try_iter().filter(|k| *k == "capability").collect();
        assert!(more.is_empty(), "holder {holder_calls}: the window list was made once, for the lease check and the reads: {more:?}");
        let m = call(&rig.hub, &mut x, "metrics", json!({}))["result"].clone();
        for (path, h) in m["hub_lock"].as_object().unwrap() {
            assert!(h["max_us"].as_u64().unwrap() < (HANG / 2).as_micros() as u64, "holder {holder_calls}: {path} held the hub lock through the window list: {}", m["hub_lock"]);
        }
    }
}

#[test]
fn a_hung_watch_stop_does_not_block_other_sessions() {
    let r = rest_rig(&["unsubscribe"], |_| {}, false, false);
    let rig = &r.rig;
    let (mut a, mut b) = (session(&rig.hub, "a"), session(&rig.hub, "b"));
    lease(rig, &mut b, "Fine");
    let sub = call(&rig.hub, &mut a, "subscribe", json!({"app": "Hung"}));
    let id = sub["result"]["subscription"].as_str().unwrap_or_else(|| panic!("{sub}")).to_string();
    let hung = spawn_call(rig, a, "unsubscribe", json!({"subscription": id}));
    let parked = rig.entered.recv_timeout(WAIT);
    if parked != Ok("unsubscribe") { rig.gate.open(); panic!("the watch's stop is in the platform: {parked:?}"); }
    let served_ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| others_are_served(&r, &mut b)));
    let still = hung.try_recv().is_err();
    rig.gate.open();
    served_ok.unwrap();
    assert!(still, "the stop was still parked while the others were served");
    let (_, answer) = hung.recv_timeout(WAIT).expect("the stop finishes once the app answers");
    assert!(answer["result"].is_object(), "{answer}");
    assert_eq!(rig.log.records().iter().filter(|x| x.event == "unsubscribe").count(), 1);
}

#[test]
fn a_watch_started_for_a_session_closed_meanwhile_is_stopped_without_the_lock() {
    type Shared = Arc<Mutex<Hub<SharedDesktop>>>;
    let hub_cell: Arc<std::sync::OnceLock<Shared>> = Arc::default();
    let stopped_free: Arc<Mutex<Option<bool>>> = Arc::default();
    let on_call: deskhand_core::CallHook = {
        let (cell, seen) = (Arc::clone(&hub_cell), Arc::clone(&stopped_free));
        Arc::new(move |kind, _| {
            if kind == "unsubscribe" { *seen.lock().unwrap() = Some(cell.get().is_some_and(|h| h.try_lock().is_ok())); }
        })
    };
    let r = rest_rig_with(&["subscribe"], |_| {}, false, false, Extra { on_call: Some(on_call), ..Extra::default() });
    let rig = &r.rig;
    let _ = hub_cell.set(Arc::clone(&rig.hub));
    let a = session(&rig.hub, "a");
    let sid = a.session.clone().unwrap();
    let hung = spawn_call(rig, a, "subscribe", json!({"app": "Hung"}));
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok("subscribe"));
    rig.hub.lock().unwrap().close_session(&sid);
    rig.gate.open();
    let (_, answer) = hung.recv_timeout(WAIT).unwrap();
    assert_eq!(answer["error"]["data"]["code"], "no_session", "{answer}");
    assert_eq!(*stopped_free.lock().unwrap(), Some(true), "the watch was stopped, and after the hub lock was let go");
}

#[test]
fn a_window_list_made_before_the_lock_is_not_used_once_a_window_lease_changed() {
    let armed = Arc::new(AtomicBool::new(false));
    let hung = text_app("Hung").with_windows(vec![deskhand_core::FakeWindow::new("Hung").at(0, 25, 500, 400)]);
    let extra = Extra { armed: Some(Arc::clone(&armed)), hung: Some(hung), ..Extra::default() };
    let r = rest_rig_with(&["capability.done"], |_| {}, false, false, extra);
    let rig = &r.rig;
    let (a, mut c) = (session(&rig.hub, "a"), session(&rig.hub, "c"));
    let list = |c: &mut ConnState| served(rig, c, "capability", json!({"type": "windows", "app": "Hung"}))["result"]["windows"].clone();
    let first = list(&mut c)[0]["id"].as_str().unwrap().to_string();
    assert_eq!(served(rig, &mut c, "lease.acquire", json!({"app": "Hung", "window": first}))["result"]["scope"], "window");
    armed.store(true, Ordering::SeqCst);
    let plan = spawn_call(rig, a, "plan", json!({"app": "Hung", "action": {"type": "click", "id": "0.0"}}));
    assert_eq!(rig.entered.recv_timeout(WAIT), Ok("capability.done"), "the plan's window list is made before the lock (and parks once it has its answer)");
    armed.store(false, Ordering::SeqCst);
    // meanwhile a second window opens and c leases it: the list the plan made does not show it
    rig.hub.lock().unwrap().platform().with_desk(|d| {
        let app = d.app("Hung").unwrap();
        app.edit_tree(|t| { t.children.push(Node::new("", "AXWindow").with_title("Second")); t.assign_ids(); });
        app.edit_windows(|w| w.push(deskhand_core::FakeWindow::new("Second").at(600, 25, 500, 400)));
    });
    let second = list(&mut c).as_array().unwrap().iter().find(|w| w["title"] == "Second").expect("listed")["id"].as_str().unwrap().to_string();
    let got = served(rig, &mut c, "lease.acquire", json!({"app": "Hung", "window": second}));
    assert_eq!(got["result"]["scope"], "window", "{got} {second}");
    rig.gate.open();
    let (_, answer) = plan.recv_timeout(WAIT).unwrap();
    assert_eq!(answer["result"]["code"], "locked", "{answer}");
    let held = served(rig, &mut c, "lease.list", json!({"app": "Hung"}));
    let windows: Vec<_> = held["result"]["leases"].as_array().unwrap_or_else(|| panic!("{held}")).iter().filter_map(|l| l["window"]["title"].as_str()).collect();
    assert!(windows.contains(&"Second"), "the lease taken after the list was made is not dropped as gone by it: {held}");
}

// ---------------------------------------------------------------- R4.1 capabilities on the paths cut out of the lock

/// The daemon's policy as a capability file says it (what a reload swaps in).
fn caps_policy(file: &str) -> deskhand_core::Effective {
    deskhand_core::PolicyFlags::default().with_file(Some(deskhand_core::PolicyFile::parse(file).unwrap())).unwrap()
}

#[test]
fn read_deny_refuses_a_watch_through_the_shared_path_and_a_reload_stops_one_already_running() {
    let hung = text_app("Hung");
    let bus = hung.bus();
    let r = rest_rig_with(&[], |_| {}, false, false, Extra { hung: Some(hung), ..Extra::default() });
    let rig = &r.rig;
    let sid = rig.hub.lock().unwrap().open_session("watcher", Policy::deny(vec![])).unwrap();
    let got = Arc::new(AtomicUsize::new(0));
    let sink: deskhand_core::EventSink = { let got = Arc::clone(&got); Arc::new(move |_| { got.fetch_add(1, Ordering::SeqCst); }) };
    // a watch started while the app may be read gets its events
    let sub = deskhand_core::subscribe_shared(&rig.hub, &sid, "Hung", Arc::clone(&sink), |_| {}, |_, r| r).expect("allowed");
    bus.emit(deskhand_core::Event::new("Hung", deskhand_core::EventKind::ValueChanged));
    assert_eq!(got.load(Ordering::SeqCst), 1);
    // a reload denies `read` for the app: the running watch stops, and that is written down
    let deny = r#"{"version":2,"capabilities":{"apps":{"Hung":{"read":"deny"}}}}"#;
    let reload = deskhand_core::Reload { path: "/p.json".into(), old_hash: "sha256:aa".into(), new_hash: "sha256:bb".into(), outcome: deskhand_core::ReloadOutcome::Applied(caps_policy(deny)) };
    rig.hub.lock().unwrap().apply_policy_reload(&reload);
    bus.emit(deskhand_core::Event::new("Hung", deskhand_core::EventKind::ValueChanged));
    assert_eq!(got.load(Ordering::SeqCst), 1, "no event reaches a watch the new policy may not read");
    let revoked: Vec<_> = rig.log.records().into_iter().filter(|x| x.event == "watch.revoked").collect();
    assert_eq!(revoked.len(), 1, "{revoked:?}");
    assert_eq!((revoked[0].session.as_str(), revoked[0].app.as_deref(), revoked[0].result.as_str()), (sid.as_str(), Some("Hung"), "policy_blocked"));
    assert!(revoked[0].detail.as_deref().unwrap_or("").contains("read"), "{revoked:?}");
    drop(sub);
    // and a new watch is refused before the platform is asked
    let before = bus.subscriber_count();
    let refused = deskhand_core::subscribe_shared(&rig.hub, &sid, "Hung", sink, |_| {}, |h, r| (r.err(), h.take_detail()));
    assert_eq!(refused.0, Some(ErrorCode::PolicyBlocked), "{refused:?}");
    assert!(refused.1.unwrap_or_default().contains("capabilities"), "the refusal names the rule");
    assert_eq!(bus.subscriber_count(), before, "the app was never asked to start the watch");
    // the same through the daemon's connection path
    let mut c = session(&rig.hub, "c");
    let answer = served(rig, &mut c, "subscribe", json!({"app": "Hung"}));
    assert_eq!(answer["error"]["data"]["code"], "policy_blocked", "{answer}");
    // `Fine` is untouched by the rule
    assert!(deskhand_core::subscribe_shared(&rig.hub, &sid, "Fine", Arc::new(|_| {}), |_| {}, |_, r| r.is_ok()));
}

#[test]
fn a_plan_is_refused_when_read_is_denied_and_reads_nothing_first() {
    // every read of `Hung` parks: a plan that read anything here would never answer (`served` fails the test after `WAIT`)
    let r = rest_rig(&["read", "pixels"], |_| {}, false, false);
    let rig = &r.rig;
    let deny = r#"{"version":2,"capabilities":{"apps":{"Hung":{"read":"deny"}}}}"#;
    rig.hub.lock().unwrap().apply_policy_reload(&deskhand_core::Reload { path: "/p.json".into(), old_hash: "sha256:aa".into(), new_hash: "sha256:bb".into(), outcome: deskhand_core::ReloadOutcome::Applied(caps_policy(deny)) });
    let mut a = session(&rig.hub, "a");
    let p = served(rig, &mut a, "plan", json!({"app": "Hung", "action": {"type": "click", "id": "0.0"}}));
    assert_eq!(p["result"]["code"], "policy_blocked", "{p}");
    assert!(rig.entered.try_recv().is_err(), "nothing was read of the app");
}
