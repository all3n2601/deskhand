//! Window-level leases and handoff (R7.6) through the hub, on the fake platform: two sessions on two windows of one app,
//! the conflicts and what they say, the app lease over windows, a person taking a window back, lapse and renewal, a window
//! that closes while it is leased. The pure rules are tested in `hub/window_leases.rs`. Fake platform only: nothing here
//! has run against a real app with two live agents.
use crate::*;

const APP: &str = "TextEdit";

/// Two windows, `0` (Notes) and `1` (Report), each with a close button and a text area, as `list_windows` and `read_tree` both say.
fn tree() -> Node {
    let window = |n: u32, title: &str| {
        Node::new(n.to_string(), "AXWindow").with_title(title).with_children(vec![
            Node::new(format!("{n}.0"), "AXButton").with_title("Close"),
            Node::new(format!("{n}.1"), "AXTextArea").with_value(""),
        ])
    };
    Node::new("", "AXApplication").with_title(APP).with_children(vec![window(0, "Notes"), window(1, "Report")])
}

fn windows() -> Vec<FakeWindow> {
    vec![FakeWindow::new("Notes").at(0, 25, 500, 400), FakeWindow::new("Report").at(600, 25, 500, 400).main()]
}

fn world_with(ws: Vec<FakeWindow>) -> (Hub<FakePlatform>, ManualClock, MemoryLog) {
    let clock = ManualClock::new(1_000_000);
    let log = MemoryLog::new();
    let h = Hub::new(Engine::new(FakePlatform::with_tree(APP, tree()).with_windows(ws), Policy::deny(vec![])), Box::new(clock.clone()), Box::new(log.clone()));
    (h, clock, log)
}

fn world() -> (Hub<FakePlatform>, ManualClock, MemoryLog) { world_with(windows()) }

fn open(h: &mut Hub<FakePlatform>, name: &str) -> String { h.open_session(name, Policy::deny(vec![])).unwrap() }
fn append(id: &str) -> Action { Action::AppendText(ElementId(id.into()), "x".into()) }
fn text(h: &mut Hub<FakePlatform>, sid: &str, id: &str) -> String {
    fn find(n: &Node, id: &str) -> Option<String> {
        if n.id == id { return n.value.clone(); }
        n.children.iter().find_map(|c| find(c, id))
    }
    find(&h.tree(sid, APP).unwrap(), id).unwrap_or_default()
}
fn list_windows(h: &mut Hub<FakePlatform>, sid: &str) -> Vec<WindowInfo> {
    match h.capability(sid, &Capability::Windows { app: APP.into() }).unwrap() { CapResult::Windows { windows } => windows, o => panic!("{o:?}") }
}
fn lease_w(h: &mut Hub<FakePlatform>, sid: &str, id: &str) -> Result<Granted, ErrorCode> { h.lease_scoped(sid, APP, Some(id), None) }
fn detail(h: &mut Hub<FakePlatform>) -> String { h.take_detail().unwrap_or_default() }
fn events(log: &MemoryLog) -> Vec<(String, String, Option<String>, String)> {
    log.records().into_iter().map(|r| (r.session, r.event, r.detail, r.result)).collect()
}

#[test]
fn two_sessions_work_on_two_windows_of_one_app_side_by_side() {
    let (mut h, _, _) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    let g = lease_w(&mut h, &a, "0").unwrap();
    assert_eq!(g.window, Some(LeasedWindow { id: "0".into(), title: "Notes".into() }));
    assert_eq!(g.ttl_ms, DEFAULT_LEASE_MS);
    lease_w(&mut h, &b, "1").unwrap();
    // alternately, each in its own window
    for _ in 0..3 {
        assert!(h.act(&a, APP, &append("0.1")).unwrap().verified);
        assert!(h.act(&b, APP, &append("1.1")).unwrap().verified);
    }
    assert_eq!(text(&mut h, &a, "0.1"), "xxx");
    assert_eq!(text(&mut h, &b, "1.1"), "xxx");
    // and neither reaches into the other's
    assert_eq!(h.act(&a, APP, &append("1.1")).unwrap_err(), ErrorCode::NoLease);
    let why = detail(&mut h);
    assert!(why.contains(&b) && why.contains("agent-b") && why.contains("Report"), "the refusal names the holder: {why}");
    assert_eq!(h.act(&b, APP, &append("0.1")).unwrap_err(), ErrorCode::NoLease);
    assert!(detail(&mut h).contains("agent-a"));
    assert_eq!(text(&mut h, &a, "0.1"), "xxx", "nothing was written by the refused action");
    // reading needs no lease, in either window
    assert_eq!(text(&mut h, &a, "1.1"), "xxx");
}

#[test]
fn a_window_held_by_another_session_is_locked_and_the_error_names_the_holder() {
    let (mut h, _, _) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    lease_w(&mut h, &a, "0").unwrap();
    assert_eq!(lease_w(&mut h, &b, "0").unwrap_err(), ErrorCode::Locked);
    let why = detail(&mut h);
    assert!(why.contains(&a) && why.contains("agent-a") && why.contains("Notes"), "{why}");
    // the holder renewing its own is not a conflict, and gets the time it asked for
    assert_eq!(h.lease_scoped(&a, APP, Some("0"), Some(5_000)).unwrap().ttl_ms, 5_000);
    // a lease on a window that is not there is not found, whatever else is held
    assert_eq!(lease_w(&mut h, &b, "7").unwrap_err(), ErrorCode::NotFound);
}

