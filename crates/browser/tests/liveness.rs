//! R6.6: the daemon pings an extension that says it answers pings, fails calls at once when it stops answering,
//! and says so in `doctor`. Over a real bridge socket, against a scripted stand-in for the extension.
use deskhand_browser::{BrowserBridge, BrowserPlatform, Health, SitePolicy, Timing};
use deskhand_core::{BrowserOp, CapResult, Capability, Engine, ErrorCode, ManualClock, Platform, Policy, TabOwner};
use deskhand_rpc::Stream;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
    ready_ping: AtomicBool,
}

/// Connect as a host. `pings`: the hello says it answers pings (a current extension); false is one that predates them.
fn extension(rig: &Rig, pings: bool) -> (Stream, Arc<Ext>) {
    let s = Stream::connect(&rig.path).unwrap();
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
                if v["type"] != "ping" { e.sent_while_frozen.fetch_add(1, Ordering::SeqCst); }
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
    let s = Stream::connect(&rig.path).unwrap();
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
    std::thread::sleep(Duration::from_millis(600)); // a few probe ticks
    clock.advance(5_999);
    assert_eq!(conn.health(), Health::Answering, "not yet: the ping has waited 5.999 s");
    clock.advance(1);
    assert_eq!(conn.health(), Health::Silent { for_ms: 8_000 }, "silent at 9 s; last heard from at 1 s");
    assert_eq!(conn.heard_ago_ms(), 8_000);
    let t0 = Instant::now();
    assert_eq!(conn.call(json!({"cmd": "tabs"})).unwrap_err(), ErrorCode::Unavailable);
    assert!(t0.elapsed() < Duration::from_millis(50));
    assert_eq!(ext.sent_while_frozen.load(Ordering::SeqCst), sent);
    assert!(conn.unavailable_detail().unwrap().contains("has not answered for 8.0 s"));
    // it answers again: the next ping (2 s after the last) gets a pong, and that is enough
    ext.frozen.store(false, Ordering::SeqCst);
    clock.advance(2_000);
    wait_for("answering again", Duration::from_secs(3), || conn.health() == Health::Answering);
    assert_eq!(conn.unavailable_detail(), None);
}
