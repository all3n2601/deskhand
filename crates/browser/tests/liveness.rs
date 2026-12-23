//! R6.6: the daemon pings an extension that says it answers pings, fails calls at once when it stops answering,
//! and says so in `doctor`. Over a real bridge socket, against a scripted stand-in for the extension.
use deskhand_browser::{bridge::{RECONNECT_GRACE_MS, STALE_DETACHED_MS}, BrowserBridge, BrowserPlatform, Composite, Health, SitePolicy, Timing};
use deskhand_core::{Action, BrowserOp, CapResult, Capability, Engine, ErrorCode, ManualClock, Node, Platform, Policy, TabOwner};
use deskhand_rpc::Stream;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The secret these test rigs' bridges are set up with; a "host" that knows it, and runs as the test program (the one
/// host these bridges allow), is let in.
const SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn auth() -> deskhand_browser::BridgeAuth { deskhand_browser::BridgeAuth::for_tests(SECRET) }

/// Connect the way the real host does: the session secret is the first line.
fn connect_host(path: &std::path::Path) -> Stream {
    let s = Stream::connect(path).unwrap();
    writeln!(&s, "{}", deskhand_browser::peer::auth_line(SECRET).trim_end()).unwrap();
    s
}


/// A ping every 25 ms, silent after 800 ms without an answer: the same logic as the 2 s / 6 s default, quicker, with
/// room for a loaded test machine.
const FAST: Timing = Timing { ping_every_ms: 25, stale_after_ms: 800 };

struct Rig {
    bridge: BrowserBridge,
    path: PathBuf,
    stop: Arc<AtomicBool>,
}

impl Rig {
    fn new(name: &str) -> Self { Self::with(name, BrowserBridge::new(SitePolicy::allow_all()).with_timing(FAST)) }

