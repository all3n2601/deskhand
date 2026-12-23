//! `zoom`, `quit_app` and the richer `list_apps`, through the engine and the hub, on the fake platform.
//! (The arithmetic and the decisions are tested where they live: `zoom`, `quit`, `apps`.)
use crate::*;

fn engine() -> Engine<FakePlatform> {
    Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]))
}
fn click(id: &str) -> Action {
    Action::Click(ElementId(id.into()))
}
fn zoom(app: &str, x: f64, y: f64, w: f64, h: f64) -> Capability {
    Capability::Zoom {
        app: app.into(),
        x,
        y,
        w,
        h,
        max_side: None,
    }
}
fn image(r: Result<CapResult, ErrorCode>) -> Image {
    match r {
        Ok(CapResult::Image(i)) => i,
        other => panic!("not a picture: {other:?}"),
    }
}

// ---------------------------------------------------------------- zoom

#[test]
fn a_zoom_is_a_picture_of_just_that_rectangle_with_geometry_that_maps_back_to_the_screen() {
    let mut e = engine();
    // the fake window is 400x300 points at (10, 20), photographed at 2 pixels a point
    let i = image(e.capability(&zoom("TextEdit", 100.0, 50.0, 200.0, 100.0)));
    assert_eq!(
        (i.width_px, i.height_px),
        (400, 200),
        "native resolution: 2 pixels a point"
    );
    assert_eq!(
        (i.origin_x, i.origin_y, i.width_pt, i.height_pt),
        (110.0, 70.0, 200.0, 100.0),
        "the screen point of its top-left corner"
    );
    assert_eq!(i.scale, 2.0);
    assert_eq!(
        *e.platform.zoom_requests.borrow(),
        vec![(100.0, 50.0, 200.0, 100.0)]
    );
    assert_eq!(e.metrics.screenshots, 1);
}

#[test]
fn a_rectangle_that_is_not_sane_never_reaches_the_platform() {
    let mut e = engine();
    for (why, c) in [
        ("negative x", zoom("TextEdit", -1.0, 0.0, 10.0, 10.0)),
        ("zero width", zoom("TextEdit", 0.0, 0.0, 0.0, 10.0)),
        ("NaN", zoom("TextEdit", f64::NAN, 0.0, 10.0, 10.0)),
        ("infinite", zoom("TextEdit", 0.0, 0.0, f64::INFINITY, 10.0)),
        ("a sliver", zoom("TextEdit", 0.0, 0.0, 1.0, 1.0)),
        ("huge", zoom("TextEdit", 0.0, 0.0, 1.0e9, 10.0)),
    ] {
        assert_eq!(
            e.capability(&c).unwrap_err(),
            ErrorCode::InvalidInput,
            "{why}"
        );
        assert!(e.take_detail().unwrap().starts_with("zoom:"), "{why}");
    }
    assert!(
        e.platform.zoom_requests.borrow().is_empty(),
        "nothing was photographed"
    );
}

#[test]
fn a_rectangle_outside_the_window_is_refused_not_clamped() {
    let mut e = engine();
    // 400x300 window: this overshoots the right edge
    assert_eq!(
        e.capability(&zoom("TextEdit", 350.0, 0.0, 100.0, 100.0))
            .unwrap_err(),
        ErrorCode::InvalidInput
    );
    assert!(e.take_detail().unwrap().contains("not inside the window"));
    assert_eq!(
        e.capability(&zoom("TextEdit", 0.0, 250.0, 100.0, 100.0))
            .unwrap_err(),
        ErrorCode::InvalidInput
    );
    // the whole window is fine
    assert!(e
        .capability(&zoom("TextEdit", 0.0, 0.0, 400.0, 300.0))
        .is_ok());
}

#[test]
fn a_zoom_follows_the_policy_like_a_screenshot_and_asks_the_platform_nothing_when_blocked() {
    for policy in [
        Policy::deny(vec!["TextEdit".into()]),
        Policy::deny(vec!["textedit.app".into()]),
        Policy::allow_only(vec!["Other".into()]),
    ] {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), policy);
        assert_eq!(
            e.capability(&zoom("TextEdit", 0.0, 0.0, 100.0, 100.0))
                .unwrap_err(),
            ErrorCode::PolicyBlocked
        );
        assert!(e.platform.zoom_requests.borrow().is_empty());
        assert_eq!(e.metrics.policy_blocks, 1);
    }
    // the same names a screenshot is refused for
    let mut e = Engine::new(
        FakePlatform::new("TextEdit").with_alias("Edit Helper"),
        Policy::deny(vec!["Edit Helper".into()]),
    );
    assert_eq!(
        e.capability(&Capability::Screenshot {
            app: "TextEdit".into(),
            max_side: None
        })
        .unwrap_err(),
        ErrorCode::PolicyBlocked
    );
    assert_eq!(
        e.capability(&zoom("TextEdit", 0.0, 0.0, 100.0, 100.0))
            .unwrap_err(),
        ErrorCode::PolicyBlocked
    );
}

#[test]
fn a_zoom_is_a_read_that_costs_a_token_and_its_size() {
    let clock = ManualClock::new(0);
    let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]))
        .with_clock(Box::new(clock))
        .with_budgets(Budgets {
            read_bytes_per_minute: Some(10),
            ..Budgets::default()
        });
    e.capability(&zoom("TextEdit", 0.0, 0.0, 100.0, 100.0))
        .unwrap(); // charges the picture's size: in debt
    assert_eq!(
        e.capability(&zoom("TextEdit", 0.0, 0.0, 100.0, 100.0))
            .unwrap_err(),
        ErrorCode::RateLimited
    );
    assert_eq!(
        e.capability(&Capability::Screenshot {
            app: "TextEdit".into(),
            max_side: None
        })
        .unwrap_err(),
        ErrorCode::RateLimited,
        "one budget for both"
    );
}