#[test]
fn a_window_lease_and_an_app_lease_held_by_different_sessions_conflict_both_ways() {
    let (mut h, _, _) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    // the app held: no window of it
    h.lease(&a, APP, None).unwrap();
    assert_eq!(lease_w(&mut h, &b, "0").unwrap_err(), ErrorCode::Locked);
    let why = detail(&mut h);
    assert!(why.contains("agent-a") && why.contains("the app is held"), "{why}");
    // the app held by the same session: a window lease is a renewal of it, and covers nothing narrower
    assert_eq!(lease_w(&mut h, &a, "1").unwrap().window.map(|w| w.title), Some("Report".to_string()));
    h.release(&a, APP).unwrap();
    // a window held: not the app
    lease_w(&mut h, &b, "1").unwrap();
    assert_eq!(h.lease(&a, APP, None).unwrap_err(), ErrorCode::Locked);
    let why = detail(&mut h);
    assert!(why.contains("agent-b") && why.contains("Report"), "{why}");
    // the other window is free, and the app lease waits for the window to be let go
    lease_w(&mut h, &a, "0").unwrap();
    assert_eq!(h.lease(&a, APP, None).unwrap_err(), ErrorCode::Locked);
    h.release_scoped(&b, APP, Some("1")).unwrap();
    assert_eq!(h.lease(&a, APP, None).unwrap(), DEFAULT_LEASE_MS, "a's own window does not block a's app lease");
    // the app lease took a's window lease in: releasing the app frees every window
    h.release(&a, APP).unwrap();
    lease_w(&mut h, &b, "0").unwrap();
}

#[test]
fn the_app_lease_covers_every_window_and_a_window_lease_only_its_own() {
    let (mut h, _, _) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    h.lease(&a, APP, None).unwrap();
    assert!(h.act(&a, APP, &append("0.1")).unwrap().verified);
    assert!(h.act(&a, APP, &append("1.1")).unwrap().verified);
    h.release(&a, APP).unwrap();
    lease_w(&mut h, &b, "1").unwrap();
    assert!(h.act(&b, APP, &append("1.1")).unwrap().verified);
    assert_eq!(h.act(&b, APP, &append("0.1")).unwrap_err(), ErrorCode::NoLease);
    assert!(detail(&mut h).contains("holds no lease"), "an unheld window says what to take");
}

#[test]
fn what_is_the_apps_and_not_a_windows_needs_the_app_lease() {
    let (mut h, _, _) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    lease_w(&mut h, &a, "0").unwrap();
    for action in [Action::Quit, Action::Activate, Action::Launch { activate: false }, Action::Menu { path: vec!["File".into(), "Close".into()] }, Action::Undo] {
        assert_eq!(h.act(&a, APP, &action).unwrap_err(), ErrorCode::NoLease, "{action:?}");
        assert!(detail(&mut h).contains("the app's"), "{action:?}");
    }
    assert_eq!(h.platform().quit_requests.get(), 0);
    // an element outside every window (the menu bar's) is the app's too
    assert_eq!(h.act(&a, APP, &append("5.1")).unwrap_err(), ErrorCode::NoLease);
    // and one that is no position at all
    assert_eq!(h.act(&a, APP, &Action::Click(ElementId("e12".into()))).unwrap_err(), ErrorCode::NoLease);
    // the app lease holder is refused an app-wide action while a window of the app is held by another
    h.release_scoped(&a, APP, Some("0")).unwrap();
    lease_w(&mut h, &b, "1").unwrap();
    h.lease_scoped(&a, APP, Some("0"), None).unwrap();
    assert_eq!(h.act(&a, APP, &Action::Activate).unwrap_err(), ErrorCode::NoLease);
}

#[test]
fn keys_and_typed_text_go_to_the_focused_window_so_its_lease_decides() {
    let (mut h, _, _) = world_with(vec![FakeWindow::new("Notes").at(0, 25, 500, 400).main(), FakeWindow::new("Report").at(600, 25, 500, 400)]);
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    lease_w(&mut h, &a, "0").unwrap();
    lease_w(&mut h, &b, "1").unwrap();
    // window 0 has the keyboard
    assert!(h.act(&a, APP, &Action::TypeText("hi".into())).unwrap().verified);
    assert_eq!(h.act(&b, APP, &Action::TypeText("hi".into())).unwrap_err(), ErrorCode::NoLease);
    assert!(detail(&mut h).contains("agent-a"));
    assert!(h.act(&a, APP, &Action::Key("cmd+a".into())).is_ok());
    assert_eq!(h.act(&b, APP, &Action::Key("cmd+a".into())).unwrap_err(), ErrorCode::NoLease);
    // b raises its own window (a window operation on a window it holds), and the keyboard follows
    h.act(&b, APP, &Action::Window { id: "1".into(), title: None, op: WindowOp::Raise }).unwrap();
    assert!(h.act(&b, APP, &Action::TypeText("hi".into())).is_ok());
    assert_eq!(h.act(&a, APP, &Action::TypeText("hi".into())).unwrap_err(), ErrorCode::NoLease);
    // a window operation needs the lease of the window it names
    assert_eq!(h.act(&a, APP, &Action::Window { id: "1".into(), title: None, op: WindowOp::Minimize }).unwrap_err(), ErrorCode::NoLease);
    assert!(h.act(&a, APP, &Action::Window { id: "0".into(), title: None, op: WindowOp::Minimize }).unwrap().verified);
}