    fn with(name: &str, bridge: BrowserBridge) -> Self {
        let bridge = bridge.with_auth(auth());
        let path = std::env::temp_dir().join(format!("dh-live-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = deskhand_rpc::bind(&path).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (b, s) = (bridge.clone(), Arc::clone(&stop));
        std::thread::spawn(move || { let _ = b.serve(listener, s); });
        Rig { bridge, path, stop }
    }
    fn platform(&self) -> BrowserPlatform { BrowserPlatform::new(self.bridge.clone()) }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The stand-in's controls: `frozen` stops it answering anything (a worker that went quiet with its port open).
#[derive(Default)]
struct Ext {
    frozen: AtomicBool,
    pings: AtomicUsize,
    /// Commands (not pings) it was sent while frozen.
    sent_while_frozen: AtomicUsize,
    /// Pings it was sent while frozen (it did not answer them).
    pings_while_frozen: AtomicUsize,
    ready_ping: AtomicBool,
}

/// Connect as a host. `pings`: the hello says it answers pings (a current extension); false is one that predates them.
fn extension(rig: &Rig, pings: bool) -> (Stream, Arc<Ext>) {
    let s = connect_host(&rig.path);
    let mut w = s.try_clone().unwrap();
    let mut hello = json!({"type": "hello", "browser": "chrome"});
    if pings { hello["ping"] = json!(1); }
    writeln!(w, "{hello}").unwrap();
    let ext = Arc::new(Ext::default());
    let e = Arc::clone(&ext);
    let mut reply = s.try_clone().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(s).lines() {
            let Ok(line) = line else { break };
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["type"] == "ready" { e.ready_ping.store(v["ping"] == 1, Ordering::SeqCst); continue; }
            if e.frozen.load(Ordering::SeqCst) {
                if v["type"] != "ping" { e.sent_while_frozen.fetch_add(1, Ordering::SeqCst); } else { e.pings_while_frozen.fetch_add(1, Ordering::SeqCst); }
                continue;
            }
            let out = if v["type"] == "ping" {
                if !pings { continue; } // an old extension ignores what it does not know
                e.pings.fetch_add(1, Ordering::SeqCst);
                json!({"type": "pong"})
            } else {
                match v["cmd"].as_str().unwrap_or("") {
                    "tabs" => json!({"id": v["id"], "ok": [{"tab": 9, "title": "Home", "url": "https://a.test/home", "active": true}]}),
                    "snapshot" => json!({"id": v["id"], "ok": {"id": "", "role": "AXWebArea", "title": "Home", "value": "https://a.test/home", "children": []}}),
                    "open_tab" => json!({"id": v["id"], "ok": {"tab": 40, "url": v["url"], "title": "made", "loading": false}}),
                    _ => json!({"id": v["id"], "err": "not_found"}),
                }
            };
            let _ = writeln!(reply, "{out}");
        }
    });
    (w, ext)
}

fn wait_for(what: &str, limit: Duration, mut ok: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !ok() {
        assert!(t0.elapsed() < limit, "{what}: not within {limit:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn health(rig: &Rig) -> Health { rig.bridge.get("Chrome").unwrap().health() }

fn doctor(p: &BrowserPlatform) -> deskhand_core::Check { p.diagnostics().into_iter().find(|c| c.name == "browser bridge").unwrap() }

#[test]
fn an_extension_that_answers_pings_is_pinged_and_doctor_says_it_answers() {
    let rig = Rig::new("answers");
    let (_w, ext) = extension(&rig, true);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    wait_for("a few pings answered", Duration::from_secs(3), || ext.pings.load(Ordering::SeqCst) >= 3);
    // the stand-in counts a ping when it gets it; the daemon counts the pong when the answer arrives: wait for the daemon's count
    wait_for("the pongs to reach the daemon", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some_and(|c| c.pongs() >= 3 && c.health() == Health::Answering));
    assert!(ext.ready_ping.load(Ordering::SeqCst), "the daemon tells the extension it answers pings too");
    assert_eq!(health(&rig), Health::Answering);
    assert!(rig.bridge.get("Chrome").unwrap().pongs() >= 3);
    let d = doctor(&rig.platform());
    assert!(d.ok && d.detail.contains("attached: Chrome") && d.detail.contains("answers pings") && d.detail.contains("last heard from"), "{}", d.detail);
    assert!(rig.platform().tree("Chrome").is_ok());
}

#[test]
fn an_extension_that_predates_pings_is_never_pinged_or_judged_silent() {
    let rig = Rig::new("old");
    let (_w, ext) = extension(&rig, false);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    std::thread::sleep(Duration::from_millis(1_600)); // twice the silence limit
    assert_eq!(ext.pings.load(Ordering::SeqCst), 0);
    assert_eq!(health(&rig), Health::Unprobed);
    assert!(rig.platform().tree("Chrome").is_ok(), "it is waited for as it always was");
    let d = doctor(&rig.platform());
    assert!(d.ok && d.detail.contains("predates pings"), "{}", d.detail);
}

#[test]
fn a_silent_extension_wakes_waiting_calls_and_fails_the_next_at_once_saying_it_is_reconnecting() {
    let rig = Rig::new("silent");
    let (_w, ext) = extension(&rig, true);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    wait_for("answering", Duration::from_secs(3), || ext.pings.load(Ordering::SeqCst) >= 1);
    let conn = rig.bridge.get("Chrome").unwrap();

    ext.frozen.store(true, Ordering::SeqCst);
    // a call already waiting when the extension goes quiet is woken once silence is established, not at the 10 s timeout
    let t0 = Instant::now();
    assert_eq!(conn.call(json!({"cmd": "tabs"})).unwrap_err(), ErrorCode::Unavailable);
    let waited = t0.elapsed();
    assert!(waited < Duration::from_secs(2), "waited {waited:?}");
    assert!(matches!(conn.health(), Health::Silent { .. }));

    // the next call is refused without being sent
    let sent = ext.sent_while_frozen.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let p = rig.platform();
    assert_eq!(p.tree("Chrome").unwrap_err(), ErrorCode::Unavailable);
    assert!(t0.elapsed() < Duration::from_millis(100), "took {:?}", t0.elapsed());
    assert_eq!(ext.sent_while_frozen.load(Ordering::SeqCst), sent, "nothing was sent to a silent extension");

    // the agent is told why, through the engine's detail
    let mut e = Engine::new(rig.platform(), Policy::deny(vec![]));
    assert_eq!(e.tree("Chrome").unwrap_err(), ErrorCode::Unavailable);
    let why = e.take_detail().unwrap();
    assert!(why.contains("has not answered") && why.contains("reconnects by itself"), "{why}");
    let r = e.capability(&Capability::Browser { app: "Chrome".into(), op: BrowserOp::Tabs });
    assert_eq!(r.unwrap_err(), ErrorCode::Unavailable);
    assert!(e.take_detail().unwrap().contains("reconnects by itself"));

    // doctor says so, and it is a failing check with something to do about it
    let d = doctor(&rig.platform());
    assert!(!d.ok && d.detail.contains("not answering pings") && d.detail.contains("reconnecting"), "{}", d.detail);
    assert!(d.fix.is_some());
    // the browser is still routed to the bridge: an `unavailable`, never the desktop backend's view of the window
    assert!(rig.platform().handles("Chrome"));

    // a worker that was only slow answers again: the connection heals without a reconnect
    ext.frozen.store(false, Ordering::SeqCst);
    wait_for("answering again", Duration::from_secs(3), || conn.health() == Health::Answering);
    assert!(rig.platform().tree("Chrome").is_ok());
    assert!(doctor(&rig.platform()).ok);
}

#[test]
fn a_reconnect_after_silence_works_at_once_and_starts_the_session_afresh() {
    let rig = Rig::new("reconnect");
    let (old_w, ext) = extension(&rig, true);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    let p = rig.platform();
    // the session opens a tab: it is the session's own and its current one
    match p.capability(&Capability::Browser { app: "Chrome".into(), op: BrowserOp::OpenTab { url: "https://a.test/made".into() } }).unwrap() {
        CapResult::Tab(t) => assert_eq!(t.id, 40),
        o => panic!("{o:?}"),
    }
    let old = rig.bridge.get("Chrome").unwrap();
    assert_eq!((old.current_tab(""), old.owner_of("", 40)), (Some(40), Some(TabOwner::Created)));

    ext.frozen.store(true, Ordering::SeqCst);
    wait_for("silent", Duration::from_secs(3), || matches!(old.health(), Health::Silent { .. }));

    // the extension's watchdog tears its port down and connects again: a new connection replaces the silent one
    let t0 = Instant::now();
    let (_new_w, _new_ext) = extension(&rig, true);
    wait_for("replaced", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some_and(|c| !Arc::ptr_eq(&c, &old)));
    assert!(p.tree("Chrome").is_ok(), "the next call succeeds on the new connection");
    eprintln!("reconnect to first good call: {:?}", t0.elapsed());
    assert!(!old.alive(), "the silent connection is closed");
    drop(old_w);

    // as with any reconnect, the session starts afresh: the extension closed the tabs it opened when its port went down,
    // so the daemon keeps no current tab for it, and the tools refuse the old tab rather than act on the person's
    let new = rig.bridge.get("Chrome").unwrap();
    assert_eq!((new.current_tab(""), new.owner_of("", 40)), (None, None));
    assert_eq!(health(&rig), Health::Answering);
}

#[test]
fn doctor_remembers_when_a_browser_that_went_away_was_last_heard_from() {
    let rig = Rig::new("gone");
    let (w, _ext) = extension(&rig, true);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    w.shutdown(std::net::Shutdown::Both).unwrap();
    wait_for("detached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_none());
    let d = doctor(&rig.platform());
    assert!(d.ok, "a browser that is not attached is not a failure");
    assert!(d.detail.contains("no browser attached") && d.detail.contains("Chrome detached, last heard from"), "{}", d.detail);
    // it attaches again: the note goes
    let (_w2, _e2) = extension(&rig, true);
    wait_for("attached again", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    let d = doctor(&rig.platform());
    assert!(d.detail.contains("attached: Chrome") && !d.detail.contains("detached"), "{}", d.detail);
}

#[test]
fn the_extensions_own_ping_is_answered() {
    let rig = Rig::new("their-ping");
    let s = connect_host(&rig.path);
    writeln!(&s, "{}", json!({"type": "hello", "browser": "chrome", "ping": 1})).unwrap();
    let mut lines = BufReader::new(s.try_clone().unwrap()).lines();
    let ready: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!((ready["type"].as_str(), ready["ping"].as_u64()), (Some("ready"), Some(1)));
    writeln!(&s, "{}", json!({"type": "ping"})).unwrap();
    // the daemon's own pings may come first; a pong must arrive
    let t0 = Instant::now();
    loop {
        let v: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        if v["type"] == "pong" { break; }
        assert!(t0.elapsed() < Duration::from_secs(3));
    }
}

#[test]
fn with_the_default_limits_silence_is_judged_by_the_clock_not_by_waiting() {
    // the 2 s / 6 s defaults, on a clock the test moves: nothing here waits six real seconds
    let clock = ManualClock::new(1_000);
    let rig = Rig::with("clock", BrowserBridge::new(SitePolicy::allow_all()).with_clock(Arc::new(clock.clone())));
    let (_w, ext) = extension(&rig, true);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    let conn = rig.bridge.get("Chrome").unwrap();
    wait_for("the first ping answered", Duration::from_secs(3), || conn.pongs() == 1); // at 1 s on the clock
    ext.frozen.store(true, Ordering::SeqCst);
    clock.advance(2_000); // at 3 s the next ping goes out and is not answered
    let sent = ext.sent_while_frozen.load(Ordering::SeqCst);
    wait_for("the unanswered ping to go out", Duration::from_secs(3), || ext.pings_while_frozen.load(Ordering::SeqCst) >= 1);
    clock.advance(5_999);
    assert_eq!(conn.health(), Health::Answering, "not yet: the ping has waited 5.999 s");
    clock.advance(1);
    assert_eq!(conn.health(), Health::Silent { for_ms: 8_000 }, "silent at 9 s; last heard from at 1 s");
    assert_eq!(conn.heard_ago_ms(), 8_000);
    let t0 = Instant::now();
    assert_eq!(conn.call(json!({"cmd": "tabs"})).unwrap_err(), ErrorCode::Unavailable);
    assert!(t0.elapsed() < Duration::from_millis(50));
    assert_eq!(ext.sent_while_frozen.load(Ordering::SeqCst), sent);
    let p = rig.platform();
    assert_eq!(p.tree("Chrome").unwrap_err(), ErrorCode::Unavailable);
    let why = p.unavailable_detail("Chrome").unwrap();
    assert!(why.contains("has not answered for 8.0 s") && why.contains("Nothing was sent"), "{why}");
    // it answers again: the next ping (2 s after the last) gets a pong, and that is enough
    ext.frozen.store(false, Ordering::SeqCst);
    clock.advance(2_000);
    wait_for("answering again", Duration::from_secs(3), || conn.health() == Health::Answering);
    assert!(p.tree("Chrome").is_ok());
    assert_eq!(p.unavailable_detail("Chrome"), None);
}

// ---- what an `unavailable` says about whether anything was sent ----

#[test]
fn a_call_woken_after_it_was_sent_does_not_say_nothing_was_sent() {
    let rig = Rig::new("woken");
    let (_w, ext) = extension(&rig, true);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    wait_for("answering", Duration::from_secs(3), || ext.pings.load(Ordering::SeqCst) >= 1);
    let p = rig.platform();
    ext.frozen.store(true, Ordering::SeqCst);

    // the extension has not been judged silent yet, so this call is sent; it is woken when silence is established
    assert_eq!(p.tree("Chrome").unwrap_err(), ErrorCode::Unavailable);
    assert!(ext.sent_while_frozen.load(Ordering::SeqCst) >= 1, "the call went out");
    let why = p.unavailable_detail("Chrome").unwrap();
    assert!(why.contains("already sent") && why.contains("may still complete") && !why.contains("Nothing was sent"), "{why}");

    // the next one is refused before anything is sent, and says so
    assert_eq!(p.tree("Chrome").unwrap_err(), ErrorCode::Unavailable);
    let why = p.unavailable_detail("Chrome").unwrap();
    assert!(why.contains("Nothing was sent") && !why.contains("already sent"), "{why}");
    // the note is taken once
    assert_eq!(p.unavailable_detail("Chrome"), None);
}

#[test]
fn a_connection_that_closes_under_a_call_claims_nothing_either_way() {
    let rig = Rig::new("closes");
    let (w, ext) = extension(&rig, true);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    wait_for("answering", Duration::from_secs(3), || ext.pings.load(Ordering::SeqCst) >= 1);
    ext.frozen.store(true, Ordering::SeqCst);
    let p = rig.platform();
    let call = std::thread::spawn(move || { let r = p.tree("Chrome"); (r.unwrap_err(), p.unavailable_detail("Chrome")) });
    wait_for("the call to be sent", Duration::from_secs(3), || ext.sent_while_frozen.load(Ordering::SeqCst) >= 1);
    w.shutdown(std::net::Shutdown::Both).unwrap(); // the host goes away with the call in flight
    let (code, why) = call.join().unwrap();
    assert_eq!(code, ErrorCode::Unavailable);
    assert_eq!(why, None, "what became of the command is not known: neither claim is made");
}

/// A stand-in for the browser's other side of the daemon: stands for a host that does what a stalled one does.
fn silent_host(rig: &Rig) -> Stream {
    let s = connect_host(&rig.path);
    writeln!(&s, "{}", json!({"type": "hello", "browser": "chrome"})).unwrap();
    s
}

/// Run `f` on a thread and give it `limit`: a bridge that deadlocks fails the test instead of hanging it.
fn within<T: Send + 'static>(what: &str, limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || { let _ = tx.send(f()); });
    rx.recv_timeout(limit).unwrap_or_else(|_| panic!("{what}: not within {limit:?}"))
}

/// A command too big for the socket's buffer: written to a host that is not reading, it blocks the write.
fn big() -> Value { json!({"cmd": "type", "text": "x".repeat(8 << 20)}) }

#[test]
fn a_host_that_stops_reading_does_not_stop_the_daemon_reading_it() {
    let rig = Rig::new("stall-read");
    let host = silent_host(&rig); // never reads: not the daemon's `ready`, not a command
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    let conn = rig.bridge.get("Chrome").unwrap();
    let c = Arc::clone(&conn);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || { let _ = tx.send(c.call(big())); });
    std::thread::sleep(Duration::from_millis(200)); // the write is now stuck behind the host's full buffer

    // the host asks whether the daemon is there, then answers the command (the call has id 1): the daemon must still be
    // reading, and the pong it owes must not make it wait on the write that is stuck
    writeln!(&host, "{}", json!({"type": "ping"})).unwrap();
    writeln!(&host, "{}", json!({"id": 1, "ok": "done"})).unwrap();
    let r = rx.recv_timeout(Duration::from_secs(3)).expect("the answer was not read");
    assert_eq!(r.unwrap(), json!("done"));
}

#[test]
fn a_host_that_stops_reading_does_not_hold_up_the_bridge_or_its_replacement() {
    let rig = Rig::new("stall-replace");
    let _host = silent_host(&rig);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    let old = rig.bridge.get("Chrome").unwrap();
    let c = Arc::clone(&old);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || { let _ = tx.send(c.call(big())); });
    std::thread::sleep(Duration::from_millis(200)); // the write is stuck

    // the bridge answers lookups while a write is stuck ...
    let b = rig.bridge.clone();
    within("looking a browser up", Duration::from_secs(3), move || { let _ = (b.get("Chrome"), b.names(), b.status()); });
    // ... and the extension's next connection replaces the stalled one at once
    let t0 = Instant::now();
    let (_w2, e2) = extension(&rig, true);
    let b = rig.bridge.clone();
    within("replacing the stalled connection", Duration::from_secs(5), move || {
        let t0 = Instant::now();
        while b.get("Chrome").is_none_or(|c| Arc::ptr_eq(&c, &old)) {
            assert!(t0.elapsed() < Duration::from_secs(4));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!old.alive());
    });
    // the call that was stuck behind it is let go, and the new connection works
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)).expect("the stuck call was not woken").unwrap_err(), ErrorCode::Unavailable);
    wait_for("the new connection answering", Duration::from_secs(3), || e2.pings.load(Ordering::SeqCst) >= 1);
    assert!(rig.platform().tree("Chrome").is_ok());
    eprintln!("replaced a stalled connection in {:?}", t0.elapsed());
}

