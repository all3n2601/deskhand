//! End to end over a real local socket, with the fake backend.
use deskhand_core::{
    Action, Api, CapResult, Capability, ElementId, Engine, ErrorCode, Event, EventKind, FakeBus, FakeMenu, FakePlatform, Hub, MemoryLog, Policy, SystemClock, PlanVerdict,
};
use deskhand_rpc::{bind, is_owner_only, serve, verify_audit, Client, FileLog, Stream};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Daemon {
    bus: FakeBus,
    path: PathBuf,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Daemon {
    fn start(name: &str, policy: Policy) -> Self {
        Self::start_with(name, policy, Box::new(MemoryLog::new()))
    }

    fn start_with(name: &str, policy: Policy, audit: Box<dyn deskhand_core::AuditSink>) -> Self {
        let platform = FakePlatform::new("TextEdit").with_menus(vec![FakeMenu::menu("File", vec![
            FakeMenu::item("Save").shortcut("cmd+s"), FakeMenu::item("Revert").disabled(), FakeMenu::item("Print…"), FakeMenu::item("print..."),
        ])]);
        Self::start_platform(name, policy, audit, platform)
    }

    fn start_platform(name: &str, policy: Policy, audit: Box<dyn deskhand_core::AuditSink>, platform: FakePlatform) -> Self {
        let path = std::env::temp_dir().join(format!("dh-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = bind(&path).unwrap();
        let bus = platform.bus();
        let hub = Hub::new(Engine::new(platform, policy), Box::new(SystemClock), audit);
        let hub = Arc::new(Mutex::new(hub));
        let stop = Arc::new(AtomicBool::new(false));
        let s = Arc::clone(&stop);
        let handle = std::thread::spawn(move || { serve(listener, hub, s).unwrap(); });
        Daemon { bus, path, stop, handle: Some(handle) }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() { let _ = h.join(); }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn append(id: &str, t: &str) -> Action { Action::AppendText(ElementId(id.into()), t.into()) }

/// Session close happens on the server after the socket drops; give it a moment.
fn eventually<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let t0 = Instant::now();
    loop {
        if let Some(v) = f() { return v; }
        assert!(t0.elapsed() < Duration::from_secs(3), "condition never became true");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn client_drives_the_engine_over_the_socket() {
    let d = Daemon::start("drive", Policy::deny(vec![]));
    let mut c = Client::connect(&d.path).unwrap();

    let tree = c.tree("TextEdit").unwrap();
    assert_eq!(tree.find_first_role("AXTextArea").unwrap().id, "0.1");

    let o = c.act("TextEdit", &append("0.1", "hello")).unwrap(); // takes the lease itself
    assert!(o.verified && !o.focus_stolen);
    assert_eq!(o.after.as_deref(), Some("hello"));

    // reads need no lease, and state lives in the daemon
    let mut c2 = Client::connect(&d.path).unwrap();
    assert_eq!(c2.tree("TextEdit").unwrap().find_by_id("0.1").unwrap().value.as_deref(), Some("hello"));

    let m = c.metrics().unwrap();
    assert_eq!((m.reads, m.actions), (2, 1));
    assert!(c.diagnostics().unwrap().iter().all(|k| k.ok));
}

// ---- wave3/windows ----
#[test]
fn windows_are_listed_and_changed_through_the_daemon_and_a_stale_id_is_followed_by_title() {
    use deskhand_core::WindowOp;
    let d = Daemon::start("windows", Policy::deny(vec![]));
    let mut c = Client::connect(&d.path).unwrap();
    let list = |c: &mut Client| match c.capability(&Capability::Windows { app: "TextEdit".into() }) { Ok(CapResult::Windows { windows }) => windows, other => panic!("{other:?}") };
    let ws = list(&mut c);
    assert_eq!((ws.len(), ws[0].id.as_str(), ws[0].title.as_str()), (1, "0", "Untitled"));
    let o = c.act("TextEdit", &Action::Window { id: "0".into(), title: None, op: WindowOp::Move { x: 70, y: 80 } }).unwrap();
    assert!(o.verified && o.delivery.as_deref() == Some("ax"), "{o:?}");
    assert_eq!(list(&mut c)[0].bounds.map(|b| (b.x, b.y)), Some((70, 80)));
    // the lease is needed for a change and not for a list: a second client reads while the first holds the app
    let mut other = Client::connect(&d.path).unwrap();
    assert_eq!(list(&mut other).len(), 1);
    assert_eq!(other.act("TextEdit", &Action::Window { id: "0".into(), title: None, op: WindowOp::Raise }).unwrap_err(), ErrorCode::Locked);
    // a window that is not there
    assert_eq!(c.act("TextEdit", &Action::Window { id: "4".into(), title: None, op: WindowOp::Close }).unwrap_err(), ErrorCode::NotFound);
    let p = c.plan("TextEdit", &Action::Window { id: "0".into(), title: None, op: WindowOp::Close }).unwrap();
    assert_eq!(p.verdict, PlanVerdict::Would);
    assert_eq!(c.act("TextEdit", &Action::Window { id: "0".into(), title: None, op: WindowOp::Close }).unwrap().summary, "closed window [0] \"Untitled\"; verified");
    assert!(list(&mut c).is_empty());
}
// ---- end wave3/windows ----

#[test]
fn menus_undo_and_dry_runs_work_through_the_daemon() {
    let d = Daemon::start("menus", Policy::deny(vec![]));
    let mut c = Client::connect(&d.path).unwrap();
    let menu = |p: &[&str]| Action::Menu { path: p.iter().map(|s| s.to_string()).collect() };
    // a menu is a read
    let Ok(CapResult::Menu { path, items }) = c.capability(&Capability::MenuList { app: "TextEdit".into(), path: vec!["file".into()] }) else { panic!("no menu") };
    assert_eq!((path, items.len(), items[0].shortcut.as_deref()), (vec!["File".to_string()], 4, Some("cmd+s")));
    // a plan changes nothing and takes no lease: a second client can still lease the app afterwards
    let p = c.plan("TextEdit", &menu(&["File", "Save"])).unwrap();
    assert_eq!(p.verdict, PlanVerdict::Would);
    let p = c.plan("TextEdit", &menu(&["File", "Revert"])).unwrap();
    assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("conflict")));
    let mut other = Client::connect(&d.path).unwrap();
    assert!(other.act("TextEdit", &Action::Activate).is_ok(), "the plan left no lease behind");
    drop(other);
    eventually(|| c.plan("TextEdit", &Action::Activate).ok().filter(|p| p.verdict == PlanVerdict::Would));
    // choosing: done, refused with the code intact
    let o = c.act("TextEdit", &menu(&["File", "Save"])).unwrap();
    assert!(!o.verified && o.delivery.as_deref() == Some("ax"));
    assert_eq!(c.act("TextEdit", &menu(&["File", "Revert"])).unwrap_err(), ErrorCode::Conflict);
    assert_eq!(c.act("TextEdit", &menu(&["File", "print…"])).unwrap_err(), ErrorCode::InvalidInput);
    assert_eq!(c.act("TextEdit", &menu(&["File", "Nope"])).unwrap_err(), ErrorCode::NotFound);
    // undo: this session's last change, and nobody else's
    c.act("TextEdit", &Action::SetValue(ElementId("0.1".into()), "mine".into())).unwrap();
    let mut b = Client::connect(&d.path).unwrap();
    b.tree("TextEdit").unwrap();
    assert_eq!(c.plan("TextEdit", &Action::Undo).unwrap().verdict, PlanVerdict::Would);
    let o = c.act("TextEdit", &Action::Undo).unwrap();
    assert!(o.verified && o.before.as_deref() == Some("mine"));
    assert_eq!(c.tree("TextEdit").unwrap().find_by_id("0.1").unwrap().value.clone().unwrap_or_default(), "");
    assert_eq!(c.act("TextEdit", &Action::Undo).unwrap_err(), ErrorCode::NotFound);
}

#[test]
fn two_concurrent_sessions_cannot_hold_the_same_app() {
    let d = Daemon::start("lock", Policy::deny(vec![]));
    let mut a = Client::connect_named(&d.path, "agent-a").unwrap();
    let mut b = Client::connect_named(&d.path, "agent-b").unwrap();

    a.lease("TextEdit", None).unwrap();
    assert_eq!(b.lease("TextEdit", None).unwrap_err(), ErrorCode::Locked);
    assert_eq!(b.act("TextEdit", &append("0.1", "from b")).unwrap_err(), ErrorCode::Locked);
    a.act("TextEdit", &append("0.1", "from a")).unwrap();

    // b can still read while a holds the lease
    assert_eq!(b.tree("TextEdit").unwrap().find_by_id("0.1").unwrap().value.as_deref(), Some("from a"));

    a.release("TextEdit").unwrap();
    b.act("TextEdit", &append("0.1", " + b")).unwrap();
    assert_eq!(a.tree("TextEdit").unwrap().find_by_id("0.1").unwrap().value.as_deref(), Some("from a + b"));
}

#[test]
fn a_dropped_connection_frees_its_leases() {
    let d = Daemon::start("drop", Policy::deny(vec![]));
    let mut b = Client::connect_named(&d.path, "b").unwrap();
    {
        let mut a = Client::connect_named(&d.path, "a").unwrap();
        a.lease("TextEdit", None).unwrap();
        assert_eq!(b.lease("TextEdit", None).unwrap_err(), ErrorCode::Locked);
    } // a's socket closes here, as if the agent crashed
    eventually(|| b.lease("TextEdit", None).ok());
}

#[test]
fn per_session_policy_narrows_the_daemon() {
    let d = Daemon::start("narrow", Policy::deny(vec!["Mail".into()]));
    let only = ["Notes".to_string()];
    let mut c = Client::connect_with(&d.path, "narrow", Some(&only), &[]).unwrap();
    assert_eq!(c.tree("TextEdit").unwrap_err(), ErrorCode::PolicyBlocked);
    let mut wide = Client::connect_with(&d.path, "wide", Some(&["Mail".to_string(), "TextEdit".to_string()]), &[]).unwrap();
    assert_eq!(wide.tree("Mail").unwrap_err(), ErrorCode::PolicyBlocked); // the daemon still wins
    assert!(wide.tree("TextEdit").is_ok());
}

#[test]
fn errors_keep_their_code_across_the_wire() {
    let d = Daemon::start("errs", Policy::deny(vec!["Mail".into()]));
    let mut c = Client::connect(&d.path).unwrap();
    assert_eq!(c.tree("Mail").unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(c.tree("Nope").unwrap_err(), ErrorCode::NotFound);
    assert_eq!(c.act("TextEdit", &append("9.9", "x")).unwrap_err(), ErrorCode::NotFound);
    assert_eq!(c.metrics().unwrap().policy_blocks, 1);
}

#[test]
fn raw_requests_need_a_session_and_garbage_does_not_kill_the_connection() {
    let d = Daemon::start("raw", Policy::deny(vec![]));
    let s = Stream::connect(&d.path).unwrap();
    let mut w = s.try_clone().unwrap();
    let mut r = BufReader::new(s);
    let mut line = String::new();

    writeln!(w, "this is not json").unwrap();
    r.read_line(&mut line).unwrap();
    assert!(line.contains("-32700"), "{line}");

    line.clear();
    writeln!(w, r#"{{"jsonrpc":"2.0","id":7,"method":"metrics"}}"#).unwrap();
    r.read_line(&mut line).unwrap();
    assert!(line.contains(r#""id":7"#) && line.contains("no_session"), "{line}");

    line.clear();
    writeln!(w, r#"{{"jsonrpc":"2.0","id":8,"method":"session.open","params":{{"name":"raw"}}}}"#).unwrap();
    writeln!(w, r#"{{"jsonrpc":"2.0","id":9,"method":"metrics"}}"#).unwrap();
    r.read_line(&mut line).unwrap();
    assert!(line.contains("session"), "{line}");
    line.clear();
    r.read_line(&mut line).unwrap();
    assert!(line.contains(r#""id":9"#) && line.contains("result"), "{line}");
}

#[test]
fn oversize_request_is_rejected() {
    let d = Daemon::start("big", Policy::deny(vec![]));
    let s = Stream::connect(&d.path).unwrap();
    let mut w = s.try_clone().unwrap();
    let mut r = BufReader::new(s);
    let big = "x".repeat((1 << 20) + 10);
    let _ = writeln!(w, "{big}");
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    assert!(line.contains("request too large"), "{line}");
}

#[test]
fn bind_refuses_live_daemon_and_non_sockets_but_replaces_stale() {
    let d = Daemon::start("bind", Policy::deny(vec![]));
    let e = bind(&d.path).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse);

    let file = std::env::temp_dir().join(format!("dh-notsock-{}", std::process::id()));
    std::fs::write(&file, "x").unwrap();
    assert!(bind(&file).is_err());
    assert!(file.exists(), "must not delete a non-socket");
    std::fs::remove_file(&file).unwrap();

    let stale = std::env::temp_dir().join(format!("dh-stale-{}.sock", std::process::id()));
    let stale_listener = bind(&stale).unwrap();
    drop(stale_listener); // crash: the socket file stays, nothing is listening
    assert!(stale.exists());
    let l = bind(&stale).unwrap();
    drop(l);
    let _ = std::fs::remove_file(&stale);
}

#[test]
fn connecting_to_nothing_is_unavailable() {
    let p = std::env::temp_dir().join("dh-nobody-home.sock");
    assert_eq!(Client::connect(&p).err(), Some(ErrorCode::Unavailable));
}

fn tmp_log(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("dh-audit-{name}-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&p);
    p
}

fn events(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path).unwrap().lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["event"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn the_audit_log_survives_a_daemon_restart() {
    let log = tmp_log("restart");
    {
        let d = Daemon::start_with("audit1", Policy::deny(vec![]), Box::new(FileLog::open(&log).unwrap()));
        let mut c = Client::connect_named(&d.path, "first-run").unwrap();
        c.act("TextEdit", &append("0.1", "secret-text-123")).unwrap();
        drop(c);
        eventually(|| events(&log).contains(&"session.close".to_string()).then_some(()));
    } // daemon stops

    let before = verify_audit(&log).unwrap();
    assert!(before >= 5, "expected open, lease, request, act, close; got {before}");

    {
        let d = Daemon::start_with("audit2", Policy::deny(vec![]), Box::new(FileLog::open(&log).unwrap()));
        let mut c = Client::connect_named(&d.path, "second-run").unwrap();
        c.tree("TextEdit").unwrap();
        drop(c);
        eventually(|| (verify_audit(&log).unwrap() > before + 2).then_some(()));
    }

    // one unbroken sequence across both runs, and the text itself was never written down
    let n = verify_audit(&log).unwrap();
    assert!(n > before);
    let raw = std::fs::read_to_string(&log).unwrap();
    assert!(raw.contains("first-run") && raw.contains("second-run"));
    assert!(!raw.contains("secret-text-123"));
    assert!(raw.contains("append_text 0.1 (15 chars)"));
    let _ = std::fs::remove_file(&log);
}

#[test]
fn a_damaged_audit_log_is_refused_not_extended() {
    let log = tmp_log("damaged");
    {
        let mut f = FileLog::open(&log).unwrap();
        use deskhand_core::{AuditSink, NewEntry};
        for i in 0..3 {
            f.append(NewEntry { ts_ms: i, session: "s".into(), event: "e".into(), app: None, detail: None, result: "ok".into() }).unwrap();
        }
    }
    assert_eq!(verify_audit(&log).unwrap(), 3);

    // delete the middle line: a gap in seq
    let kept: Vec<String> = std::fs::read_to_string(&log).unwrap().lines().enumerate()
        .filter(|(i, _)| *i != 1).map(|(_, l)| l.to_string()).collect();
    std::fs::write(&log, kept.join("\n") + "\n").unwrap();
    assert!(verify_audit(&log).unwrap_err().contains("expected seq 2"));
    assert!(FileLog::open(&log).is_err());

    // garbage line
    std::fs::write(&log, "not json\n").unwrap();
    assert!(FileLog::open(&log).is_err());
    let _ = std::fs::remove_file(&log);
}

#[test]
fn a_record_cut_short_by_a_crash_is_dropped_but_other_damage_is_still_refused() {
    use deskhand_core::{AuditSink, NewEntry};
    let log = tmp_log("torn");
    let entry = |i| NewEntry { ts_ms: i, session: "s".into(), event: "act.request".into(), app: None, detail: None, result: "ok".into() };
    {
        let mut f = FileLog::open(&log).unwrap();
        for i in 0..3 { f.append(entry(i)).unwrap(); }
    }
    // the process died halfway through writing record 4
    let mut text = std::fs::read_to_string(&log).unwrap();
    text.push_str("{\"seq\":4,\"ts_ms\":9,\"sess");
    std::fs::write(&log, &text).unwrap();
    let mut f = FileLog::open(&log).expect("a torn last record must not stop the daemon");
    assert_eq!(f.append(entry(10)).unwrap(), 4, "numbering continues from the last complete record");
    drop(f);
    assert_eq!(verify_audit(&log).unwrap(), 4);

    // garbage with no newline is not a crash artifact: refused, and left alone
    std::fs::write(&log, "not json").unwrap();
    assert!(FileLog::open(&log).is_err());
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "not json");
    // a damaged record in the middle is refused even if the file also ends torn
    std::fs::write(&log, "garbage\n{\"seq\":2,\"ts").unwrap();
    assert!(FileLog::open(&log).is_err());
    let _ = std::fs::remove_file(&log);
}

#[test]
fn the_audit_file_is_private() {
    let log = tmp_log("perm");
    let _f = FileLog::open(&log).unwrap();
    assert!(is_owner_only(&log), "the audit log must be readable only by its owner");
    let _ = std::fs::remove_file(&log);
}

const WAIT: Duration = Duration::from_secs(2);

#[test]
fn a_subscriber_hears_about_another_clients_change_without_polling() {
    let d = Daemon::start("events", Policy::deny(vec![]));
    let mut watcher = Client::connect_named(&d.path, "watcher").unwrap();
    let mut actor = Client::connect_named(&d.path, "actor").unwrap();
    let sub = watcher.subscribe("TextEdit", Some(&[EventKind::ValueChanged])).unwrap();

    let t0 = Instant::now();
    actor.act("TextEdit", &append("0.1", "hello")).unwrap();
    let ev = watcher.next_event(WAIT).expect("an event");
    let latency = t0.elapsed();

    assert_eq!(ev.subscription, sub);
    assert_eq!(ev.event.kind, EventKind::ValueChanged);
    assert_eq!(ev.event.id.as_deref(), Some("0.1"));
    assert_eq!(ev.event.value.as_deref(), Some("hello"));
    assert!(latency < Duration::from_millis(500), "took {latency:?}");
    // the actor did not subscribe, so it hears nothing
    assert!(actor.next_event(Duration::from_millis(100)).is_none());
}

#[test]
fn a_burst_within_capacity_loses_nothing_and_stays_in_order() {
    let d = Daemon::start("burst", Policy::deny(vec![]));
    let mut c = Client::connect(&d.path).unwrap();
    c.subscribe("TextEdit", None).unwrap();
    for i in 0..500 {
        d.bus.emit(Event::new("TextEdit", EventKind::ValueChanged).with_value(i.to_string()));
    }
    let mut got = vec![];
    while got.len() < 500 {
        let e = c.next_event(WAIT).expect("event");
        assert_ne!(e.event.kind, EventKind::Overflow, "no loss expected below capacity");
        got.push(e.event.value.unwrap().parse::<u32>().unwrap());
    }
    assert_eq!(got, (0..500).collect::<Vec<_>>());
}

#[test]
fn an_overloaded_subscriber_is_told_exactly_how_much_it_missed() {
    let d = Daemon::start("overload", Policy::deny(vec![]));
    let mut c = Client::connect(&d.path).unwrap();
    c.subscribe("TextEdit", None).unwrap();
    let total = 20_000u64;
    for i in 0..total {
        d.bus.emit(Event::new("TextEdit", EventKind::ValueChanged).with_value(i.to_string()));
    }
    // drain until quiet; every event is either delivered or counted in an overflow marker
    let (mut delivered, mut dropped) = (0u64, 0u64);
    let mut last: Option<u64> = None;
    while let Some(e) = c.next_event(Duration::from_millis(500)) {
        match e.event.kind {
            EventKind::Overflow => dropped += e.event.dropped.unwrap(),
            _ => {
                delivered += 1;
                let v: u64 = e.event.value.unwrap().parse().unwrap();
                assert!(last.is_none_or(|l| v > l), "order must be preserved");
                last = Some(v);
            }
        }
    }
    assert_eq!(delivered + dropped, total, "delivered {delivered} + dropped {dropped}");
}

#[test]
fn unsubscribing_and_disconnecting_stop_delivery() {
    let d = Daemon::start("unsub", Policy::deny(vec![]));
    let mut c = Client::connect(&d.path).unwrap();
    let s = c.subscribe("TextEdit", None).unwrap();
    assert_eq!(d.bus.subscriber_count(), 1);
    c.unsubscribe(&s).unwrap();
    assert_eq!(d.bus.subscriber_count(), 0);
    assert_eq!(c.unsubscribe(&s).unwrap_err(), ErrorCode::NotFound);

    c.subscribe("TextEdit", None).unwrap();
    assert_eq!(d.bus.subscriber_count(), 1);
    drop(c);
    eventually(|| (d.bus.subscriber_count() == 0).then_some(()));
}

#[test]
fn subscribing_obeys_policy_and_responses_still_work_amid_events() {
    let d = Daemon::start("subpol", Policy::deny(vec!["Mail".into()]));
    let mut c = Client::connect(&d.path).unwrap();
    assert_eq!(c.subscribe("Mail", None).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(c.subscribe("Nope", None).unwrap_err(), ErrorCode::NotFound);

    c.subscribe("TextEdit", None).unwrap();
    for i in 0..200 {
        d.bus.emit(Event::new("TextEdit", EventKind::TitleChanged).with_title(i.to_string()));
    }
    // calls made while events are streaming still get their own responses
    for _ in 0..20 {
        assert_eq!(c.tree("TextEdit").unwrap().role, "AXApplication");
    }
}

/// A scripted daemon: answers hello, session.open and tree. If `hang_up_after_trees` is set it closes
/// the connection, without answering, when the next request after that many trees arrives.
// ---- zoom and quit_app ----
#[test]
fn zoom_quit_and_the_richer_list_work_through_the_daemon() {
    use deskhand_core::AppInfo;
    let info = AppInfo::named("TextEdit").with_bundle_id("com.apple.TextEdit").with_pid(412).with_windows(1);
    let d = Daemon::start_platform("zoomquit", Policy::deny(vec![]), Box::new(MemoryLog::new()), FakePlatform::new("TextEdit").with_info(info.clone()));
    let mut c = Client::connect(&d.path).unwrap();
    assert_eq!(c.app_infos().unwrap(), vec![info]);
    assert_eq!(c.apps().unwrap(), ["TextEdit"], "the plain list is what it was");
    // a zoom is a picture of just the rectangle, geometry included; a bad rectangle is invalid_input with the reason
    let zoom = |x: f64, w: f64| Capability::Zoom { app: "TextEdit".into(), x, y: 10.0, w, h: 40.0, max_side: None };
    match c.capability(&zoom(100.0, 200.0)).unwrap() {
        CapResult::Image(i) => assert_eq!((i.origin_x, i.origin_y, i.width_pt, i.height_pt, i.scale), (110.0, 30.0, 200.0, 40.0, 2.0)),
        other => panic!("{other:?}"),
    }
    assert_eq!(c.capability(&zoom(-1.0, 200.0)).unwrap_err(), ErrorCode::InvalidInput);
    assert!(c.error_detail().unwrap().starts_with("zoom:"));
    assert_eq!(c.capability(&zoom(350.0, 200.0)).unwrap_err(), ErrorCode::InvalidInput);
    // a quit takes the lease like any action, is planned without being asked, and is read back
    let p = c.plan("TextEdit", &Action::Quit).unwrap();
    assert_eq!(p.verdict, PlanVerdict::Would);
    let mut other = Client::connect(&d.path).unwrap();
    let o = c.act("TextEdit", &Action::Quit).unwrap();
    assert!(o.verified && o.summary.contains("quit"), "{o:?}");
    assert!(c.apps().unwrap().is_empty() && other.app_infos().unwrap().is_empty());
}

#[test]
fn a_protected_app_is_refused_through_the_daemon_with_the_reason_and_a_stopped_one_is_stopped() {
    let d = Daemon::start_platform("quitprot", Policy::deny(vec![]), Box::new(MemoryLog::new()), FakePlatform::new("TextEdit").with_quit_protected("that app is running this agent"));
    let mut c = Client::connect(&d.path).unwrap();
    assert_eq!(c.act("TextEdit", &Action::Quit).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(c.error_detail().unwrap().contains("never quits itself"));
    assert_eq!(c.plan("TextEdit", &Action::Quit).unwrap().code.as_deref(), Some("policy_blocked"));
    // a client says which process it is when it connects, so the app that runs *it* is protected even though the
    // daemon runs somewhere else (here the "app" is protected for this very test process)
    let d = Daemon::start_platform("quithost", Policy::deny(vec![]), Box::new(MemoryLog::new()), FakePlatform::new("TextEdit").with_quit_protected_host(std::process::id()));
    let mut c = Client::connect(&d.path).unwrap();
    assert_eq!(c.act("TextEdit", &Action::Quit).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(c.error_detail().unwrap().contains("never quits itself"));
    // a session whose own policy blocks the app cannot quit it either
    let d = Daemon::start("quitsess", Policy::deny(vec![]));
    let mut narrow = Client::connect_with(&d.path, "n", None, &["TextEdit".to_string()]).unwrap();
    assert_eq!(narrow.act("TextEdit", &Action::Quit).unwrap_err(), ErrorCode::PolicyBlocked);
}

#[cfg(target_os = "macos")]
/// One line out, one line in, on a raw stream (so a client can leave out or lie about what the library client says).
fn raw_call(s: &mut Stream, reader: &mut BufReader<Stream>, id: u32, method: &str, params: serde_json::Value) -> serde_json::Value {
    writeln!(s, "{}", serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

#[cfg(target_os = "macos")]
#[test]
fn the_kernel_names_the_process_on_the_other_end_of_a_socket() {
    let (a, b) = Stream::pair().unwrap();
    assert_eq!((a.peer_pid(), b.peer_pid()), (Some(std::process::id()), Some(std::process::id())), "both ends are this process");
}

/// A client that sends no pid, or a false one, is still protected by the one the kernel gives (macOS), and a false
/// one adds protection instead of taking any away. The session's audit record says which pids were used.
#[cfg(target_os = "macos")]
#[test]
fn the_app_that_runs_a_client_is_protected_by_the_kernels_pid_not_by_the_clients_word() {
    for (what, claim) in [("no claim", serde_json::json!({})), ("a lie", serde_json::json!({"pid": 1})), ("the truth", serde_json::json!({"pid": std::process::id()}))] {
        let log = MemoryLog::new();
        let d = Daemon::start_platform(&format!("peer{}", what.len()), Policy::deny(vec![]), Box::new(log.clone()), FakePlatform::new("TextEdit").with_quit_protected_host(std::process::id()));
        let mut s = Stream::connect(&d.path).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        raw_call(&mut s, &mut r, 1, "hello", serde_json::json!({"protocol_version": "0.12.0"}));
        let mut params = serde_json::json!({"name": "raw"});
        params.as_object_mut().unwrap().extend(claim.as_object().unwrap().clone());
        assert!(raw_call(&mut s, &mut r, 2, "session.open", params)["result"]["session"].is_string(), "{what}");
        raw_call(&mut s, &mut r, 3, "lease.acquire", serde_json::json!({"app": "TextEdit"}));
        let reply = raw_call(&mut s, &mut r, 4, "act", serde_json::json!({"app": "TextEdit", "action": {"type": "quit"}}));
        assert_eq!(reply["error"]["data"]["code"], "policy_blocked", "{what}: {reply}");
        let open = log.records().into_iter().find(|x| x.event == "session.open").and_then(|x| x.detail).unwrap();
        assert!(open.contains(&format!("peer_pid={}", std::process::id())), "{what}: {open}");
        assert_eq!(open.contains("claimed_pid=1 (differs"), what == "a lie", "{what}: {open}");
    }
}

#[test]
fn a_client_of_an_older_daemon_gets_names_when_there_is_no_app_infos() {
    let path = std::env::temp_dir().join(format!("dh-oldapps-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = bind(&path).unwrap();
    let daemon = std::thread::spawn(move || {
        let stream = listener.accept().unwrap();
        let mut out = stream.try_clone().unwrap();
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            let req: serde_json::Value = serde_json::from_str(&line).unwrap();
            let reply = match req["method"].as_str().unwrap() {
                "hello" => serde_json::json!({"jsonrpc": "2.0", "id": req["id"], "result": {}}),
                "session.open" => serde_json::json!({"jsonrpc": "2.0", "id": req["id"], "result": {"session": "s0"}}),
                "apps" => serde_json::json!({"jsonrpc": "2.0", "id": req["id"], "result": ["Notes", "TextEdit"]}),
                m => serde_json::json!({"jsonrpc": "2.0", "id": req["id"], "error": {"code": -32601, "message": format!("unknown method {m}")}}),
            };
            writeln!(out, "{reply}").unwrap();
        }
    });
    let mut c = Client::connect(&path).unwrap();
    assert_eq!(c.app_infos().unwrap(), vec![deskhand_core::AppInfo::named("Notes"), deskhand_core::AppInfo::named("TextEdit")]);
    drop(c);
    daemon.join().unwrap();
    let _ = std::fs::remove_file(&path);
}
// ---- end zoom and quit_app ----

fn scripted_daemon(path: &Path, connections: usize, hang_up_after_trees: Option<usize>) -> std::thread::JoinHandle<()> {
    let listener = bind(path).unwrap();
    std::thread::spawn(move || {
        for n in 0..connections {
            let stream = listener.accept().unwrap();
            let mut out = stream.try_clone().unwrap();
            let mut trees = 0;
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                let result = match req["method"].as_str().unwrap() {
                    "session.open" => serde_json::json!({"session": format!("s{n}")}),
                    "act" => serde_json::json!({"summary": "ok", "verified": true, "elapsed_ms": 0, "focus_stolen": false}),
                    "tree" => {
                        if hang_up_after_trees.is_some_and(|k| trees >= k) && n == 0 { break; } // no answer: gone
                        trees += 1;
                        serde_json::json!({"id": "", "role": "AXApplication"})
                    }
                    _ => serde_json::json!({}),
                };
                writeln!(out, "{}", serde_json::json!({"jsonrpc": "2.0", "id": req["id"], "result": result})).unwrap();
            }
        }
    })
}

#[test]
fn client_connects_again_after_the_connection_is_lost() {
    let path = std::env::temp_dir().join(format!("dh-reconn-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let daemon = scripted_daemon(&path, 2, Some(1));
    let mut c = Client::connect(&path).unwrap();
    assert!(c.tree("TextEdit").is_ok());
    // the daemon hangs up while handling this request: whether it was handled is unknown, and we say so
    assert_eq!(c.tree("TextEdit").unwrap_err(), ErrorCode::Unavailable);
    // the next call opens a new connection and session by itself
    // the new session has read nothing: an id from before the break must not be acted on blindly
    assert_eq!(c.act("TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::NotFound);
    assert!(c.tree("TextEdit").is_ok(), "reconnected");
    assert!(c.act("TextEdit", &append("0.1", "x")).is_ok(), "after a fresh read it may act again");
    drop(c);
    daemon.join().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_client_told_not_to_reconnect_says_the_session_is_gone_and_never_opens_another() {
    let path = std::env::temp_dir().join(format!("dh-noreconn-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    // a second connection is on offer: the default client would take it (see the test above)
    let _daemon = scripted_daemon(&path, 2, Some(1));
    let mut c = Client::connect(&path).unwrap().without_reconnect();
    assert!(!c.session_was_reset());
    assert!(c.tree("TextEdit").is_ok());
    assert_eq!(c.tree("TextEdit").unwrap_err(), ErrorCode::Unavailable); // the daemon hung up
    assert!(c.session_was_reset(), "asked before the next call, so nothing is sent into a new session");
    for _ in 0..2 {
        assert_eq!(c.act("TextEdit", &Action::Key("Tab".into())).unwrap_err(), ErrorCode::Unavailable, "no new session, so the key was not sent anywhere");
        assert_eq!(c.tree("TextEdit").unwrap_err(), ErrorCode::Unavailable);
    }
    drop(c);
    let _ = std::fs::remove_file(&path); // the scripted daemon is still waiting for a second client: it never got one
}

#[test]
fn after_a_reconnect_only_an_action_that_names_an_element_needs_a_fresh_read() {
    use deskhand_core::{Button, Pointer, Spot};
    let path = std::env::temp_dir().join(format!("dh-reconn2-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let daemon = scripted_daemon(&path, 2, Some(1));
    let mut c = Client::connect(&path).unwrap();
    assert!(c.tree("TextEdit").is_ok());
    assert_eq!(c.tree("TextEdit").unwrap_err(), ErrorCode::Unavailable); // the daemon is gone; the next call reconnects
    // ids are positions in a read this session never made: refused, as before
    let el = |id: &str| Spot::Element(ElementId(id.into()));
    for a in [
        Action::Click(ElementId("0.0".into())), append("0.1", "x"), Action::SetValue(ElementId("0.1".into()), "x".into()),
        Action::Perform(ElementId("0.1".into()), deskhand_core::Verb::Focus),
        Action::Pointer(Pointer::Click { at: el("0.0"), button: Button::Left, count: 1 }),
        Action::Pointer(Pointer::Drag { from: Spot::Point { x: 1, y: 1 }, to: el("0.0") }),
        Action::Window { id: "0".into(), title: None, op: deskhand_core::WindowOp::Close }, // wave3/windows: a window id is a position too
    ] {
        assert_eq!(c.act("TextEdit", &a).unwrap_err(), ErrorCode::NotFound, "{a:?}");
    }
    // everything that names no element has no stale id to go wrong, and must not be held up by a read it does not need
    for a in [
        Action::Launch { activate: false }, Action::Activate, Action::TypeText("x".into()), Action::Key("Return".into()),
        Action::Menu { path: vec!["File".into(), "Save".into()] }, Action::Undo,
        Action::Pointer(Pointer::Click { at: Spot::Point { x: 5, y: 5 }, button: Button::Left, count: 1 }),
    ] {
        assert!(c.act("TextEdit", &a).is_ok(), "{a:?} needs no read of the app first");
    }
    drop(c);
    daemon.join().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_call_with_no_answer_is_a_timeout_not_an_unavailable_daemon() {
    assert_eq!(ErrorCode::from_code("timeout"), Some(ErrorCode::Timeout));
    assert_eq!(ErrorCode::Timeout.as_str(), "timeout");
}

#[test]
fn connections_past_the_cap_are_turned_away_and_the_slot_frees_when_one_closes() {
    let d = Daemon::start("cap", Policy::deny(vec![]));
    // 64 idle connections that never open a session fill the cap
    let held: Vec<Stream> = (0..64).map(|_| Stream::connect(&d.path).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(300)); // let the server accept them all
    // one more is accepted by the OS but hung up on, so a client cannot finish connecting
    assert!(Client::connect(&d.path).is_err(), "65th connection must not be served");
    drop(held);
    eventually(|| Client::connect(&d.path).ok());
}

#[test]
fn a_client_sees_stopped_and_rate_limited_with_their_detail_and_can_resume() {
    let path = std::env::temp_dir().join(format!("dh-trust-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = bind(&path).unwrap();
    let engine = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]))
        .with_budgets(deskhand_core::Budgets { actions_per_minute: Some(2), ..Default::default() });
    let hub = Arc::new(Mutex::new(Hub::new(engine, Box::new(SystemClock), Box::new(MemoryLog::new()))));
    let stop = Arc::new(AtomicBool::new(false));
    let (h2, s2) = (Arc::clone(&hub), Arc::clone(&stop));
    let handle = std::thread::spawn(move || { serve(listener, h2, s2).unwrap(); });
    let mut c = Client::connect(&path).unwrap();

    c.act("TextEdit", &append("0.1", "a")).unwrap();
    // the person presses Escape twice
    hub.lock().unwrap().platform().press_escape_twice();
    assert_eq!(c.act("TextEdit", &append("0.1", "b")).unwrap_err(), ErrorCode::Stopped);
    assert_eq!(c.error_detail(), None, "a stop has nothing to add");
    assert!(c.tree("TextEdit").is_ok(), "reads still work");
    // an agent's connection (it has a session) cannot lift the stop; the person's (no session) can
    assert_eq!(c.resume().unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(c.act("TextEdit", &append("0.1", "b")).unwrap_err(), ErrorCode::Stopped);
    Client::connect_bare(&path).unwrap().resume().unwrap();
    c.act("TextEdit", &append("0.1", "c")).unwrap();
    // two actions a minute: the third is over
    assert_eq!(c.act("TextEdit", &append("0.1", "d")).unwrap_err(), ErrorCode::RateLimited);
    let why = c.error_detail().expect("a retry hint");
    assert!(why.contains("2 actions per minute") && why.contains("retry after"), "{why}");
    assert_eq!(c.error_detail(), None, "told once");
    // the next, unrelated failure does not inherit it
    assert_eq!(c.tree("Nope").unwrap_err(), ErrorCode::NotFound);
    assert_eq!(c.error_detail(), None);

    drop(c);
    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_client_reads_numbered_trees_and_only_the_changes_over_the_socket() {
    use deskhand_core::{Base, Node, TreeRead};
    let rows: Vec<Node> = (0..30).map(|i| Node::new("", "AXTextField").with_title(format!("Field number {i}")).with_value(format!("v{i}"))).collect();
    let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title("Form").with_children(rows)]);
    t.assign_ids();
    let path = std::env::temp_dir().join(format!("dh-delta-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = bind(&path).unwrap();
    let hub = Hub::new(Engine::new(FakePlatform::with_tree("TextEdit", t), Policy::deny(vec![])), Box::new(SystemClock), Box::new(MemoryLog::new()));
    let hub = Arc::new(Mutex::new(hub));
    let stop = Arc::new(AtomicBool::new(false));
    let (h2, s2) = (Arc::clone(&hub), Arc::clone(&stop));
    let handle = std::thread::spawn(move || { serve(listener, h2, s2).unwrap(); });

    let mut c = Client::connect(&path).unwrap();
    let TreeRead::Full { version, tree } = c.tree_read("TextEdit", false, None).unwrap() else { panic!("a full read") };
    assert_eq!(version, Some(1));
    assert_eq!(tree.count(), 32);
    c.act("TextEdit", &Action::SetValue(ElementId("0.5".into()), "edited".into())).unwrap();
    let TreeRead::Delta { version, base, delta } = c.tree_read("TextEdit", false, Some(Base::Version(1))).unwrap() else { panic!("a delta") };
    assert_eq!((version, base), (2, 1));
    assert_eq!(delta.changed.len(), 1);
    assert_eq!(delta.changed[0].value.as_deref(), Some("edited"));
    // a second client has its own numbers: it was never given version 1
    let mut other = Client::connect(&path).unwrap();
    assert!(matches!(other.tree_read("TextEdit", false, Some(Base::Version(1))).unwrap(), TreeRead::Full { version: Some(1), .. }));
    assert!(matches!(c.tree_read("TextEdit", false, Some(Base::Latest)).unwrap(), TreeRead::Delta { base: 2, .. }));
    // and a plain `tree` is as it always was
    assert_eq!(c.tree("TextEdit").unwrap().count(), 32);

    drop((c, other));
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn an_older_daemon_that_sends_the_bare_tree_gives_a_full_read_without_a_number() {
    use deskhand_core::{Base, TreeRead};
    let path = std::env::temp_dir().join(format!("dh-olddelta-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let daemon = scripted_daemon(&path, 1, None); // answers `tree` with a bare node whatever the params
    let mut c = Client::connect(&path).unwrap();
    assert_eq!(c.tree_read("TextEdit", true, Some(Base::Version(3))).unwrap(), TreeRead::Full { version: None, tree: deskhand_core::Node::new("", "AXApplication") });
    drop(c);
    daemon.join().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_client_settles_after_an_action_over_the_socket_and_ignores_a_ticking_source() {
    use deskhand_core::{SettleConfig, SettleEnd};
    let d = Daemon::start("settle", Policy::deny(vec![]));
    let mut c = Client::connect(&d.path).unwrap();
    let bus = d.bus.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let s = Arc::clone(&stop);
    // a clock: the same source firing every 5 ms, before and after the action. The baseline window is half the
    // quiet period (at most 100 ms), and a loaded CI runner can starve the ticker thread for tens of ms, so the
    // quiet period is long enough (200 ms -> a 100 ms baseline) for the clock to be heard in it.
    let ticker = std::thread::spawn(move || {
        while !s.load(Ordering::Relaxed) {
            bus.emit(Event::new("TextEdit", EventKind::ValueChanged).with_id("0.9"));
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    std::thread::sleep(Duration::from_millis(30));
    let t0 = Instant::now();
    let (o, r) = c.act_settled("TextEdit", &append("0.1", "hello"), &SettleConfig::quiet(200)).unwrap();
    stop.store(true, Ordering::Relaxed);
    ticker.join().unwrap();
    assert!(o.verified);
    assert_eq!(r.end, SettleEnd::Quiet, "{r:?}");
    assert!(r.events >= 1, "the append's own change counted: {r:?}");
    assert!(r.ignored >= 1 && r.noisy_sources == 1, "{r:?}");
    assert!(t0.elapsed() < Duration::from_millis(2000));
    eventually(|| (d.bus.subscriber_count() == 0).then_some(())); // the settle's subscription was closed
    // an action that fails reports its error and also closes the subscription
    assert_eq!(c.act_settled("TextEdit", &append("9.9", "x"), &SettleConfig::quiet(60)).err(), Some(ErrorCode::NotFound));
    eventually(|| (d.bus.subscriber_count() == 0).then_some(()));
    // off: no subscription, no wait
    let (_, r) = c.act_settled("TextEdit", &append("0.1", "!"), &SettleConfig::off()).unwrap();
    assert_eq!(r.end, SettleEnd::Off);
    assert_eq!(c.settle("TextEdit", &SettleConfig::quiet(30)).unwrap().end, SettleEnd::Quiet);
}

#[test]
fn a_client_does_not_wait_where_the_daemon_refuses_the_subscription() {
    use deskhand_core::{SettleConfig, SettleEnd};
    let d = Daemon::start("settle-blocked", Policy::deny(vec!["TextEdit".into()]));
    let mut c = Client::connect(&d.path).unwrap();
    let t0 = Instant::now();
    assert_eq!(c.act_settled("TextEdit", &append("0.1", "x"), &SettleConfig::quiet(1000)).err(), Some(ErrorCode::PolicyBlocked));
    assert!(t0.elapsed() < Duration::from_millis(900));
    assert_eq!(c.settle("TextEdit", &SettleConfig::quiet(30)).unwrap().end, SettleEnd::Unsupported);
}

#[test]
fn an_approval_id_is_for_one_call_even_when_the_call_never_reaches_the_daemon() {
    // the call that carried it was refused for a lease held by another session: the id must not ride on the next call
    let ask = deskhand_core::AskRules { apps: vec!["TextEdit".into()], ..Default::default() };
    let d = Daemon::start("apprid", Policy::deny(vec![]).with_ask(ask));
    let mut approver = Client::connect_bare(&d.path).unwrap();
    approver.approvals_list(None, false, "test").unwrap(); // someone to ask
    let mut holder = Client::connect_named(&d.path, "holder").unwrap();
    holder.lease("TextEdit", Some(30_000)).unwrap();
    let mut c = Client::connect_named(&d.path, "second").unwrap();
    c.set_approval_id(Some("ap-1-000000".into()));
    assert_eq!(c.act("TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::Locked);
    holder.release("TextEdit").unwrap();
    // had the id stuck, this would be refused as "not one of this session's requests" (approval_denied)
    assert_eq!(c.act("TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::ApprovalRequired, "the id was dropped with the call that carried it");
}

/// A tab operation that changes the browser needs the lease, and an agent has no tool to take one: the client takes it on
/// first use, as it does for an action. (Found in a real Zen: `browser_open_tab` as the first call answered `no_lease`.)
#[test]
fn a_browser_write_takes_the_lease_it_needs_and_a_read_does_not() {
    let d = Daemon::start("brlease", Policy::deny(vec![]));
    let mut c = Client::connect_named(&d.path, "agent").unwrap();
    let open = Capability::Browser { app: "TextEdit".into(), op: deskhand_core::BrowserOp::OpenTab { url: "https://example.org/".into() } };
    // the fake has no tabs, so the answer is `unsupported`: not `no_lease`, which is what a missing lease says
    assert_eq!(c.capability(&open).unwrap_err(), ErrorCode::Unsupported);
    // the lease is held now, so another session is refused it
    let mut other = Client::connect_named(&d.path, "other").unwrap();
    assert_eq!(other.act("TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::Locked);
    // a read of the tabs takes no lease
    let d2 = Daemon::start("brlease2", Policy::deny(vec![]));
    let mut c2 = Client::connect_named(&d2.path, "agent").unwrap();
    assert_eq!(c2.capability(&Capability::Browser { app: "TextEdit".into(), op: deskhand_core::BrowserOp::Tabs }).unwrap_err(), ErrorCode::Unsupported);
    let mut other2 = Client::connect_named(&d2.path, "other").unwrap();
    assert!(other2.act("TextEdit", &append("0.1", "x")).is_ok(), "a read left the app free");
}

// ---- R7.6: window-level leases and handoff, over a real socket, fake backend ----
/// One line out and one in on a raw stream: what a peer that knows nothing of window leases sends.
fn wire(s: &mut Stream, reader: &mut BufReader<Stream>, id: u32, method: &str, params: serde_json::Value) -> serde_json::Value {
    writeln!(s, "{}", serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

fn two_window_app() -> FakePlatform {
    use deskhand_core::{FakeWindow, Node};
    let window = |n: u32, title: &str| Node::new(n.to_string(), "AXWindow").with_title(title).with_children(vec![
        Node::new(format!("{n}.0"), "AXButton").with_title("Close"),
        Node::new(format!("{n}.1"), "AXTextArea").with_value(""),
    ]);
    let tree = Node::new("", "AXApplication").with_title("TextEdit").with_children(vec![window(0, "Notes"), window(1, "Report")]);
    FakePlatform::with_tree("TextEdit", tree).with_windows(vec![FakeWindow::new("Notes").at(0, 25, 500, 400), FakeWindow::new("Report").at(600, 25, 500, 400).main()])
}

#[test]
fn two_clients_work_on_two_windows_of_one_app_and_a_person_takes_one_back() {
    let d = Daemon::start_platform("winlease", Policy::deny(vec![]), Box::new(MemoryLog::new()), two_window_app());
    let mut a = Client::connect_named(&d.path, "agent-a").unwrap();
    let mut b = Client::connect_named(&d.path, "agent-b").unwrap();
    let list = |c: &mut Client| match c.capability(&Capability::Windows { app: "TextEdit".into() }) { Ok(CapResult::Windows { windows }) => windows, other => panic!("{other:?}") };
    let ws = list(&mut a);
    assert_eq!(ws.iter().map(|w| w.title.as_str()).collect::<Vec<_>>(), ["Notes", "Report"]);

    let g = a.lease_window("TextEdit", &ws[0].id, None).unwrap();
    assert_eq!(g.window.map(|w| w.title), Some("Notes".to_string()));
    b.lease_window("TextEdit", &ws[1].id, None).unwrap();
    // each works in its own window, with no app lease taken by either
    a.act("TextEdit", &append("0.1", "from a")).unwrap();
    b.act("TextEdit", &append("1.1", "from b")).unwrap();
    // an action outside a client's window is refused, and the client does not quietly take the app instead
    assert_eq!(a.act("TextEdit", &append("1.1", "x")).unwrap_err(), ErrorCode::NoLease);
    assert!(Api::error_detail(&mut a).unwrap_or_default().contains("agent-b"));
    // the same window twice is a conflict, with the holder named
    assert_eq!(a.lease_window("TextEdit", &ws[1].id, None).unwrap_err(), ErrorCode::Locked);
    assert!(Api::error_detail(&mut a).unwrap_or_default().contains("agent-b"));
    assert_eq!(a.lease("TextEdit", None).unwrap_err(), ErrorCode::Locked, "the whole app is not free while b has a window");
    let tree = a.tree("TextEdit").unwrap();
    assert_eq!((tree.find_by_id("0.1").unwrap().value.as_deref(), tree.find_by_id("1.1").unwrap().value.as_deref()), (Some("from a"), Some("from b")));

    // anyone can see who holds what
    let all = a.leases(None).unwrap();
    assert_eq!(all.iter().map(|l| (l.scope.as_str(), l.name.as_str())).collect::<Vec<_>>(), [("window", "agent-a"), ("window", "agent-b")]);

    // an agent's connection cannot take a window back; a connection with no session can
    assert_eq!(a.take_back("TextEdit", Some("1"), None).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(a.give_back("TextEdit", Some("1")).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(b.leases(Some("TextEdit")).unwrap().len(), 2, "nothing was dropped by the refused call");
    let mut person = Client::connect_bare(&d.path).unwrap();
    let dropped = person.take_back("TextEdit", Some("0"), Some(60_000)).unwrap();
    assert_eq!(dropped.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["agent-a"]);
    assert_eq!(a.act("TextEdit", &append("0.1", "late")).unwrap_err(), ErrorCode::NoLease);
    assert!(Api::error_detail(&mut a).unwrap_or_default().contains("the person"));
    assert_eq!(a.lease_window("TextEdit", &ws[0].id, None).unwrap_err(), ErrorCode::Locked);
    b.act("TextEdit", &append("1.1", " again")).unwrap();
    let held = person.leases(None).unwrap();
    assert_eq!(held.iter().map(|l| l.holder.as_str()).filter(|h| *h == "person").count(), 1);
    person.give_back("TextEdit", Some("0")).unwrap();
    a.lease_window("TextEdit", &ws[0].id, None).unwrap();
    a.act("TextEdit", &append("0.1", " back")).unwrap();
    a.release_window("TextEdit", &ws[0].id).unwrap();
    assert_eq!(a.release_window("TextEdit", &ws[0].id).unwrap_err(), ErrorCode::NoLease);
}

#[test]
fn a_connection_that_drops_frees_its_window_leases_and_an_old_client_sees_the_old_answer() {
    let d = Daemon::start_platform("winlease-drop", Policy::deny(vec![]), Box::new(MemoryLog::new()), two_window_app());
    let mut b = Client::connect_named(&d.path, "b").unwrap();
    {
        let mut a = Client::connect_named(&d.path, "a").unwrap();
        a.lease_window("TextEdit", "0", None).unwrap();
        assert_eq!(b.lease_window("TextEdit", "0", None).unwrap_err(), ErrorCode::Locked);
    }
    eventually(|| b.lease_window("TextEdit", "0", None).ok());
    // a call that says nothing of windows is the call it always was, and so is its answer
    let mut s = Stream::connect(&d.path).unwrap();
    let mut r = BufReader::new(s.try_clone().unwrap());
    wire(&mut s, &mut r, 1, "hello", serde_json::json!({"protocol_version": "0.12.0"}));
    wire(&mut s, &mut r, 2, "session.open", serde_json::json!({"name": "old"}));
    let reply = wire(&mut s, &mut r, 3, "lease.acquire", serde_json::json!({"app": "TextEdit", "ttl_ms": 5000}));
    assert_eq!(reply["error"]["data"]["code"], "locked", "b holds window 0: the app cannot be leased, and the old peer is told so as it was told of a held app");
}

#[test]
fn the_client_asks_the_daemon_for_the_risky_mode_over_the_socket() {
    let d = Daemon::start("risky-mode", Policy::deny(vec![]));
    let mut c = Client::connect(&d.path).unwrap();
    assert_eq!(c.risky_mode(), Some(deskhand_core::RiskyMode::Allow));
    assert_eq!(c.risky_mode(), Some(deskhand_core::RiskyMode::Allow), "asked again, not cached");
    // a connection with no session (an approver's) gets no answer: `None`, and a marked step is refused
    let mut bare = Client::connect_bare(&d.path).unwrap();
    assert_eq!(bare.risky_mode(), None);
}