#[test]
fn a_pointer_action_needs_the_window_under_it_and_a_drag_both_ends() {
    let (mut h, _, _) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    lease_w(&mut h, &a, "0").unwrap();
    lease_w(&mut h, &b, "1").unwrap();
    let point = |x, y| Action::Pointer(Pointer::Hover { at: Spot::Point { x, y } });
    assert!(h.act(&a, APP, &point(10, 100)).is_ok(), "a point in a's window");
    assert_eq!(h.act(&a, APP, &point(700, 100)).unwrap_err(), ErrorCode::NoLease, "a point in b's");
    assert_eq!(h.act(&a, APP, &point(5_000, 5_000)).unwrap_err(), ErrorCode::NoLease, "a point in no window is the app's");
    let drag = Action::Pointer(Pointer::Drag { from: Spot::Element(ElementId("0.1".into())), to: Spot::Element(ElementId("1.1".into())) });
    assert_eq!(h.act(&a, APP, &drag).unwrap_err(), ErrorCode::NoLease, "from a's window into b's");
}

#[test]
fn a_person_takes_a_window_back_and_holds_it_until_it_is_given_back() {
    let (mut h, clock, log) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    lease_w(&mut h, &a, "0").unwrap();
    lease_w(&mut h, &b, "1").unwrap();
    let dropped = h.take_back(APP, Some("0"), None).unwrap();
    assert_eq!(dropped.iter().map(|v| (v.holder.as_str(), v.scope.as_str())).collect::<Vec<_>>(), vec![(a.as_str(), "window")]);
    // a's next action says so, and nothing was written
    assert_eq!(h.act(&a, APP, &append("0.1")).unwrap_err(), ErrorCode::NoLease);
    assert!(detail(&mut h).contains("the person"));
    assert_eq!(text(&mut h, &a, "0.1"), "");
    // nobody can lease it in the meantime, a included: otherwise the next instant it would be back
    for who in [&a, &b] {
        assert_eq!(lease_w(&mut h, who, "0").unwrap_err(), ErrorCode::Locked);
        assert!(detail(&mut h).contains("the person"));
    }
    assert_eq!(h.lease(&a, APP, None).unwrap_err(), ErrorCode::Locked, "nor the whole app");
    // b's window is untouched
    assert!(h.act(&b, APP, &append("1.1")).unwrap().verified);
    // given back: leasable again
    h.give_back(APP, Some("0")).unwrap();
    lease_w(&mut h, &a, "0").unwrap();
    assert!(h.act(&a, APP, &append("0.1")).unwrap().verified);
    assert_eq!(h.give_back(APP, Some("0")).unwrap_err(), ErrorCode::NotFound, "nothing of the person's to give back");
    // a hold the person forgot lapses on its own
    h.take_back(APP, Some("0"), Some(10_000)).unwrap();
    clock.advance(9_000);
    assert_eq!(lease_w(&mut h, &b, "0").unwrap_err(), ErrorCode::Locked);
    clock.advance(2_000);
    lease_w(&mut h, &b, "0").unwrap();
    // every step is written down under the person, and the windows by id, not by title
    let e = events(&log);
    assert!(e.contains(&("person".into(), "lease.take_back".into(), Some("window 0 hold 300 s".into()), "ok".into())), "{e:?}");
    assert!(e.iter().any(|(s, ev, d, r)| s == "person" && ev == "lease.give_back" && d.as_deref() == Some("window 0") && r == "ok"));
    assert!(e.iter().any(|(s, ev, _, r)| s == "person" && ev == "lease.give_back" && r == "not_found"));
}

#[test]
fn taking_back_a_window_beats_the_app_lease_over_it_but_leaves_the_apps_other_windows() {
    let (mut h, _, _) = world();
    let a = open(&mut h, "agent-a");
    h.lease(&a, APP, None).unwrap();
    h.take_back(APP, Some("1"), None).unwrap();
    assert!(h.act(&a, APP, &append("0.1")).unwrap().verified, "the other window is still a's");
    assert_eq!(h.act(&a, APP, &append("1.1")).unwrap_err(), ErrorCode::NoLease);
    assert!(detail(&mut h).contains("the person"));
    // an action that is the app's would reach the person's window too
    assert_eq!(h.act(&a, APP, &Action::Activate).unwrap_err(), ErrorCode::NoLease);
    h.give_back(APP, Some("1")).unwrap();
    assert!(h.act(&a, APP, &append("1.1")).unwrap().verified);
    assert!(h.act(&a, APP, &Action::Activate).is_ok());
}

