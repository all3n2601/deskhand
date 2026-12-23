//! BrowserPlatform against a scripted stand-in for the extension, over a real bridge socket.
use deskhand_browser::{BrowserBridge, BrowserPlatform, Composite, SitePolicy};
use deskhand_core::{
    Action, BrowserOp, Capability, ElementId, Engine, ErrorCode, Event, EventKind, EventSink, FakePlatform, Platform, Policy,
};
use serde_json::{json, Value};
use deskhand_rpc::Stream;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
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


struct Rig {
    bridge: BrowserBridge,
    path: PathBuf,
    stop: Arc<AtomicBool>,
}

impl Rig {
    fn new(name: &str) -> Self { Self::with_sites(name, SitePolicy::allow_all()) }

    fn with_sites(name: &str, sites: SitePolicy) -> Self {
        let path = std::env::temp_dir().join(format!("dh-br-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = deskhand_rpc::bind(&path).unwrap();
        let bridge = BrowserBridge::new(sites).with_auth(auth());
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

/// What the "extension" knows: one background tab and one active tab with a form.
struct Page {
    name: Mutex<String>,
    watching: AtomicBool,
    /// The address the active tab is "at" (tests change it to simulate navigation).
    url: Mutex<String>,
    snapshots: std::sync::atomic::AtomicUsize,
}

/// Connect as a host, say hello, and answer commands until the socket closes.
/// Returns a writer handle for pushing events, and the shared page state.
fn fake_extension(rig: &Rig, browser: &str) -> (Stream, Arc<Page>) {
    let s = connect_host(&rig.path);
    let mut w = s.try_clone().unwrap();
    writeln!(w, "{}", json!({"type": "hello", "browser": browser})).unwrap();
    let page = Arc::new(Page {
        name: Mutex::new(String::new()),
        watching: AtomicBool::new(false),
        url: Mutex::new("https://b.test/form".into()),
        snapshots: Default::default(),
    });
    let p = Arc::clone(&page);
    let mut reply = s.try_clone().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(s).lines() {
            let Ok(line) = line else { break };
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["type"] == "ready" { continue; }
            let id = v["id"].clone();
            let out = match v["cmd"].as_str().unwrap_or("") {
                "tabs" => json!({"id": id, "ok": [
                    {"tab": 7, "title": "Docs", "url": "https://a.test/", "active": false},
                    {"tab": 9, "title": "Sign up", "url": p.url.lock().unwrap().clone(), "active": true}]}),
                "snapshot" if v["tab"] == 9 => { p.snapshots.fetch_add(1, Ordering::SeqCst); json!({"id": id, "ok": {"id": "", "role": "AXWebArea", "title": "Sign up", "value": p.url.lock().unwrap().clone(), "children": [
                    {"id": "0", "role": "AXTextField", "title": "Name", "value": p.name.lock().unwrap().clone()},
                    {"id": "1", "role": "AXButton", "title": "Submit"}]}}) },
                "snapshot" => json!({"id": id, "err": "not_found"}),
                // like the real page agent: refuse to act if the page is no longer the one the daemon checked
                "click" | "append" if v["expect_url"].as_str().is_some_and(|u| u != *p.url.lock().unwrap()) => json!({"id": id, "err": "not_found"}),
                "click" if v["tab"] == 9 && v["el"] == "1" => json!({"id": id, "ok": {}}),
                "append" if v["tab"] == 9 && v["el"] == "0" => {
                    let mut n = p.name.lock().unwrap();
                    let before = n.clone();
                    n.push_str(v["text"].as_str().unwrap());
                    json!({"id": id, "ok": {"before": before, "after": n.clone(), "verified": true}})
                }
                "select" if v["tab"] == 9 => json!({"id": id, "ok": {"tab": 9, "url": p.url.lock().unwrap().clone(), "title": "Sign up", "loading": false}}),
                "watch" => { p.watching.store(v["on"] == true, Ordering::SeqCst); json!({"id": id, "ok": {}}) }
                _ => json!({"id": id, "err": "not_found"}),
            };
            let _ = writeln!(reply, "{out}");
        }
    });
    (w, page)
}

fn wait_attached(rig: &Rig, name: &str) {
    let t0 = Instant::now();
    while rig.bridge.get(name).is_none() {
        assert!(t0.elapsed() < Duration::from_secs(3), "{name} never attached");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The session takes the active tab over: a write to a tab the person had open needs it (audit B3), a read does not.
fn adopt_active(p: &BrowserPlatform) {
    p.capability(&Capability::Browser { app: "Chrome".into(), op: BrowserOp::SelectTab { tab: 9, show: false } }).unwrap();
}

fn append(id: &str, t: &str) -> Action { Action::AppendText(ElementId(id.into()), t.into()) }

#[test]
fn the_tree_is_the_browser_then_tabs_then_the_active_page() {
    let rig = Rig::new("tree");
    let _ext = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let t = rig.platform().tree("Chrome").unwrap();
    assert_eq!((t.role.as_str(), t.title.as_str()), ("AXApplication", "Chrome"));
    assert_eq!(t.children.len(), 2);
    let (docs, form) = (&t.children[0], &t.children[1]);
    assert_eq!((docs.id.as_str(), docs.role.as_str(), docs.value.as_deref()), ("0", "AXWebArea", Some("https://a.test/")));
    assert!(docs.children.is_empty(), "only the active tab's page is read");
    assert_eq!(form.value.as_deref(), Some("https://b.test/form"));
    assert_eq!(form.children[0].id, "1.0");
    assert_eq!(t.find("AXButton", Some("Submit")).unwrap().id, "1.1");
}

#[test]
fn append_and_click_reach_the_right_tab_and_are_verified_or_not() {
    let rig = Rig::new("act");
    let _ext = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let mut e = Engine::new(rig.platform(), Policy::deny(vec![]));
    e.tree("Chrome").unwrap(); // ids are only meaningful after a read
    assert_eq!(e.act("Chrome", &append("1.0", "Ada")).unwrap_err(), ErrorCode::NotFound, "the person's tab is written to only once the session has taken it");
    e.capability(&Capability::Browser { app: "Chrome".into(), op: BrowserOp::SelectTab { tab: 9, show: false } }).unwrap();
    e.tree("Chrome").unwrap();
    let o = e.act("Chrome", &append("1.0", "Ada")).unwrap();
    assert!(o.verified);
    assert_eq!((o.before.as_deref(), o.after.as_deref()), (Some(""), Some("Ada")));
    assert_eq!(e.tree("Chrome").unwrap().find_by_id("1.0").unwrap().value.as_deref(), Some("Ada"));
    let o = e.act("Chrome", &Action::Click(ElementId("1.1".into()))).unwrap();
    assert!(!o.verified, "a click's effect is not read back");
    // the tab node, a missing element, and the extension's own errors
    assert_eq!(e.act("Chrome", &Action::Click(ElementId("1".into()))).unwrap_err(), ErrorCode::Unsupported);
    assert_eq!(e.act("Chrome", &append("1.5", "x")).unwrap_err(), ErrorCode::NotFound);
    assert_eq!(e.act("Chrome", &append("0.0", "x")).unwrap_err(), ErrorCode::NotFound, "background tab: nothing to act on");
}

#[test]
fn ids_are_refused_until_the_tab_list_has_been_read() {
    let rig = Rig::new("stale");
    let _ext = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let p = rig.platform();
    adopt_active(&p);
    assert_eq!(p.act("Chrome", &append("1.0", "x")).unwrap_err(), ErrorCode::NotFound);
    p.tree("Chrome").unwrap();
    assert!(p.act("Chrome", &append("1.0", "x")).is_ok());
}

#[test]
fn page_events_arrive_with_absolute_ids_and_stop_on_unsubscribe() {
    let rig = Rig::new("events");
    let (mut ext_w, page) = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let p = rig.platform();
    p.tree("Chrome").unwrap(); // learn the tab list so tab 9 maps to index 1

    let (tx, rx) = channel();
    let sink: EventSink = Arc::new(move |e: Event| { let _ = tx.send(e); });
    let sub = p.subscribe("Chrome", sink).unwrap();
    assert!(page.watching.load(Ordering::SeqCst), "the extension was told to start watching");

    writeln!(ext_w, "{}", json!({"type": "event", "tab": 9, "url": "https://b.test/form", "event": {"kind": "value_changed", "id": "0", "role": "AXTextField", "value": "A"}})).unwrap();
    let e = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!((e.app.as_str(), e.kind, e.id.as_deref(), e.value.as_deref()), ("Chrome", EventKind::ValueChanged, Some("1.0"), Some("A")));
    // an event for a tab we do not know carries no id rather than a wrong one
    writeln!(ext_w, "{}", json!({"type": "event", "tab": 1234, "url": "https://b.test/form", "event": {"kind": "title_changed", "id": "0", "title": "x"}})).unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap().id, None);

    drop(sub);
    let t0 = Instant::now();
    while page.watching.load(Ordering::SeqCst) {
        assert!(t0.elapsed() < Duration::from_secs(2), "the extension was never told to stop");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_closed_browser_stops_answering_and_pending_calls_fail_fast() {
    let rig = Rig::new("gone");
    let (ext_w, _page) = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let p = rig.platform();
    p.tree("Chrome").unwrap();
    ext_w.shutdown(std::net::Shutdown::Both).unwrap();
    let t0 = Instant::now();
    while rig.bridge.get("Chrome").is_some() {
        assert!(t0.elapsed() < Duration::from_secs(3), "disconnect was never noticed");
        std::thread::sleep(Duration::from_millis(5));
    }
    // a browser that was attached a moment ago is most likely reconnecting: `unavailable`, not `not_found` (and not the desktop's window)
    assert_eq!(p.tree("Chrome").unwrap_err(), ErrorCode::Unavailable);
    // one that never attached is not there at all
    assert_eq!(p.tree("Firefox").unwrap_err(), ErrorCode::NotFound);
}

/// The connection is marked dead first and its detach is written down a moment later. A call that landed in
/// between found no browser and no note of one, so it was answered `not_found` (and went on to the desktop's view
/// of the person's own browser window) instead of `unavailable`. A test that waited for `get` to turn `None` and
/// then called once crossed that gap only now and then; it failed once on Windows CI (run 51072958976). This one
/// asks `handles` (what `tree` asks first) in a tight loop through the whole close, so it crosses the gap every
/// round: a browser that was attached stays the bridge's to answer for from the first instant to the last. `status`
/// (what `doctor` prints) has the same gap: a test that waited for `get` to turn `None` and then read the doctor line
/// failed once on Windows CI (run 51244186526, `doctor_remembers_when_a_browser_that_went_away_was_last_heard_from`),
/// so it must list the browser, attached or detached, at every instant too.
#[test]
fn a_browser_that_is_closing_is_still_the_bridges_to_answer_for() {
    let rig = Rig::new("closing");
    let p = rig.platform();
    for round in 0..300 {
        let (ext_w, _page) = fake_extension(&rig, "chrome");
        wait_attached(&rig, "Chrome");
        ext_w.shutdown(std::net::Shutdown::Both).unwrap();
        // let go of the handle too: with it kept, the daemon very rarely never saw the end of the connection on macOS
        // (about one round in 1500, whatever the test does meanwhile), and the wait below then timed out
        drop(ext_w);
        let t0 = Instant::now();
        loop {
            assert!(p.handles("Chrome"), "round {round}: for a moment the bridge neither served the browser nor remembered it, so a call fell through to the desktop (`not_found`)");
            assert!(rig.bridge.status().iter().any(|b| b.name == "Chrome"), "round {round}: for a moment `doctor` neither listed the browser as attached nor as detached");
            if rig.bridge.get("Chrome").is_none() && rig.bridge.recently_detached("Chrome") { break; }
            assert!(t0.elapsed() < Duration::from_secs(3), "disconnect was never noticed");
            std::thread::yield_now();
        }
    }
}

#[test]
fn only_known_browsers_can_attach_and_a_newer_connection_replaces_an_older_one() {
    let rig = Rig::new("names");
    // a host may not register under a name of its choosing (it could shadow a desktop app)
    let s = connect_host(&rig.path);
    writeln!(&s, "{}", json!({"type": "hello", "browser": "Finder"})).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    assert!(rig.bridge.names().is_empty());
    let s2 = connect_host(&rig.path);
    writeln!(&s2, "{}", json!({"type": "hello", "browser": "chrome", "name": "Finder"})).unwrap();
    wait_attached(&rig, "Chrome");
    assert_eq!(rig.bridge.names(), ["Chrome"], "the name comes from the closed list, not from the host");

    let (_w, _p) = fake_extension(&rig, "chrome");
    std::thread::sleep(Duration::from_millis(200));
    assert!(rig.platform().tree("Chrome").is_ok(), "the working connection is the one in use");
}

#[test]
fn policy_still_governs_a_browser_like_any_app() {
    let rig = Rig::new("policy");
    let _ext = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let mut e = Engine::new(rig.platform(), Policy::deny(vec!["Chrome".into()]));
    assert_eq!(e.tree("Chrome").unwrap_err(), ErrorCode::PolicyBlocked);
}

#[test]
fn composite_uses_the_bridge_when_attached_and_the_desktop_backend_otherwise() {
    let rig = Rig::new("composite");
    let c = Composite { inner: FakePlatform::new("Chrome"), browser: rig.platform() };
    // no extension attached: "Chrome" is answered by the inner (desktop) backend
    assert_eq!(c.tree("Chrome").unwrap().role, "AXApplication");
    assert!(c.tree("Chrome").unwrap().find("AXWebArea", None).is_none());
    let _ext = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    assert!(c.tree("Chrome").unwrap().find("AXWebArea", None).is_some());
    // other apps never go near the bridge
    assert_eq!(c.tree("TextEdit").unwrap_err(), ErrorCode::NotFound);
    let d = c.diagnostics();
    assert!(d.iter().any(|k| k.name == "browser bridge" && k.detail.contains("Chrome")));
}

fn blocked_title(n: &deskhand_core::Node) -> bool { n.title == "[blocked by site policy]" && n.value.is_none() && n.children.is_empty() }

#[test]
fn tabs_on_forbidden_sites_are_hidden_not_just_unreadable() {
    let sites = SitePolicy::new(Some(vec!["b.test".into()]), vec![]);
    let rig = Rig::with_sites("sites-hide", sites);
    let (_ext, page) = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let t = rig.platform().tree("Chrome").unwrap();
    assert!(blocked_title(&t.children[0]), "a.test is not on the allow list: no title, no URL");
    assert_eq!(t.children[1].value.as_deref(), Some("https://b.test/form"));
    assert!(t.find("AXTextField", Some("Name")).is_some());
    assert!(!format!("{t:?}").contains("a.test"), "the forbidden address must not appear anywhere");
    assert_eq!(page.snapshots.load(Ordering::SeqCst), 1);
}

#[test]
fn a_forbidden_active_tab_is_never_snapshotted() {
    let sites = SitePolicy::new(Some(vec!["a.test".into()]), vec![]); // the active tab is b.test
    let rig = Rig::with_sites("sites-active", sites);
    let (_ext, page) = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let t = rig.platform().tree("Chrome").unwrap();
    assert!(t.children.iter().skip(1).all(blocked_title));
    assert_eq!(page.snapshots.load(Ordering::SeqCst), 0, "we must not even ask the extension to read a forbidden page");
}

#[test]
fn the_default_policy_blocks_every_site() {
    let rig = Rig::with_sites("sites-default", SitePolicy::default());
    let (_ext, page) = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let t = rig.platform().tree("Chrome").unwrap();
    assert!(t.children.iter().all(blocked_title));
    assert_eq!(page.snapshots.load(Ordering::SeqCst), 0);
}

#[test]
fn navigating_to_a_forbidden_site_after_reading_stops_actions() {
    let sites = SitePolicy::new(Some(vec!["b.test".into()]), vec![]);
    let rig = Rig::with_sites("sites-nav", sites);
    let (_ext, page) = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let p = rig.platform();
    adopt_active(&p);
    p.tree("Chrome").unwrap();
    // the user (or a redirect) takes the tab to a site the policy forbids
    *page.url.lock().unwrap() = "https://bank.example/".into();
    assert_eq!(p.act("Chrome", &append("1.0", "x")).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(p.act("Chrome", &Action::Click(ElementId("1.1".into()))).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(page.name.lock().unwrap().as_str(), "", "nothing was written");
    // and a fresh read hides it
    assert!(p.tree("Chrome").unwrap().children.iter().skip(1).all(blocked_title));
}

#[test]
fn navigating_within_allowed_sites_invalidates_ids() {
    let rig = Rig::new("sites-stale-url");
    let (_ext, page) = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let p = rig.platform();
    adopt_active(&p);
    p.tree("Chrome").unwrap();
    *page.url.lock().unwrap() = "https://b.test/other-page".into();
    assert_eq!(p.act("Chrome", &append("1.0", "x")).unwrap_err(), ErrorCode::NotFound, "those ids belong to a page that is gone");
    p.tree("Chrome").unwrap();
    assert!(p.act("Chrome", &append("1.0", "x")).is_ok(), "after re-reading, the new page works");
}

#[test]
fn the_extension_itself_refuses_a_page_that_changed_after_the_check() {
    // the race the daemon cannot see: the page moves between its check and the extension acting
    let rig = Rig::new("sites-race");
    let (_ext, page) = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let conn = rig.bridge.get("Chrome").unwrap();
    *page.url.lock().unwrap() = "https://b.test/moved".into();
    let r = conn.call(json!({"cmd": "append", "tab": 9, "el": "0", "text": "x", "expect_url": "https://b.test/form"}));
    assert_eq!(r.unwrap_err(), ErrorCode::NotFound);
    assert_eq!(page.name.lock().unwrap().as_str(), "");
}

#[test]
fn events_from_forbidden_pages_and_events_without_an_address_are_dropped() {
    let sites = SitePolicy::new(Some(vec!["b.test".into()]), vec![]);
    let rig = Rig::with_sites("sites-events", sites);
    let (mut ext_w, _page) = fake_extension(&rig, "chrome");
    wait_attached(&rig, "Chrome");
    let p = rig.platform();
    p.tree("Chrome").unwrap();
    let (tx, rx) = channel();
    let _sub = p.subscribe("Chrome", Arc::new(move |e: Event| { let _ = tx.send(e); })).unwrap();
    let ev = |url: Option<&str>| {
        let mut m = json!({"type": "event", "tab": 9, "event": {"kind": "value_changed", "id": "0", "value": "v"}});
        if let Some(u) = url { m["url"] = json!(u); }
        m
    };
    writeln!(ext_w, "{}", ev(Some("https://bank.example/"))).unwrap();
    writeln!(ext_w, "{}", ev(None)).unwrap();
    writeln!(ext_w, "{}", ev(Some("https://b.test/form"))).unwrap();
    let got = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(got.value.as_deref(), Some("v"));
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err(), "only the allowed page's event gets through");
}