#[test]
fn a_window_that_moved_while_it_was_photographed_says_so_and_is_a_conflict() {
    let mut e = Engine::new(
        FakePlatform::new("TextEdit").with_zoom_error(ErrorCode::Conflict),
        Policy::deny(vec![]),
    );
    assert_eq!(
        e.capability(&zoom("TextEdit", 0.0, 0.0, 100.0, 100.0))
            .unwrap_err(),
        ErrorCode::Conflict
    );
    assert!(e
        .take_detail()
        .unwrap()
        .contains("moved or was resized while it was photographed"));
}

// ---------------------------------------------------------------- quit_app

#[test]
fn a_quit_that_works_says_the_app_exited_and_the_app_is_gone() {
    let mut e = engine();
    let o = e.act("TextEdit", &Action::Quit).unwrap();
    assert!(o.verified && o.summary.contains("quit"), "{o:?}");
    assert!(e.platform.has_quit() && e.platform.quit_requests.get() == 1);
    assert_eq!(e.tree("TextEdit").unwrap_err(), ErrorCode::NotFound);
    assert!(e.apps().unwrap().is_empty());
}

#[test]
fn an_app_that_stays_open_is_reported_as_still_running_never_as_quit() {
    let mut e = Engine::new(
        FakePlatform::new("TextEdit").with_quit(FakeQuit::Stays),
        Policy::deny(vec![]),
    );
    assert_eq!(
        e.act("TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::VerifyFailed
    );
    let d = e.take_detail().unwrap();
    assert!(
        d.contains("still running after") && d.contains("never forces"),
        "{d}"
    );
    assert!(!e.platform.has_quit());
    assert_eq!(e.metrics.verify_failures, 1);
    // and the app is still there to read
    assert!(e.tree("TextEdit").is_ok());
}

#[test]
fn a_platform_that_cannot_quit_says_unsupported() {
    let mut e = Engine::new(
        FakePlatform::new("TextEdit").with_quit(FakeQuit::Unsupported),
        Policy::deny(vec![]),
    );
    assert_eq!(
        e.act("TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::Unsupported
    );
}

#[test]
fn quit_follows_the_policy_by_the_names_launch_and_activate_are_judged_by() {
    // a deny folds case and a `.app` suffix, and covers every name the app goes by
    for deny in ["TextEdit", "textedit", "TextEdit.app", "Text Edit Helper"] {
        let mut e = Engine::new(
            FakePlatform::new("TextEdit").with_alias("Text Edit Helper"),
            Policy::deny(vec![deny.into()]),
        );
        assert_eq!(
            e.act("TextEdit", &Action::Quit).unwrap_err(),
            ErrorCode::PolicyBlocked,
            "deny {deny}"
        );
        assert_eq!(
            e.platform.quit_requests.get(),
            0,
            "deny {deny}: nothing was asked of the app"
        );
    }
    // an allow is exact, and reaches the app's own name, not a process name that differs
    let mut e = Engine::new(
        FakePlatform::new("TextEdit"),
        Policy::allow_only(vec!["TextEdit".into()]),
    );
    assert!(e.act("TextEdit", &Action::Quit).is_ok());
    for allow in ["textedit", "TextEdit.app"] {
        let mut e = Engine::new(
            FakePlatform::new("TextEdit"),
            Policy::allow_only(vec![allow.into()]),
        );
        assert_eq!(
            e.act("TextEdit", &Action::Quit).unwrap_err(),
            ErrorCode::PolicyBlocked,
            "allow {allow}"
        );
        assert_eq!(e.platform.quit_requests.get(), 0);
    }
    let mut e = Engine::new(
        FakePlatform::new("Visual Studio Code")
            .with_alias("Code")
            .with_own_name("Visual Studio Code"),
        Policy::allow_only(vec!["Code".into()]),
    );
    assert_eq!(
        e.act("Visual Studio Code", &Action::Quit).unwrap_err(),
        ErrorCode::PolicyBlocked,
        "the process name is not the app's own name"
    );
}

#[test]
fn deskhand_and_the_app_running_the_agent_are_never_quit_whatever_the_policy_says() {
    let mut e = Engine::new(
        FakePlatform::new("Terminal").with_quit_protected("that app is running this agent"),
        Policy::deny(vec![]),
    )
    .with_budgets(Budgets {
        actions_per_minute: Some(1),
        ..Budgets::default()
    });
    assert_eq!(
        e.act("Terminal", &Action::Quit).unwrap_err(),
        ErrorCode::PolicyBlocked
    );
    let d = e.take_detail().unwrap();
    assert!(
        d.contains("running this agent") && d.contains("never quits itself"),
        "{d}"
    );
    assert_eq!(e.platform.quit_requests.get(), 0);
    assert_eq!(e.metrics.policy_blocks, 1);
    // the refusal cost no action token
    assert!(e.act("Terminal", &click("0.0")).is_ok());
    // even an allow-list naming it, and the dry run says so too
    let mut e = Engine::new(
        FakePlatform::new("Terminal").with_quit_protected("that is deskhand's own process"),
        Policy::allow_only(vec!["Terminal".into()]),
    );
    assert_eq!(
        e.act("Terminal", &Action::Quit).unwrap_err(),
        ErrorCode::PolicyBlocked
    );
    let p = e.plan("Terminal", &Action::Quit).unwrap();
    assert_eq!(
        (p.verdict, p.code.as_deref()),
        (PlanVerdict::Refused, Some("policy_blocked")),
        "{p:?}"
    );
    assert_eq!(e.platform.quit_requests.get(), 0);
}

#[test]
fn a_quit_is_an_action_for_the_stop_the_budget_and_the_risky_gate() {
    // the person pressed Escape twice
    let mut e = engine();
    e.platform.press_escape_twice();
    assert_eq!(
        e.act("TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::Stopped
    );
    assert_eq!(e.platform.quit_requests.get(), 0);
    // one action a minute: a second quit is held back
    let mut e = Engine::new(
        FakePlatform::new("TextEdit").with_quit(FakeQuit::Stays),
        Policy::deny(vec![]),
    )
    .with_budgets(Budgets {
        actions_per_minute: Some(1),
        ..Budgets::default()
    });
    assert_eq!(
        e.act("TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::VerifyFailed
    );
    assert_eq!(
        e.act("TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::RateLimited
    );
    assert_eq!(e.platform.quit_requests.get(), 1);
    // the risky gate judges the only label a quit has: the app's name
    let mut e = Engine::new(FakePlatform::new("Send Money"), Policy::deny(vec![]))
        .with_risky(RiskyMode::Deny);
    assert_eq!(
        e.act("Send Money", &Action::Quit).unwrap_err(),
        ErrorCode::RiskyBlocked
    );
    assert_eq!(e.platform.quit_requests.get(), 0);
    let mut e = engine().with_risky(RiskyMode::Deny);
    assert!(
        e.act("TextEdit", &Action::Quit).is_ok(),
        "an ordinary name passes the gate"
    );
}

#[test]
fn quitting_the_app_in_front_is_not_a_focus_steal() {
    let mut e = engine();
    e.platform.set_frontmost("TextEdit");
    let o = e.act("TextEdit", &Action::Quit).unwrap();
    assert!(
        !o.focus_stolen,
        "the front moved because the app that had it is gone"
    );
    assert_eq!(e.metrics.focus_steals, 0);
    assert!(
        e.platform.focus_calls.borrow().is_empty(),
        "no focus watch was started that could hand the front 'back' to a dead app"
    );
}

#[test]
fn the_front_app_is_known_by_the_name_the_system_gives_it_not_only_the_one_asked_for() {
    // the process is `Code`, the app is asked for as `Visual Studio Code`
    let mut e = Engine::new(
        FakePlatform::new("Visual Studio Code").with_alias("Code"),
        Policy::deny(vec![]),
    );
    e.platform.set_frontmost("Code [pid 55]");
    assert!(
        !e.act("Visual Studio Code", &Action::Quit)
            .unwrap()
            .focus_stolen
    );
    assert_eq!(e.metrics.focus_steals, 0);
}

#[test]
fn quitting_an_app_in_the_background_is_watched_for_steals_like_any_action() {
    // a save sheet that pulls the app forward while it declines to quit is a steal, so the watch must be running
    let mut e = Engine::new(
        FakePlatform::new("TextEdit").with_quit(FakeQuit::Stays),
        Policy::deny(vec![]),
    );
    assert_eq!(e.platform.frontmost().as_deref(), Some("Terminal"));
    assert_eq!(
        e.act("TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::VerifyFailed
    );
    assert_eq!(
        e.platform.focus_calls.borrow().len(),
        1,
        "the focus watch ran"
    );
    assert_eq!(e.platform.focus_ends.get(), 1);
}

#[test]
fn a_dry_run_of_a_quit_asks_nothing_and_says_it_is_polite() {
    let mut e = engine();
    let p = e.plan("TextEdit", &Action::Quit).unwrap();
    assert_eq!(p.verdict, PlanVerdict::Would);
    assert!(
        p.summary.contains("quit") && p.notes.iter().any(|n| n.contains("never a force")),
        "{p:?}"
    );
    assert_eq!(e.platform.quit_requests.get(), 0);
    // the dry run is refused where the act would be
    let mut e = Engine::new(FakePlatform::new("Send Money"), Policy::deny(vec![]))
        .with_risky(RiskyMode::Deny);
    assert_eq!(
        e.plan("Send Money", &Action::Quit).unwrap().code.as_deref(),
        Some("risky_blocked")
    );
    let mut e = Engine::new(
        FakePlatform::new("TextEdit"),
        Policy::deny(vec!["TextEdit".into()]),
    );
    assert_eq!(
        e.plan("TextEdit", &Action::Quit).unwrap().code.as_deref(),
        Some("policy_blocked")
    );
    let mut e = engine();
    e.stop();
    assert_eq!(
        e.plan("TextEdit", &Action::Quit).unwrap().code.as_deref(),
        Some("stopped")
    );
}

#[test]
fn the_wire_and_the_audit_line_for_a_quit() {
    assert_eq!(crate::hub::describe(&Action::Quit), "quit");
}

fn hub(p: FakePlatform) -> (Hub<FakePlatform>, MemoryLog) {
    let log = MemoryLog::new();
    (
        Hub::new(
            Engine::new(p, Policy::deny(vec![])),
            Box::new(ManualClock::new(1_000_000)),
            Box::new(log.clone()),
        ),
        log,
    )
}

#[test]
fn through_the_daemon_a_quit_needs_a_lease_is_written_down_first_and_follows_the_session_policy() {
    let (mut h, log) = hub(FakePlatform::new("TextEdit"));
    let a = h.open_session("a", Policy::deny(vec![])).unwrap();
    assert_eq!(
        h.act(&a, "TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::NoLease
    );
    assert_eq!(h.platform().quit_requests.get(), 0);
    h.lease(&a, "TextEdit", None).unwrap();
    assert!(h.act(&a, "TextEdit", &Action::Quit).unwrap().verified);
    let r = log.records();
    let intent = r
        .iter()
        .position(|x| x.event == "act.request" && x.detail.as_deref() == Some("quit"))
        .expect("the intent was written");
    let done = r
        .iter()
        .position(|x| x.event == "act" && x.detail.as_deref() == Some("quit") && x.result == "ok")
        .expect("and the result");
    assert!(intent < done);
    // a session that may not touch the app may not quit it, and nothing is asked of the app
    let (mut h, _) = hub(FakePlatform::new("TextEdit"));
    let b = h
        .open_session("b", Policy::deny(vec!["TextEdit".into()]))
        .unwrap();
    assert_eq!(
        h.act(&b, "TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::PolicyBlocked
    );
    assert_eq!(h.platform().quit_requests.get(), 0);
    // another session's lease holds it off
    let (mut h, _) = hub(FakePlatform::new("TextEdit"));
    let (a, b) = (
        h.open_session("a", Policy::deny(vec![])).unwrap(),
        h.open_session("b", Policy::deny(vec![])).unwrap(),
    );
    h.lease(&a, "TextEdit", None).unwrap();
    assert!(matches!(
        h.act(&b, "TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::NoLease | ErrorCode::Locked
    ));
}

#[test]
fn through_the_daemon_the_app_that_runs_the_clients_process_is_never_quit() {
    // the daemon's own process chain says nothing about who is talking to it: the kernel says which process is on the
    // other end of the socket, and the client may name another process on top of that
    let session = |peer: Option<u32>, claimed: Option<u32>| {
        let (mut h, log) = hub(FakePlatform::new("Terminal").with_quit_protected_host(4242));
        let s = h
            .open_session_with("s", Policy::deny(vec![]), peer, claimed)
            .unwrap();
        h.lease(&s, "Terminal", None).unwrap();
        (h, s, log)
    };
    // the kernel's pid alone protects it, whatever the client says; the claimed pid alone adds protection too
    for (peer, claimed) in [
        (Some(4242), None),
        (Some(4242), Some(77)),
        (Some(4242), Some(4242)),
        (None, Some(4242)),
        (Some(77), Some(4242)),
    ] {
        let (mut h, s, log) = session(peer, claimed);
        assert_eq!(
            h.act(&s, "Terminal", &Action::Quit).unwrap_err(),
            ErrorCode::PolicyBlocked,
            "{peer:?} {claimed:?}"
        );
        assert_eq!(
            h.platform().quit_requests.get(),
            0,
            "nothing was asked of the app"
        );
        assert_eq!(
            h.plan(&s, "Terminal", &Action::Quit)
                .unwrap()
                .code
                .as_deref(),
            Some("policy_blocked"),
            "a dry run says so too"
        );
        assert!(log.records().iter().any(|x| x.event == "act"
            && x.detail.as_deref() == Some("quit")
            && x.result == "policy_blocked"));
    }
    // a lie can only add: a client that names another process cannot take the kernel's pid out of the set
    let (mut h, s, _) = session(Some(4242), Some(1));
    assert_eq!(
        h.act(&s, "Terminal", &Action::Quit).unwrap_err(),
        ErrorCode::PolicyBlocked,
        "claiming pid 1 did not remove 4242"
    );
    // neither says the app's process: not held back by it. A number that is not a process id is dropped
    for (peer, claimed) in [
        (Some(77), None),
        (None, None),
        (Some(77), Some(78)),
        (None, Some(0)),
        (None, Some(u32::MAX)),
    ] {
        let (mut h, s, _) = session(peer, claimed);
        assert!(
            h.act(&s, "Terminal", &Action::Quit).unwrap().verified,
            "{peer:?} {claimed:?}"
        );
    }
    for odd in [0, u32::MAX] {
        let (mut h, _) = hub(FakePlatform::new("Terminal").with_quit_protected_host(odd));
        let s = h
            .open_session_with("s", Policy::deny(vec![]), Some(odd), Some(odd))
            .unwrap();
        h.lease(&s, "Terminal", None).unwrap();
        assert!(
            h.act(&s, "Terminal", &Action::Quit).unwrap().verified,
            "{odd}"
        );
    }
    // one session's client is not another's
    let (mut h, a, _) = session(Some(4242), None);
    let b = h.open_session("b", Policy::deny(vec![])).unwrap();
    assert_eq!(
        h.act(&a, "Terminal", &Action::Quit).unwrap_err(),
        ErrorCode::PolicyBlocked
    );
    h.release(&a, "Terminal").unwrap();
    h.lease(&b, "Terminal", None).unwrap();
    assert!(
        h.act(&b, "Terminal", &Action::Quit).unwrap().verified,
        "b's client is not a's"
    );
}

#[test]
fn the_session_open_record_says_which_pid_was_used_and_whether_the_client_disagreed() {
    let detail = |peer, claimed| {
        let (mut h, log) = hub(FakePlatform::new("TextEdit"));
        h.open_session_with("agent", Policy::deny(vec![]), peer, claimed)
            .unwrap();
        log.records()
            .iter()
            .find(|r| r.event == "session.open")
            .and_then(|r| r.detail.clone())
            .unwrap()
    };
    assert_eq!(
        detail(Some(10), Some(10)),
        "name=agent peer_pid=10 claimed_pid=10"
    );
    assert_eq!(
        detail(Some(10), Some(99)),
        "name=agent peer_pid=10 claimed_pid=99 (differs from the kernel's: both are protected)"
    );
    assert_eq!(detail(Some(10), None), "name=agent peer_pid=10");
    assert_eq!(
        detail(None, Some(99)),
        "name=agent claimed_pid=99 (not confirmed by the kernel)"
    );
    assert_eq!(detail(None, None), "name=agent");
}

#[test]
fn a_session_name_cannot_forge_fields_of_the_audit_records() {
    let records = |name: &str| {
        let (mut h, log) = hub(FakePlatform::new("TextEdit"));
        let s = h
            .open_session_with(name, Policy::deny(vec![]), Some(10), None)
            .unwrap();
        h.close_session(&s);
        let r = log.records();
        let get = |e: &str| {
            r.iter()
                .find(|x| x.event == e)
                .and_then(|x| x.detail.clone())
                .unwrap()
        };
        (get("session.open"), get("session.close"))
    };
    // an ordinary name is written as it always was
    assert_eq!(
        records("agent"),
        ("name=agent peer_pid=10".into(), "name=agent".into())
    );
    assert_eq!(
        records("plugin:word-count").0,
        "name=plugin:word-count peer_pid=10"
    );
    // a name that carries what looks like another field is quoted, so it stays one value
    assert_eq!(
        records("x peer_pid=1").0,
        "name=\"x peer_pid=1\" peer_pid=10"
    );
    assert_eq!(records("x peer_pid=1").1, "name=\"x peer_pid=1\"");
    for hostile in [
        "a\nb",
        "a\"b",
        "a\u{202e}b",
        "a=b",
        "a b",
        "a\u{0}b",
        "peer_pid=1 claimed_pid=2",
    ] {
        let (open, close) = records(hostile);
        assert!(
            open.starts_with("name=\"")
                && open.ends_with("\" peer_pid=10")
                && close.starts_with("name=\"")
                && close.ends_with('"'),
            "{hostile:?}: {open}"
        );
        assert!(
            !open.contains('\n') && !open.chars().any(char::is_control),
            "{hostile:?}: {open:?}"
        );
        // exactly one unquoted peer_pid= in the record, the real one
        let unquoted: String = open.split_once("\" ").map_or("", |x| x.1).to_string();
        assert_eq!(unquoted, "peer_pid=10", "{hostile:?}: {open}");
    }
}

#[test]
fn a_clients_process_that_changes_or_dies_leaves_every_chain_it_was_protected_by_in_place() {
    let (mut h, log) = hub(FakePlatform::new("Terminal").with_quit_protected_host(4242));
    let s = h
        .open_session_with("s", Policy::deny(vec![]), Some(77), None)
        .unwrap();
    h.lease(&s, "Terminal", None).unwrap();
    // at open the peer was 77, which protects nothing; on a later call the kernel names another process (the socket was
    // handed on): that one is protected from then on, and so is the first
    h.note_session_peer(&s, Some(4242));
    assert_eq!(
        h.act(&s, "Terminal", &Action::Quit).unwrap_err(),
        ErrorCode::PolicyBlocked
    );
    // and when the peer is gone (no answer) or the old one is back, nothing already protected is dropped
    h.note_session_peer(&s, None);
    h.note_session_peer(&s, Some(77));
    assert_eq!(
        h.act(&s, "Terminal", &Action::Quit).unwrap_err(),
        ErrorCode::PolicyBlocked
    );
    // a new pid is written down once, and numbers that are not process ids are ignored
    h.note_session_peer(&s, Some(4242));
    h.note_session_peer(&s, Some(0));
    h.note_session_peer(&s, Some(u32::MAX));
    let peers: Vec<_> = log
        .records()
        .into_iter()
        .filter(|r| r.event == "session.peer")
        .map(|r| r.detail.unwrap())
        .collect();
    assert_eq!(peers, ["peer_pid=4242 (the kernel now names another process on this socket; both are protected)"]);
    // an unknown session is nothing to note
    h.note_session_peer("nope", Some(5));
}

#[test]
fn rotating_the_peer_past_the_cap_never_evicts_a_protected_pid_and_then_refuses_every_quit() {
    // the host runs process 1000 (the peer at open) and 1001 (named by the client); the app being quit is protected for 1000
    let (mut h, log) = hub(FakePlatform::new("Terminal").with_quit_protected_host(1000));
    let s = h
        .open_session_with("s", Policy::deny(vec![]), Some(1000), Some(1001))
        .unwrap();
    h.lease(&s, "Terminal", None).unwrap();
    // up to the cap every new process is kept, and none is lost: 2 at open, 6 more
    for p in 2000..2006 {
        h.note_session_peer(&s, Some(p));
    }
    assert_eq!(
        h.session_host_pids(&s),
        [1000, 1001, 2000, 2001, 2002, 2003, 2004, 2005]
    );
    assert!(!h.session_host_saturated(&s), "at the cap is not past it");
    // a client that forks children that each write to the socket rotates the peer far past the cap
    for p in 3000..3100 {
        h.note_session_peer(&s, Some(p));
    }
    let kept = h.session_host_pids(&s);
    assert_eq!(kept.len(), 8, "nothing was added past the cap");
    assert_eq!(
        &kept[..2],
        [1000, 1001],
        "the open-time peer and the claimed pid are kept for good: {kept:?}"
    );
    assert!(h.session_host_saturated(&s));
    // the saturation is written down once, with the reason
    let sat: Vec<_> = log
        .records()
        .into_iter()
        .filter(|r| {
            r.event == "session.peer"
                && r.detail
                    .as_deref()
                    .is_some_and(|d| d.contains("host_chain_saturated"))
        })
        .collect();
    assert_eq!(sat.len(), 1, "once, not once per pid");
    assert!(sat[0]
        .detail
        .as_deref()
        .unwrap()
        .contains("quit_app is refused for this session"));
    // from then on a quit is refused for this session, whatever app it is for, and nothing is asked of the app
    assert_eq!(h.act(&s, "Terminal", &Action::Quit).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(h.platform().quit_requests.get(), 0);
    let p = h.plan(&s, "Terminal", &Action::Quit).unwrap();
    assert_eq!(
        p.code.as_deref(),
        Some("policy_blocked"),
        "the dry run says so too: {p:?}"
    );
    assert!(p.summary.contains("host_chain_saturated"), "{}", p.summary);
    // everything else keeps working in that session, and so does a quit in another session
    assert!(h.act(&s, "Terminal", &click("0.0")).is_ok());
    assert!(h
        .capability(&s, &zoom("Terminal", 0.0, 0.0, 100.0, 100.0))
        .is_ok());
    let other = h.open_session("other", Policy::deny(vec![])).unwrap();
    h.release(&s, "Terminal").unwrap();
    h.lease(&other, "Terminal", None).unwrap();
    assert!(
        h.act(&other, "Terminal", &Action::Quit).unwrap().verified,
        "a session that did not saturate is not held back"
    );
}

#[test]
fn a_saturated_session_is_refused_even_for_an_app_nothing_protected_and_says_why() {
    let (mut h, _) = hub(FakePlatform::new("TextEdit"));
    let s = h
        .open_session_with("s", Policy::deny(vec![]), Some(10), None)
        .unwrap();
    h.lease(&s, "TextEdit", None).unwrap();
    for p in 100..120 {
        h.note_session_peer(&s, Some(p));
    }
    assert!(h.session_host_saturated(&s));
    assert_eq!(
        h.act(&s, "TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::PolicyBlocked
    );
    let rec = h.take_detail().unwrap_or_default();
    assert!(
        rec.contains("protected_app:") && rec.contains("host_chain_saturated"),
        "{rec}"
    );
    // pids that are not process ids, and ones already seen, never saturate a session
    let (mut h, _) = hub(FakePlatform::new("TextEdit"));
    let s = h
        .open_session_with("s", Policy::deny(vec![]), Some(10), None)
        .unwrap();
    for _ in 0..50 {
        h.note_session_peer(&s, Some(10));
        h.note_session_peer(&s, Some(0));
        h.note_session_peer(&s, Some(u32::MAX));
        h.note_session_peer(&s, None);
    }
    assert!(!h.session_host_saturated(&s));
}

#[test]
fn system_components_are_never_quit_by_name_or_alias_whatever_the_policy() {
    for (asked, alias) in [
        ("Finder", None),
        ("finder.app", None),
        ("Some Process", Some("Dock")),
        ("System Settings", None),
    ] {
        let mut p = FakePlatform::new(asked);
        if let Some(a) = alias {
            p = p.with_alias(a);
        }
        let mut e = Engine::new(p, Policy::allow_only(vec![asked.into()])).with_budgets(Budgets {
            actions_per_minute: Some(1),
            ..Budgets::default()
        });
        assert_eq!(
            e.act(asked, &Action::Quit).unwrap_err(),
            ErrorCode::PolicyBlocked,
            "{asked}"
        );
        assert!(
            e.take_detail().unwrap().starts_with("protected_app:"),
            "{asked}"
        );
        assert_eq!(e.platform.quit_requests.get(), 0);
        assert_eq!(
            e.plan(asked, &Action::Quit).unwrap().code.as_deref(),
            Some("policy_blocked"),
            "the dry run says so"
        );
        assert!(
            e.act(asked, &click("0.0")).is_ok(),
            "{asked}: the refusal cost no action token, and other actions in it are not affected"
        );
    }
    // but the same name is only protected for a quit, and an ordinary app is not
    let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
    assert!(e.act("TextEdit", &Action::Quit).is_ok());
}

#[test]
fn a_quit_the_system_would_not_take_is_a_conflict_and_a_stop_during_the_wait_is_a_stop() {
    let mut e = Engine::new(
        FakePlatform::new("TextEdit").with_quit(FakeQuit::Declined),
        Policy::deny(vec![]),
    );
    assert_eq!(
        e.act("TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::Conflict
    );
    assert!(e
        .take_detail()
        .unwrap()
        .contains("did not accept the quit request"));
    let mut e = Engine::new(
        FakePlatform::new("TextEdit").with_quit(FakeQuit::StoppedWhileWaiting),
        Policy::deny(vec![]),
    );
    assert_eq!(
        e.act("TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::Stopped
    );
    assert!(e.take_detail().unwrap().contains("had already been sent"));
}

#[test]
fn the_platform_is_asked_with_the_same_hosts_the_engine_judged() {
    let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
    e.set_actor_host(vec![5, 6]);
    e.act("TextEdit", &Action::Quit).unwrap();
    assert_eq!(
        *e.platform.quit_hosts.borrow(),
        vec![vec![5, 6]],
        "the platform repeats its check with the session's chain, not with none"
    );
}

#[test]
fn a_refused_quit_is_written_to_the_audit_log_with_its_reason_code() {
    let (mut h, log) =
        hub(FakePlatform::new("TextEdit").with_quit_protected("that app is running this agent"));
    let a = h.open_session("a", Policy::deny(vec![])).unwrap();
    h.lease(&a, "TextEdit", None).unwrap();
    assert_eq!(
        h.act(&a, "TextEdit", &Action::Quit).unwrap_err(),
        ErrorCode::PolicyBlocked
    );
    assert!(log.records().iter().any(|x| x.event == "act"
        && x.detail.as_deref() == Some("quit")
        && x.result == "policy_blocked"));
}

// ---------------------------------------------------------------- list_apps

#[test]
fn app_infos_are_the_apps_with_what_is_known_of_them_under_the_same_policy() {
    let info = AppInfo::named("TextEdit")
        .with_bundle_id("com.apple.TextEdit")
        .with_pid(412)
        .with_windows(2);
    let mut e = Engine::new(
        FakePlatform::new("TextEdit").with_info(info.clone()),
        Policy::deny(vec![]),
    );
    assert_eq!(e.app_infos().unwrap(), vec![info.clone()]);
    assert_eq!(
        e.apps().unwrap(),
        ["TextEdit"],
        "the plain list is unchanged"
    );
    // a backend that knows only names gives names
    let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
    assert_eq!(e.app_infos().unwrap(), vec![AppInfo::named("TextEdit")]);
    // a denied app is not offered, with or without details
    let mut e = Engine::new(
        FakePlatform::new("TextEdit").with_info(info),
        Policy::deny(vec!["TextEdit".into()]),
    );
    assert!(e.app_infos().unwrap().is_empty());
    assert_eq!(e.metrics.policy_blocks, 0, "a listing is not an attempt");
}

#[test]
fn through_the_daemon_each_session_sees_only_the_apps_its_own_policy_allows() {
    let (mut h, log) =
        hub(FakePlatform::new("TextEdit").with_info(AppInfo::named("TextEdit").with_pid(5)));
    let a = h.open_session("a", Policy::deny(vec![])).unwrap();
    let b = h
        .open_session("b", Policy::deny(vec!["TextEdit".into()]))
        .unwrap();
    assert_eq!(
        h.app_infos(&a).unwrap(),
        vec![AppInfo::named("TextEdit").with_pid(5)]
    );
    assert!(h.app_infos(&b).unwrap().is_empty());
    assert_eq!(h.app_infos("nope").unwrap_err(), ErrorCode::NoSession);
    assert!(log
        .records()
        .iter()
        .any(|x| x.event == "apps" && x.result == "ok"));
}

struct NamesOnly;
impl Api for NamesOnly {
    fn tree(&mut self, _: &str) -> Result<Node, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    fn act(&mut self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> {
        Ok(vec![])
    }
    fn metrics(&mut self) -> Result<Metrics, ErrorCode> {
        Ok(Metrics::default())
    }
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> {
        Ok(vec!["B".into(), "A".into()])
    }
    fn set_approval_id(&mut self, _: Option<String>) {}
    fn approval_notice(&mut self) -> Option<crate::ApprovalNotice> {
        None
    }
}

#[test]
fn a_backend_that_only_lists_names_still_answers_app_infos() {
    assert_eq!(
        NamesOnly.app_infos().unwrap(),
        vec![AppInfo::named("B"), AppInfo::named("A")]
    );
}

// ---------------------------------------------------------------- frontmost and several instances (R3.5)

fn two_textedits() -> FakePlatform {
    FakePlatform::new("TextEdit").with_instances(&[101, 202])
}

#[test]
fn each_running_instance_is_listed_with_its_place_pid_and_whether_it_is_in_front() {
    let mut e = Engine::new(two_textedits().with_front_instance(202), Policy::deny(vec![]));
    assert_eq!(
        e.app_infos().unwrap(),
        vec![
            AppInfo::named("TextEdit").with_pid(101).with_instance(1).with_frontmost(false),
            AppInfo::named("TextEdit").with_pid(202).with_instance(2).with_frontmost(true),
        ],
        "two entries, not one: the listing never folds instances of one name together"
    );
    // the plain list is still the names, once each
    assert_eq!(e.apps().unwrap(), ["TextEdit"]);
    // one running instance: no instance number, and the flag as the backend says it
    let mut e = Engine::new(FakePlatform::new("TextEdit").with_instances(&[7]).with_front_instance(7), Policy::deny(vec![]));
    assert_eq!(e.app_infos().unwrap(), vec![AppInfo::named("TextEdit").with_pid(7).with_frontmost(true)]);
}

#[test]
fn a_name_that_matches_two_instances_is_refused_with_their_pids_and_nothing_is_done() {
    let mut e = Engine::new(two_textedits(), Policy::deny(vec![]));
    let said = |e: &mut Engine<FakePlatform>| e.take_detail().unwrap_or_default();
    assert_eq!(e.tree("TextEdit").unwrap_err(), ErrorCode::NotFound);
    let d = said(&mut e);
    assert!(d.contains("ambiguous_app") && d.contains("101") && d.contains("202") && d.contains("TextEdit#101"), "{d}");
    assert_eq!(e.act("TextEdit", &Action::TypeText("x".into())).unwrap_err(), ErrorCode::NotFound);
    assert!(said(&mut e).contains("202"), "an action says so too");
    assert_eq!(e.act("TextEdit", &Action::Activate).unwrap_err(), ErrorCode::NotFound);
    assert!(said(&mut e).contains("101"));
    assert_eq!(e.capability(&zoom("TextEdit", 0.0, 0.0, 10.0, 10.0)).unwrap_err(), ErrorCode::NotFound);
    assert!(said(&mut e).contains("ambiguous_app"), "a capability too");
    assert_eq!(e.platform.zoom_requests.borrow().len(), 0, "nothing reached the app");
}

#[test]
fn naming_the_pid_reaches_that_one_instance() {
    let mut e = Engine::new(two_textedits(), Policy::deny(vec![]));
    assert!(e.tree("TextEdit#101").is_ok());
    assert!(e.tree("TextEdit#202").is_ok());
    assert!(e.capability(&zoom("TextEdit#202", 0.0, 0.0, 10.0, 10.0)).is_ok());
    // a pid that is not an instance of this app (reused, or another app's) reaches nothing, and the refusal lists the real ones
    assert_eq!(e.tree("TextEdit#303").unwrap_err(), ErrorCode::NotFound);
    assert_eq!(e.tree("Other#101").unwrap_err(), ErrorCode::NotFound);
    // an app with a single instance is reached by its name and by its pid
    let mut one = Engine::new(FakePlatform::new("TextEdit").with_instances(&[7]), Policy::deny(vec![]));
    assert!(one.tree("TextEdit").is_ok());
    assert!(one.tree("TextEdit#7").is_ok());
    assert_eq!(one.tree("TextEdit#8").unwrap_err(), ErrorCode::NotFound);
}

#[test]
fn the_policy_judges_an_instance_by_the_name_of_its_app() {
    // a deny of the app reaches every instance, running or not, and is judged before anything is looked up
    for asked in ["TextEdit", "TextEdit#101", "TextEdit#999"] {
        let mut e = Engine::new(two_textedits(), Policy::deny(vec!["TextEdit".into()]));
        assert_eq!(e.tree(asked).unwrap_err(), ErrorCode::PolicyBlocked, "{asked}");
        assert_eq!(e.act(asked, &Action::Activate).unwrap_err(), ErrorCode::PolicyBlocked, "{asked}");
    }
    // a deny written for one instance holds that one only
    let mut e = Engine::new(two_textedits(), Policy::deny(vec!["TextEdit#101".into()]));
    assert_eq!(e.tree("TextEdit#101").unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(e.tree("TextEdit#202").is_ok());
    // an allow of the app lets an instance of it through, and nothing else's
    let mut e = Engine::new(two_textedits().with_own_name("TextEdit"), Policy::allow_only(vec!["TextEdit".into()]));
    assert!(e.tree("TextEdit#202").is_ok());
    assert_eq!(e.tree("Calculator#202").unwrap_err(), ErrorCode::PolicyBlocked);
    // the listing shows the instances the policy allows, judged like the calls
    let mut e = Engine::new(two_textedits(), Policy::deny(vec!["TextEdit".into()]));
    assert!(e.app_infos().unwrap().is_empty());
    let mut e = Engine::new(two_textedits(), Policy::deny(vec!["TextEdit#202".into()]));
    assert_eq!(e.app_infos().unwrap().iter().filter_map(|i| i.pid).collect::<Vec<_>>(), [101], "the denied instance is not offered");
}

#[test]
fn a_rule_for_one_instance_also_holds_the_bare_name_that_would_reach_it() {
    // the bare name reaches whichever instance runs; it is not judged by a process nobody looked up, so it is refused
    let mut e = Engine::new(FakePlatform::new("TextEdit").with_instances(&[101]), Policy::deny(vec!["TextEdit#101".into()]));
    assert_eq!(e.tree("TextEdit").unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(e.act("TextEdit", &Action::Activate).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(e.tree("TextEdit#101").unwrap_err(), ErrorCode::PolicyBlocked);
    // the other instance is still the one the rule does not name
    let mut e = Engine::new(two_textedits(), Policy::deny(vec!["TextEdit#101".into()]));
    assert!(e.tree("TextEdit#202").is_ok());
}

#[test]
fn a_rule_written_for_one_instance_by_another_name_of_the_app_holds_it() {
    let p = || FakePlatform::new("MSTeams").with_alias("Microsoft Teams").with_instances(&[5, 6]);
    let mut e = Engine::new(p(), Policy::deny(vec!["Microsoft Teams#5".into()]));
    assert_eq!(e.tree("MSTeams#5").unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(e.tree("MSTeams#6").is_ok(), "the other instance is not named by the rule");
    // an ask rule written that way holds it too
    let ask = AskRules { apps: vec!["Microsoft Teams#5".into()], ..Default::default() };
    let mut e = Engine::new(p(), Policy::deny(vec![]).with_ask(ask));
    assert!(matches!(e.act("MSTeams#5", &Action::Activate), Err(ErrorCode::ApprovalRequired | ErrorCode::ApprovalDenied)));
    assert!(e.act("MSTeams#6", &Action::Activate).is_ok());
}

#[test]
fn a_lease_on_an_app_is_a_lease_on_every_instance_of_it() {
    let (mut h, _log) = hub(two_textedits());
    let a = h.open_session("a", Policy::deny(vec![])).unwrap();
    let b = h.open_session("b", Policy::deny(vec![])).unwrap();
    h.lease(&a, "TextEdit", None).unwrap();
    // the second session cannot take the app by naming one of its instances, nor act on one
    assert_eq!(h.lease(&b, "TextEdit#101", None).unwrap_err(), ErrorCode::Locked);
    assert_eq!(h.act(&b, "TextEdit#101", &Action::Activate).unwrap_err(), ErrorCode::NoLease);
    // the holder acts on an instance under its lease
    assert!(h.act(&a, "TextEdit#101", &Action::Activate).is_ok());
    // and the other way round: a lease taken through an instance is the app's
    h.release(&a, "TextEdit").unwrap();
    h.lease(&b, "TextEdit#202", None).unwrap();
    assert_eq!(h.lease(&a, "TextEdit", None).unwrap_err(), ErrorCode::Locked);
    assert_eq!(h.act(&a, "TextEdit#101", &Action::Activate).unwrap_err(), ErrorCode::NoLease);
}

#[test]
fn an_ask_rule_for_an_app_also_holds_its_instances() {
    // nobody is connected to approve, so a held action is refused (ask fails closed); an action nothing holds runs
    let ask = AskRules { apps: vec!["TextEdit".into()], ..Default::default() };
    let mut e = Engine::new(two_textedits(), Policy::deny(vec![]).with_ask(ask));
    assert!(matches!(e.act("TextEdit#101", &Action::Activate), Err(ErrorCode::ApprovalRequired | ErrorCode::ApprovalDenied)));
    let other = AskRules { apps: vec!["Calculator".into()], ..Default::default() };
    let mut e = Engine::new(two_textedits(), Policy::deny(vec![]).with_ask(other));
    assert!(e.act("TextEdit#101", &Action::Activate).is_ok());
}

#[test]
fn through_the_daemon_an_ambiguous_name_says_which_pids() {
    let (mut h, _log) = hub(two_textedits());
    let a = h.open_session("a", Policy::deny(vec![])).unwrap();
    assert_eq!(h.tree(&a, "TextEdit").unwrap_err(), ErrorCode::NotFound);
    let d = h.take_detail().unwrap_or_default();
    assert!(d.contains("101") && d.contains("202"), "{d}");
    assert!(h.tree(&a, "TextEdit#202").is_ok());
    assert_eq!(h.app_infos(&a).unwrap().len(), 2);
}

// ---------------------------------------------------------------- every sibling path

/// The checks that apply to every kind of read are applied to a zoom too: taint, shadow and the trust ledger.
#[test]
fn a_zoom_counts_as_reading_the_app_for_the_taint_guard() {
    let desk = FakeDesktop::new()
        .with("Mail", FakePlatform::new("Mail"))
        .with("Terminal", FakePlatform::new("Terminal"));
    let mut e = Engine::new(desk, Policy::deny(vec![])).with_taint(TaintConfig {
        mode: TaintMode::Enforce,
        ..Default::default()
    });
    e.capability(&zoom("Mail", 0.0, 0.0, 100.0, 100.0)).unwrap();
    assert_eq!(
        e.act("Terminal", &Action::TypeText("x".into()))
            .unwrap_err(),
        ErrorCode::Tainted,
        "what a zoom of a mail window shows is other people's text"
    );
    assert_eq!(
        e.act("Terminal", &Action::Quit).unwrap_err(),
        ErrorCode::Tainted,
        "and a tainted session may not quit another app either"
    );
    assert_eq!(e.platform.app("Terminal").unwrap().quit_requests.get(), 0);
}