#[test]
fn taking_back_the_app_drops_the_app_lease_and_every_window_lease() {
    let (mut h, clock, _) = world();
    let (a, b, c) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"), open(&mut h, "agent-c"));
    lease_w(&mut h, &a, "0").unwrap();
    lease_w(&mut h, &b, "1").unwrap();
    let mut dropped: Vec<String> = h.take_back(APP, None, Some(60_000)).unwrap().into_iter().map(|v| v.holder).collect();
    dropped.sort();
    let mut want = vec![a.clone(), b.clone()];
    want.sort();
    assert_eq!(dropped, want);
    for (who, el) in [(&a, "0.1"), (&b, "1.1")] { assert_eq!(h.act(who, APP, &append(el)).unwrap_err(), ErrorCode::NoLease); }
    assert_eq!(h.lease(&c, APP, None).unwrap_err(), ErrorCode::Locked);
    assert!(detail(&mut h).contains("the person"));
    assert_eq!(lease_w(&mut h, &c, "0").unwrap_err(), ErrorCode::Locked);
    clock.advance(61_000);
    h.lease(&c, APP, None).unwrap();
    // and the app's lease, when it was the app that was held
    h.take_back(APP, None, None).unwrap();
    assert_eq!(h.act(&c, APP, &append("0.1")).unwrap_err(), ErrorCode::NoLease);
    h.give_back(APP, None).unwrap();
    h.lease(&c, APP, None).unwrap();
}

#[test]
fn a_window_lease_lapses_unless_activity_renews_it() {
    let (mut h, clock, _) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    h.lease_scoped(&a, APP, Some("0"), Some(5_000)).unwrap();
    assert_eq!(lease_w(&mut h, &b, "0").unwrap_err(), ErrorCode::Locked);
    clock.advance(4_000);
    assert!(h.act(&a, APP, &append("0.1")).is_ok(), "just inside its time");
    // the action renewed it for the default time, so it is still a's well past the first five seconds
    clock.advance(20_000);
    assert_eq!(lease_w(&mut h, &b, "0").unwrap_err(), ErrorCode::Locked);
    assert!(h.act(&a, APP, &append("0.1")).is_ok());
    // no activity: it lapses, and then b may have the window and a may not act
    clock.advance(DEFAULT_LEASE_MS + 1);
    assert_eq!(h.act(&a, APP, &append("0.1")).unwrap_err(), ErrorCode::NoLease);
    lease_w(&mut h, &b, "0").unwrap();
    assert!(h.act(&b, APP, &append("0.1")).is_ok());
    assert_eq!(h.act(&a, APP, &append("0.1")).unwrap_err(), ErrorCode::NoLease);
    assert!(detail(&mut h).contains("agent-b"));
}

#[test]
fn a_window_that_closes_mid_lease_ends_the_lease_and_its_place_is_not_inherited() {
    let (mut h, _, log) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    lease_w(&mut h, &a, "1").unwrap();
    // the person closes the report; another window opens in its place
    h.platform().edit_windows(|ws| { ws.remove(1); ws.push(FakeWindow::new("Inbox").at(600, 25, 500, 400)); });
    assert_eq!(h.act(&a, APP, &append("1.1")).unwrap_err(), ErrorCode::NoLease);
    assert!(detail(&mut h).contains("holds no lease"), "the Inbox is not a's");
    assert!(h.leases_list(Some(APP)).is_empty(), "the lease is gone, not held by a window that is not its own");
    assert!(events(&log).iter().any(|(s, ev, d, _)| *s == a && ev == "lease.window_gone" && d.as_deref() == Some("window 1")));
    // b can have the new window at once
    let g = lease_w(&mut h, &b, "1").unwrap();
    assert_eq!(g.window.unwrap().title, "Inbox");
    // a's re-lease of the same id is the Inbox: b's
    assert_eq!(lease_w(&mut h, &a, "1").unwrap_err(), ErrorCode::Locked);
}

#[test]
fn a_lease_follows_its_window_when_another_window_closes_before_it() {
    let (mut h, _, _) = world();
    let a = open(&mut h, "agent-a");
    lease_w(&mut h, &a, "1").unwrap();
    h.platform().edit_windows(|ws| { ws.remove(0); });
    // the report is window 0 now; a's lease went with it
    assert!(h.act(&a, APP, &append("0.1")).is_ok());
    assert_eq!(h.leases_list(Some(APP))[0].window, Some(LeasedWindow { id: "0".into(), title: "Report".into() }));
    // and what a held under the old id is nothing now
    assert_eq!(h.act(&a, APP, &append("1.1")).unwrap_err(), ErrorCode::NoLease);
}

#[test]
fn windows_titled_alike_that_cannot_be_told_apart_any_more_are_nobodys() {
    // two windows of one title: neither can be leased (a lease could not tell them apart later); the app can
    let (mut h, _, _) = world_with(vec![FakeWindow::new("Untitled").at(0, 25, 500, 400), FakeWindow::new("Untitled").at(600, 25, 500, 400)]);
    let a = open(&mut h, "agent-a");
    assert_eq!(lease_w(&mut h, &a, "0").unwrap_err(), ErrorCode::Conflict);
    assert!(detail(&mut h).contains("same title"));
    assert!(h.leases_list(Some(APP)).is_empty());
    // a lease on a window whose title another window comes to carry is dropped (fail closed for the agent): by position alone it may be
    // another window now. Review fix: it used to stay on whichever window was at its id
    let (mut h, _, log) = world_with(vec![FakeWindow::new("Untitled").at(0, 25, 500, 400), FakeWindow::new("Report").at(600, 25, 500, 400)]);
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    lease_w(&mut h, &a, "0").unwrap();
    lease_w(&mut h, &b, "1").unwrap();
    h.platform().edit_windows(|ws| { ws[1].info.title = "Untitled".into(); }); // the report saved as "Untitled"
    assert_eq!(h.act(&a, APP, &append("0.1")).unwrap_err(), ErrorCode::NoLease);
    assert_eq!(h.act(&b, APP, &append("1.1")).unwrap_err(), ErrorCode::NoLease, "b's title changed: its lease is gone too");
    assert!(events(&log).iter().any(|(s, ev, d, _)| *s == a && ev == "lease.window_ambiguous" && d.as_deref() == Some("window 0")), "{:?}", events(&log));
    assert!(h.leases_list(Some(APP)).is_empty());
}