// ---- the gap between a browser's connections ----

/// The desktop backend: counts what reaches it. `tree` answers with the person's own window; a capability fails
/// `unavailable` (so a caller can tell whose failure it saw).
struct Desktop(Arc<AtomicUsize>);

impl Platform for Desktop {
    fn tree(&self, _app: &str) -> Result<Node, ErrorCode> { self.0.fetch_add(1, Ordering::SeqCst); Ok(Node::new("", "AXApplication")) }
    fn act(&self, _app: &str, _a: &Action) -> Result<deskhand_core::Outcome, ErrorCode> { self.0.fetch_add(1, Ordering::SeqCst); Err(ErrorCode::Unsupported) }
    fn capability(&self, _req: &Capability) -> Result<CapResult, ErrorCode> { self.0.fetch_add(1, Ordering::SeqCst); Err(ErrorCode::Unavailable) }
}

fn composite(rig: &Rig) -> (Composite<Desktop>, Arc<AtomicUsize>) {
    let reached = Arc::new(AtomicUsize::new(0));
    (Composite { inner: Desktop(Arc::clone(&reached)), browser: rig.platform() }, reached)
}

#[test]
fn while_a_browser_reconnects_its_name_stays_with_the_bridge() {
    let clock = ManualClock::new(1_000);
    let rig = Rig::with("gap", BrowserBridge::new(SitePolicy::allow_all()).with_clock(Arc::new(clock.clone())));
    let (w, _ext) = extension(&rig, true);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    let (c, desktop) = composite(&rig);
    assert!(c.tree("Chrome").is_ok());
    assert_eq!(desktop.load(Ordering::SeqCst), 0, "served by the extension");

    // the connection goes away (the worker was stopped, the host exited): the extension has not come back yet
    w.shutdown(std::net::Shutdown::Both).unwrap();
    wait_for("detached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_none());
    assert!(c.browser.handles("Chrome"));
    assert_eq!(c.tree("Chrome").unwrap_err(), ErrorCode::Unavailable);
    assert_eq!(c.act("Chrome", &Action::Key("Return".into())).unwrap_err(), ErrorCode::Unavailable);
    assert!(!c.pixels_allowed("Chrome"), "no picture of the person's window either");
    assert_eq!(desktop.load(Ordering::SeqCst), 0, "the person's own browser window was not read or acted on");
    // the agent is told why
    let mut e = Engine::new(composite(&rig).0, Policy::deny(vec![]));
    assert_eq!(e.tree("Chrome").unwrap_err(), ErrorCode::Unavailable);
    let why = e.take_detail().unwrap();
    assert!(why.contains("reconnects by itself") && why.contains("Nothing was sent"), "{why}");
    // a browser that never attached is still the desktop backend's
    assert!(c.tree("Firefox").is_ok());
    assert_eq!(desktop.load(Ordering::SeqCst), 1);

    // it reconnects: served by the extension again
    let (_w2, _e2) = extension(&rig, true);
    wait_for("attached again", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    assert!(c.tree("Chrome").is_ok());
    assert_eq!(desktop.load(Ordering::SeqCst), 1);
}

#[test]
fn a_browser_that_does_not_come_back_is_the_desktop_backends_again_after_the_grace() {
    let clock = ManualClock::new(1_000);
    let rig = Rig::with("grace", BrowserBridge::new(SitePolicy::allow_all()).with_clock(Arc::new(clock.clone())));
    let (w, _ext) = extension(&rig, true);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    w.shutdown(std::net::Shutdown::Both).unwrap();
    // the detach time is stamped a moment after `get` stops finding the connection: moving the clock before then would
    // stamp it late, and the grace would outlast RECONNECT_GRACE_MS on the test's clock
    wait_for("detached", Duration::from_secs(3), || rig.bridge.detach_noted("Chrome"));
    let (c, desktop) = composite(&rig);
    clock.advance(RECONNECT_GRACE_MS - 1);
    assert_eq!(c.tree("Chrome").unwrap_err(), ErrorCode::Unavailable);
    clock.advance(1);
    assert!(c.tree("Chrome").is_ok(), "the person quit the browser: its window is the desktop's, as before");
    assert_eq!(desktop.load(Ordering::SeqCst), 1);
}

#[test]
fn an_unavailable_from_the_desktop_backend_never_gets_the_browsers_detail() {
    let rig = Rig::new("not-browser");
    let (_w, ext) = extension(&rig, true);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    wait_for("answering", Duration::from_secs(3), || ext.pings.load(Ordering::SeqCst) >= 1);
    ext.frozen.store(true, Ordering::SeqCst);
    let conn = rig.bridge.get("Chrome").unwrap();
    wait_for("silent", Duration::from_secs(3), || matches!(conn.health(), Health::Silent { .. }));

    let (c, desktop) = composite(&rig);
    let mut e = Engine::new(c, Policy::deny(vec![]));
    // routed to the extension: explained
    assert_eq!(e.capability(&Capability::Browser { app: "Chrome".into(), op: BrowserOp::Tabs }).unwrap_err(), ErrorCode::Unavailable);
    assert!(e.take_detail().unwrap().contains("Nothing was sent"));
    // routed to the desktop backend (not a browser operation) for the same app, and failing `unavailable` there: not the extension's doing
    assert_eq!(e.capability(&Capability::Windows { app: "Chrome".into() }).unwrap_err(), ErrorCode::Unavailable);
    assert_eq!(desktop.load(Ordering::SeqCst), 1, "it went to the desktop backend");
    assert_eq!(e.take_detail(), None);
}

// ---- app-level actions in the gap, and notes that outlive their call ----

/// A desktop backend whose app list is set, and whose app-level actions succeed: what reached it is counted.
struct Desk { reached: Arc<AtomicUsize>, running: Vec<String> }

impl Platform for Desk {
    fn apps(&self) -> Result<Vec<String>, ErrorCode> { Ok(self.running.clone()) }
    fn tree(&self, _app: &str) -> Result<Node, ErrorCode> { self.reached.fetch_add(1, Ordering::SeqCst); Err(ErrorCode::NotFound) }
    fn act(&self, _app: &str, _a: &Action) -> Result<deskhand_core::Outcome, ErrorCode> { self.reached.fetch_add(1, Ordering::SeqCst); Ok(deskhand_core::Outcome::new("done by the desktop", false)) }
}

/// Chrome attached, then its connection ended: the gap. The clock is the test's.
fn in_the_gap(name: &str, running: &[&str]) -> (Rig, ManualClock, Composite<Desk>, Arc<AtomicUsize>) {
    let clock = ManualClock::new(1_000);
    let rig = Rig::with(name, BrowserBridge::new(SitePolicy::allow_all()).with_clock(Arc::new(clock.clone())));
    let (w, _ext) = extension(&rig, true);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    w.shutdown(std::net::Shutdown::Both).unwrap();
    // the bridge stamps the gap a moment after the connection stops answering (`recently_detached` is already true while
    // the dead connection is in the map): wait until the stamp is made, before the test moves the clock
    wait_for("detached", Duration::from_secs(3), || rig.bridge.detach_noted("Chrome"));
    let reached = Arc::new(AtomicUsize::new(0));
    let c = Composite { inner: Desk { reached: Arc::clone(&reached), running: running.iter().map(|s| s.to_string()).collect() }, browser: rig.platform() };
    (rig, clock, c, reached)
}

#[test]
fn in_the_gap_opening_activating_and_quitting_the_browser_are_the_desktop_backends() {
    let (_rig, _clock, c, desktop) = in_the_gap("gap-app", &["Chrome"]);
    assert!(c.browser.reconnecting("Chrome"));
    // as an app, the browser is launched, brought forward and quit by the desktop backend, as before the bridge existed
    assert!(c.act("Chrome", &Action::Launch { activate: false }).is_ok());
    assert!(c.act("Chrome", &Action::Activate).is_ok());
    assert!(c.quit("Chrome", &[]).is_ok());
    assert!(c.act("Chrome", &Action::Quit).is_ok());
    assert_eq!(desktop.load(Ordering::SeqCst), 4);
    // its pages and tabs stay refused, with the reason, and the person's own window is not touched
    assert_eq!(c.tree("Chrome").unwrap_err(), ErrorCode::Unavailable);
    assert_eq!(c.act("Chrome", &Action::Key("Return".into())).unwrap_err(), ErrorCode::Unavailable);
    assert_eq!(c.act("Chrome", &Action::TypeText("x".into())).unwrap_err(), ErrorCode::Unavailable);
    assert_eq!(c.capability(&Capability::Browser { app: "Chrome".into(), op: BrowserOp::Tabs }).unwrap_err(), ErrorCode::Unavailable);
    assert_eq!(desktop.load(Ordering::SeqCst), 4, "no page or tab operation reached the desktop backend");
    // through the engine too: "open Chrome" is not refused
    let mut e = Engine::new(c, Policy::deny(vec![]));
    assert!(e.act("Chrome", &Action::Launch { activate: false }).is_ok());
}

#[test]
fn app_level_actions_still_go_to_the_extension_side_while_it_is_attached() {
    let rig = Rig::new("attached-app");
    let (_w, _ext) = extension(&rig, true);
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    let (c, desktop) = composite(&rig);
    // unchanged: the bridge keeps the browser's name while it is attached (and has no app to launch or quit)
    assert_eq!(c.act("Chrome", &Action::Launch { activate: false }).unwrap_err(), ErrorCode::Unsupported);
    assert_eq!(desktop.load(Ordering::SeqCst), 0);
}

#[test]
fn the_grace_ends_early_when_the_browser_is_no_longer_running() {
    // quit by the person: no extension will come back, so its name is the desktop's at once, not after 60 s
    let (_rig, clock, c, desktop) = in_the_gap("gap-quit", &[]);
    clock.advance(1_000);
    assert_eq!(c.tree("Chrome").unwrap_err(), ErrorCode::NotFound, "the desktop backend says it is gone");
    assert_eq!(desktop.load(Ordering::SeqCst), 1);
    assert!(c.pixels_allowed("Chrome"));
    // still running (another browser is listed): the grace holds
    let (_rig2, _clock2, c2, desktop2) = in_the_gap("gap-running", &["Safari", "Chrome"]);
    assert_eq!(c2.tree("Chrome").unwrap_err(), ErrorCode::Unavailable);
    assert_eq!(desktop2.load(Ordering::SeqCst), 0);
}

/// A host that opens a tab on a site the policy forbids, then goes quiet: the revert that follows is never answered and, once
/// the daemon calls the host silent, fails `unavailable` with an explanation. That is a cleanup call whose own failure nobody
/// hears of: it must not leave its explanation for the next `unavailable` on this thread.
#[test]
fn a_cleanup_that_fails_unavailable_leaves_no_note_behind() {
    let rig = Rig::with("stale-note", BrowserBridge::new(SitePolicy::new(Some(vec!["good.test".into()]), vec![])).with_timing(FAST));
    let s = connect_host(&rig.path);
    let mut w = s.try_clone().unwrap();
    writeln!(w, "{}", json!({"type": "hello", "browser": "chrome", "ping": 1})).unwrap();
    let quiet = Arc::new(AtomicBool::new(false));
    let went_quiet = Arc::clone(&quiet);
    let mut reply = s.try_clone().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(s).lines() {
            let Ok(line) = line else { break };
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["type"] == "ready" || went_quiet.load(Ordering::SeqCst) { continue; }
            let out = match (v["type"].as_str(), v["cmd"].as_str()) {
                (Some("ping"), _) => json!({"type": "pong"}),
                (_, Some("open_tab")) => { went_quiet.store(true, Ordering::SeqCst); json!({"id": v["id"], "ok": {"tab": 40, "url": "https://bank.test/login", "title": "bank", "loading": false}}) }
                _ => json!({"id": v["id"], "err": "not_found"}),
            };
            let _ = writeln!(reply, "{out}");
        }
    });
    wait_for("attached", Duration::from_secs(3), || rig.bridge.get("Chrome").is_some());
    let (c, _desktop) = composite(&rig);
    // the page it landed on is forbidden: the tab is reverted, and the revert's own failure is not the call's result
    let r = c.capability(&Capability::Browser { app: "Chrome".into(), op: BrowserOp::OpenTab { url: "https://good.test/go".into() } });
    assert_eq!(r.unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(quiet.load(Ordering::SeqCst), "the cleanup ran");
    // a later `unavailable` for the same app on this thread is not explained by the browser's cleanup
    assert_eq!(c.unavailable_detail("Chrome"), None);
}

#[test]
fn doctor_stops_saying_a_long_gone_extension_is_reconnecting() {
    let (_rig, clock, c, _desktop) = in_the_gap("stale-doctor", &["Chrome"]);
    clock.advance(60_000);
    let soon = doctor(&c.browser).detail;
    assert!(soon.contains("Chrome detached, last heard from") && soon.contains("reconnects by itself"), "{soon}");
    clock.advance(STALE_DETACHED_MS);
    let late = doctor(&c.browser).detail;
    assert!(late.contains("Chrome not connected since") && !late.contains("reconnects by itself") && !late.contains("detached"), "{late}");
}