#[test]
fn a_window_id_is_checked_against_the_listing_the_session_made() {
    let (mut h, _, _) = world();
    let a = open(&mut h, "agent-a");
    let listed = list_windows(&mut h, &a);
    assert_eq!(listed.iter().map(|w| w.title.as_str()).collect::<Vec<_>>(), ["Notes", "Report"]);
    // a window closes after the listing: id 1 is not the report any more (there is no window 1), and the report is 0
    h.platform().edit_windows(|ws| { ws.remove(0); });
    let g = lease_w(&mut h, &a, "1").unwrap();
    assert_eq!(g.window, Some(LeasedWindow { id: "0".into(), title: "Report".into() }), "the id the session meant, found by its title");
}

#[test]
fn leases_are_listed_with_who_holds_them_and_for_how_long() {
    let (mut h, clock, _) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    lease_w(&mut h, &a, "0").unwrap();
    h.lease_scoped(&b, APP, Some("1"), Some(10_000)).unwrap();
    clock.advance(2_000);
    let l = h.leases_list(None);
    assert_eq!(l.len(), 2);
    assert_eq!((l[0].scope.as_str(), l[0].holder.as_str(), l[0].name.as_str(), l[0].expires_in_ms), ("window", a.as_str(), "agent-a", DEFAULT_LEASE_MS - 2_000));
    assert_eq!(l[0].window, Some(LeasedWindow { id: "0".into(), title: "Notes".into() }));
    assert_eq!((l[1].holder.as_str(), l[1].expires_in_ms), (b.as_str(), 8_000));
    h.take_back(APP, Some("1"), None).unwrap();
    let l = h.leases_list(Some(APP));
    assert_eq!(l.iter().map(|v| v.holder.as_str()).collect::<Vec<_>>(), [a.as_str(), PERSON]);
    assert_eq!(l[1].name, "");
    assert!(h.leases_list(Some("Nothing")).is_empty());
}

#[test]
fn closing_a_session_frees_its_windows_and_so_does_releasing_them() {
    let (mut h, _, _) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    lease_w(&mut h, &a, "0").unwrap();
    lease_w(&mut h, &a, "1").unwrap();
    h.release_scoped(&a, APP, Some("1")).unwrap();
    lease_w(&mut h, &b, "1").unwrap();
    assert_eq!(h.release_scoped(&a, APP, Some("1")).unwrap_err(), ErrorCode::NoLease, "not a's any more");
    assert_eq!(h.release_scoped(&a, APP, Some("9")).unwrap_err(), ErrorCode::NoLease);
    h.close_session(&a);
    lease_w(&mut h, &b, "0").unwrap();
    assert_eq!(h.leases_list(Some(APP)).len(), 2);
}

#[test]
fn a_plan_shows_the_window_another_session_holds_as_locked() {
    let (mut h, _, _) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    lease_w(&mut h, &a, "0").unwrap();
    lease_w(&mut h, &b, "1").unwrap();
    let p = h.plan(&a, APP, &append("1.1")).unwrap();
    assert_eq!(p.code.as_deref(), Some("locked"));
    assert!(p.summary.contains("agent-b"), "{}", p.summary);
    let p = h.plan(&a, APP, &append("0.1")).unwrap();
    assert_ne!(p.code.as_deref(), Some("locked"));
    assert!(!p.notes.iter().any(|n| n.contains("holds no lease")), "a window's holder is not told it has no lease: {:?}", p.notes);
}

#[test]
fn every_lease_step_is_in_the_audit_log_with_the_window_by_id() {
    let (mut h, _, log) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    lease_w(&mut h, &a, "0").unwrap();
    let _ = lease_w(&mut h, &b, "0");
    let _ = h.act(&b, APP, &append("0.1"));
    h.release_scoped(&a, APP, Some("0")).unwrap();
    let e = events(&log);
    let has = |s: &str, ev: &str, d: Option<&str>, r: &str| e.iter().any(|(s2, ev2, d2, r2)| s2 == s && ev2 == ev && d2.as_deref() == d && r2 == r);
    assert!(has(&a, "lease.acquire", Some("window 0"), "ok"), "{e:?}");
    assert!(has(&b, "lease.acquire", Some("window 0"), "locked"), "{e:?}");
    assert!(has(&a, "lease.release", Some("window 0"), "ok"), "{e:?}");
    let refused = e.iter().find(|(s, ev, _, r)| *s == b && ev == "act" && r == "no_lease").expect("the refused action is written down");
    assert!(refused.2.as_deref().unwrap_or("").contains("agent-a"), "and says who held the window: {refused:?}");
    assert!(!e.iter().any(|(_, _, d, _)| d.as_deref().is_some_and(|d| d.contains("Notes"))), "no window title is written to the log: {e:?}");
}

#[test]
fn an_app_with_no_window_lease_is_checked_exactly_as_before() {
    let (mut h, _, _) = world();
    let (a, b) = (open(&mut h, "agent-a"), open(&mut h, "agent-b"));
    assert_eq!(h.act(&a, APP, &append("0.1")).unwrap_err(), ErrorCode::NoLease);
    h.lease(&a, APP, None).unwrap();
    // the old per-app rules, whichever window or none
    assert!(h.act(&a, APP, &append("1.1")).is_ok());
    assert!(h.act(&a, APP, &Action::Activate).is_ok());
    assert_eq!(h.lease(&b, APP, None).unwrap_err(), ErrorCode::Locked);
    assert!(detail(&mut h).contains("agent-a"), "and the holder is named now");
    assert_eq!(h.act(&b, APP, &append("0.1")).unwrap_err(), ErrorCode::NoLease);
    assert_eq!(h.lease_holder(APP), Some(a));
}

/// A refusal is marked the person's (`take_person_refusal`) only when the holder really is the person: a session that names itself with
/// the person's words, or a window titled with them, is not, even while the person really holds another window of the app.
#[test]
fn only_a_real_take_back_is_marked_as_the_persons_whatever_a_name_or_a_title_says() {
    let (mut h, _, _) = world_with(vec![FakeWindow::new("Notes").at(0, 25, 500, 400), FakeWindow::new(&format!("x {TAKEN_BACK}")).at(600, 25, 500, 400)]);
    let (a, spoof) = (open(&mut h, "agent-a"), open(&mut h, TAKEN_BACK));
    lease_w(&mut h, &a, "0").unwrap();
    lease_w(&mut h, &spoof, "1").unwrap();
    // the person holds a window of the app: window 0, taken from a
    h.take_back(APP, Some("0"), None).unwrap();
    // a acts in the spoofer's window: the detail carries the spoofer's name and the window's title, both spelling the person's words
    assert_eq!(h.act(&a, APP, &append("1.1")).unwrap_err(), ErrorCode::NoLease);
    let d = h.take_detail();
    assert!(d.as_deref().unwrap_or_default().contains(TAKEN_BACK), "{d:?}");
    assert!(!h.take_person_refusal(d.as_deref()), "a session's name is not the person");
    assert_eq!(lease_w(&mut h, &a, "1").unwrap_err(), ErrorCode::Locked);
    let d = h.take_detail();
    assert!(!h.take_person_refusal(d.as_deref()));
    // the person's own hold is marked, for an action and for a lease
    assert_eq!(h.act(&a, APP, &append("0.1")).unwrap_err(), ErrorCode::NoLease);
    let d = h.take_detail();
    assert!(h.take_person_refusal(d.as_deref()), "{d:?}");
    assert!(!h.take_person_refusal(d.as_deref()), "once");
    assert_eq!(lease_w(&mut h, &a, "0").unwrap_err(), ErrorCode::Locked);
    let d = h.take_detail();
    assert!(h.take_person_refusal(d.as_deref()), "{d:?}");
    // a mark left from an earlier refusal does not stick to a later, different one (here a refusal that is not about a holder at all)
    assert_eq!(h.act(&a, APP, &append("0.1")).unwrap_err(), ErrorCode::NoLease);
    let _ = h.take_detail();
    assert_eq!(lease_w(&mut h, &a, "7").unwrap_err(), ErrorCode::NotFound);
    let d = h.take_detail();
    assert!(d.is_some() && !h.take_person_refusal(d.as_deref()), "{d:?}");
    // the whole app taken back: the app lease request is marked too
    h.give_back(APP, Some("0")).unwrap();
    h.take_back(APP, None, None).unwrap();
    assert_eq!(h.lease(&a, APP, None).unwrap_err(), ErrorCode::Locked);
    let d = h.take_detail();
    assert!(h.take_person_refusal(d.as_deref()), "{d:?}");
}

/// A window the platform cannot place in the tree (`xN`: no element id lies under it) is not leased: the lease would cover nothing an
/// agent can act on and still keep everyone else off the app.
#[test]
fn a_window_with_no_place_in_the_tree_cannot_be_leased() {
    let (mut h, _, _) = world();
    let a = open(&mut h, "agent-a");
    h.platform().edit_windows(|ws| ws.push(FakeWindow::new("Inspector").at(10, 10, 200, 200)));
    let listed = list_windows(&mut h, &a);
    assert_eq!(listed[2].id, "x2", "{listed:?}");
    assert_eq!(lease_w(&mut h, &a, "x2").unwrap_err(), ErrorCode::Unsupported);
    assert!(detail(&mut h).contains("lease the app instead"));
    assert!(h.leases_list(Some(APP)).is_empty(), "nothing was granted");
    // the windows the tree has are leased as before
    lease_w(&mut h, &a, "1").unwrap();
}

/// Listing the leases is bookkeeping: it makes no platform call, so a hung app cannot hold the hub (and every other session) while
/// someone asks who holds what. The platform here trips (panics) on any read of the windows once armed: a hang it stands for would
/// be one that never returns under the hub lock.
#[test]
fn listing_the_leases_reads_nothing_from_the_platform_so_a_hung_app_cannot_stall_it() {
    struct Tripwire { inner: FakePlatform, armed: std::cell::Cell<bool> }
    impl Platform for Tripwire {
        fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.inner.tree(app) }
        fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.inner.act(app, a) }
        fn apps(&self) -> Result<Vec<String>, ErrorCode> { self.inner.apps() }
        fn capability(&self, r: &Capability) -> Result<CapResult, ErrorCode> {
            assert!(!(self.armed.get() && matches!(r, Capability::Windows { .. })), "the windows were read: a hung app would hold the hub here");
            self.inner.capability(r)
        }
    }
    let p = Tripwire { inner: FakePlatform::with_tree(APP, tree()).with_windows(windows()), armed: std::cell::Cell::new(false) };
    let mut h = Hub::new(Engine::new(p, Policy::deny(vec![])), Box::new(ManualClock::new(1_000_000)), Box::new(MemoryLog::new()));
    let (a, b) = (h.open_session("agent-a", Policy::deny(vec![])).unwrap(), h.open_session("agent-b", Policy::deny(vec![])).unwrap());
    h.lease_scoped(&a, APP, Some("0"), None).unwrap();
    h.lease_scoped(&b, APP, Some("1"), None).unwrap();
    h.platform().armed.set(true);
    assert_eq!(h.leases_list(Some(APP)).len(), 2);
    assert_eq!(h.leases_list(None).len(), 2);
    // a release by a session that holds no window of the app reads nothing either (review: it is no way to list an app it may not read).
    // Mutation check: take the early `NoLease` out of `release_window_inner` and the tripwire fires.
    let c = h.open_session("agent-c", Policy::deny(vec![])).unwrap();
    assert_eq!(h.release_scoped(&c, APP, Some("0")), Err(ErrorCode::NoLease));
}

// ---- audit fixes: a lease is judged as a read; the person's hold is never dropped on an ambiguous title ----

fn world_denying(policy: Policy) -> (Hub<FakePlatform>, MemoryLog) {
    let log = MemoryLog::new();
    let h = Hub::new(Engine::new(FakePlatform::with_tree(APP, tree()).with_windows(windows()), policy), Box::new(ManualClock::new(1_000_000)), Box::new(log.clone()));
    (h, log)
}

/// Audit (A): with the daemon's policy denying the app, `list_windows` and `read_tree` were refused, but a window lease answered the
/// title of the app's window (and `not_found` against `ok` said whether it ran). Mutation check: take `check_lease_read` out of
/// `lease_window_inner` (or `engine.check` out of `lease_inner`) and this fails.
#[test]
fn a_lease_on_an_app_the_daemons_policy_denies_is_refused_like_a_read_and_says_nothing_of_its_windows() {
    let (mut h, log) = world_denying(Policy::deny(vec![APP.into()]));
    let a = open(&mut h, "agent-a");
    assert_eq!(h.capability(&a, &Capability::Windows { app: APP.into() }).unwrap_err(), ErrorCode::PolicyBlocked, "the read tools refuse it");
    assert_eq!(h.tree(&a, APP).unwrap_err(), ErrorCode::PolicyBlocked);
    let _ = h.take_detail();
    for id in ["0", "1", "9"] {
        assert_eq!(lease_w(&mut h, &a, id).unwrap_err(), ErrorCode::PolicyBlocked, "window {id}: the same answer whatever the id");
        let d = detail(&mut h);
        assert!(!d.contains("Notes") && !d.contains("Report"), "no title in the refusal: {d}");
    }
    assert_eq!(h.lease(&a, APP, None).unwrap_err(), ErrorCode::PolicyBlocked, "the whole app too");
    assert!(h.leases_list(Some(APP)).is_empty(), "nothing was granted");
    let e = events(&log);
    assert!(e.iter().filter(|(_, ev, _, _)| ev == "lease.acquire").all(|(_, _, _, r)| r == "policy_blocked"), "{e:?}");
    assert!(!e.iter().any(|(_, _, d, _)| d.as_deref().is_some_and(|d| d.contains("Notes") || d.contains("Report"))), "no title in the log: {e:?}");
}

#[test]
fn a_window_lease_needs_the_read_capability_and_the_whole_app_lease_the_apps_rules() {
    let rules = CapRules { global: CapSet::default(), apps: vec![(APP.to_string(), CapSet::default().with(Cap::Read, Decision::Deny))] };
    let (mut h, _) = world_denying(Policy::deny(vec![]).with_capabilities(rules));
    let a = open(&mut h, "agent-a");
    assert_eq!(h.capability(&a, &Capability::Windows { app: APP.into() }).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(lease_w(&mut h, &a, "0").unwrap_err(), ErrorCode::PolicyBlocked, "a window lease reads the windows");
    assert!(detail(&mut h).contains("read capability"));
    // the session's own policy, as before
    let (mut h, _) = world_denying(Policy::deny(vec![]));
    let b = h.open_session("agent-b", Policy::deny(vec![APP.into()])).unwrap();
    assert_eq!(lease_w(&mut h, &b, "0").unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(h.lease(&b, APP, None).unwrap_err(), ErrorCode::PolicyBlocked);
}

/// Audit (A): `lease.list` from a session shows only the apps that session may read; the person's bare connection sees every lease.
/// Mutation check: return `all` unfiltered from `leases_list_for` and this fails.
#[test]
fn a_session_lists_only_the_leases_of_apps_it_may_read_and_the_person_sees_them_all() {
    let (mut h, _, _) = world();
    let a = open(&mut h, "agent-a");
    lease_w(&mut h, &a, "0").unwrap();
    let b = h.open_session("agent-b", Policy::deny(vec![APP.into()])).unwrap();
    assert!(h.leases_list_for(Some(&b), None).is_empty(), "b may not read the app: it is not told who holds which of its windows");
    assert!(h.leases_list_for(Some(&b), Some(APP)).is_empty());
    assert_eq!(h.leases_list_for(Some(&a), None).len(), 1);
    assert_eq!(h.leases_list_for(None, None).len(), 1, "the person's view is never filtered");
}

/// Audit (B): the person took back a window titled `Untitled`; another window got that title (a new document, a Save As) and the
/// window at the hold's id changed. The hold used to be dropped as gone, and an agent could then take the whole app. Now it is widened
/// to every window with the title, written down as `lease.window_widened`, and shown as widened. Mutation check: map the person's
/// `Conflict` to `Gone` in `reconcile` and this fails.
#[test]
fn the_persons_hold_on_a_window_whose_title_comes_to_be_shared_is_widened_and_an_agent_cannot_take_the_app() {
    let (mut h, _, log) = world_with(vec![FakeWindow::new("Untitled").at(0, 25, 500, 400), FakeWindow::new("Report").at(600, 25, 500, 400)]);
    let a = open(&mut h, "agent-a");
    h.take_back(APP, Some("0"), Some(600_000)).unwrap();
    // the held window closes, the report is saved as "Untitled", and a new "Untitled" opens: two windows now carry the held title
    h.platform().edit_windows(|ws| { ws.remove(0); ws[0].info.title = "Untitled".into(); ws.push(FakeWindow::new("Untitled").at(0, 25, 500, 400)); });
    assert_eq!(h.lease(&a, APP, None).unwrap_err(), ErrorCode::Locked, "the person still holds part of the app");
    assert!(detail(&mut h).contains(TAKEN_BACK), "the refusal names the person as the holder");
    let l = h.leases_list(Some(APP));
    assert_eq!(l.len(), 2, "{l:?}");
    assert!(l.iter().all(|v| v.holder == PERSON && v.widened && v.window.as_ref().is_some_and(|w| w.title == "Untitled")), "{l:?}");
    for id in ["0", "1"] { assert_eq!(lease_w(&mut h, &a, id).unwrap_err(), ErrorCode::Locked, "window {id}"); }
    assert_eq!(h.act(&a, APP, &append("0.1")).unwrap_err(), ErrorCode::NoLease);
    let e = events(&log);
    let widened: Vec<_> = e.iter().filter(|(s, ev, _, _)| s == PERSON && ev == "lease.window_widened").collect();
    assert_eq!(widened.len(), 1, "written down once: {e:?}");
    assert!(widened[0].2.as_deref().is_some_and(|d| d.contains("window 0") && !d.contains("Untitled")), "{widened:?}");
    assert!(!e.iter().any(|(s, ev, _, _)| s == PERSON && ev == "lease.window_gone"), "the hold was not dropped: {e:?}");
    // the person gives back one of the windows: the widened hold is one take-back, so all of it goes (review fix: only that window went,
    // and the copy on the other window stayed. Mutation check: drop the `serials` clause in `give_back_inner` and this fails)
    h.give_back(APP, Some("1")).unwrap();
    assert!(h.leases_list(Some(APP)).is_empty(), "{:?}", h.leases_list(Some(APP)));
    h.lease(&a, APP, None).unwrap();
}

/// The whole-app lease needs no read capability, so its refusal (and an action's) names a held window by id alone to a session that may
/// not read the app. Mutation check: pass `true` for the titles in `window_conflict_for_app` and this fails.
#[test]
fn a_session_that_may_not_read_the_app_is_not_told_a_held_windows_title() {
    let rules = CapRules { global: CapSet::default(), apps: vec![(APP.to_string(), CapSet::default().with(Cap::Read, Decision::Deny))] };
    let (mut h, _) = world_denying(Policy::deny(vec![]).with_capabilities(rules));
    let b = open(&mut h, "agent-b");
    h.take_back(APP, Some("0"), None).unwrap();
    assert_eq!(h.lease(&b, APP, None).unwrap_err(), ErrorCode::Locked);
    let d = detail(&mut h);
    assert!(d.contains("window [0]") && !d.contains("Notes"), "{d}");
    assert!(d.contains(TAKEN_BACK), "still says who holds it: {d}");
}

/// The title is withheld when the app may not be read under the name its leases are kept by, though the instance asked for may be.
#[test]
fn a_request_naming_another_instance_is_not_told_titles_the_bare_name_may_not_read() {
    let (mut h, _) = world_denying(Policy::deny(vec![format!("{APP}#412")]));
    let b = open(&mut h, "agent-b");
    h.take_back(APP, Some("0"), None).unwrap();
    let _ = h.lease(&b, &format!("{APP}#7"), None);
    let d = detail(&mut h);
    assert!(!d.contains("Notes"), "{d}");
}
