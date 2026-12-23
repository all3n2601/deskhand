//! Window management through the engine and the hub (R3.6): every gate in its order, the self-heal by title,
//! the read-back and what a refusal says. The pure rules are tested in `window`; the platform is the fake's
//! windows, which can ignore a write, clamp a size, refuse an operation or show a change late.
use crate::*;

fn windows() -> Vec<FakeWindow> {
    vec![
        FakeWindow::new("Notes").at(0, 25, 500, 400),
        FakeWindow::new("Report").at(50, 50, 600, 500).main(),
        FakeWindow::new("Delete everything?").at(80, 80, 400, 300),
    ]
}
fn app() -> FakePlatform { FakePlatform::new("App").with_windows(windows()) }
fn engine() -> Engine<FakePlatform> { Engine::new(app(), Policy::deny(vec![])) }
fn op(id: &str, op: WindowOp) -> Action { Action::Window { id: id.into(), title: None, op } }
fn mv(id: &str, x: i32, y: i32) -> Action { op(id, WindowOp::Move { x, y }) }
fn list<P: Platform>(e: &mut Engine<P>, app: &str) -> Result<Vec<WindowInfo>, ErrorCode> {
    match e.capability(&Capability::Windows { app: app.into() })? { CapResult::Windows { windows } => Ok(windows), other => panic!("{other:?}") }
}
fn writes(e: &Engine<FakePlatform>) -> usize { e.platform.window_writes.borrow().len() }
fn titles(e: &Engine<FakePlatform>) -> Vec<String> { e.platform.window_state().into_iter().map(|w| w.title).collect() }
fn at(e: &Engine<FakePlatform>, title: &str) -> (i32, i32, i32, i32) {
    let b = e.platform.window_state().into_iter().find(|w| w.title == title).unwrap().bounds.unwrap();
    (b.x, b.y, b.w, b.h)
}

#[test]
fn windows_are_listed_and_each_operation_is_done_and_read_back() {
    let mut e = engine();
    let ws = list(&mut e, "App").unwrap();
    assert_eq!(ws.iter().map(|w| (w.id.as_str(), w.title.as_str())).collect::<Vec<_>>(), [("0", "Notes"), ("1", "Report"), ("2", "Delete everything?")]);
    assert!(ws[1].main && !ws[0].main);
    // each operation ends as asked, is verified and goes through accessibility
    type Holds = Box<dyn Fn(&WindowInfo) -> bool>;
    let table: Vec<(Action, Holds)> = vec![
        (mv("0", 300, 40), Box::new(|w| w.bounds.map(|b| (b.x, b.y)) == Some((300, 40)))),
        (op("0", WindowOp::Resize { w: 320, h: 240 }), Box::new(|w| w.bounds.map(|b| (b.w, b.h)) == Some((320, 240)))),
        (op("0", WindowOp::Minimize), Box::new(|w| w.minimized && !w.on_screen)),
        (op("0", WindowOp::Restore), Box::new(|w| !w.minimized && w.on_screen)),
        (op("0", WindowOp::Fullscreen), Box::new(|w| w.fullscreen)),
        (op("0", WindowOp::ExitFullscreen), Box::new(|w| !w.fullscreen)),
        (op("0", WindowOp::Raise), Box::new(|w| w.main && w.focused)),
    ];
    for (action, holds) in table {
        let o = e.act("App", &action).unwrap_or_else(|c| panic!("{action:?}: {c}"));
        assert!(o.verified && o.delivery.as_deref() == Some("ax"), "{action:?}: {o:?}");
        assert!(holds(&e.platform.window_state()[0]), "{action:?}: {:?}", e.platform.window_state()[0]);
    }
    assert_eq!(e.act("App", &op("0", WindowOp::Close)).unwrap().summary, "closed window [0] \"Notes\"; verified");
    assert_eq!(titles(&e), ["Report", "Delete everything?"]);
    assert_eq!((e.metrics.actions, e.metrics.verify_failures), (8, 0));
}

#[test]
fn a_window_operation_is_an_action_not_a_press_and_never_asks_for_the_front() {
    assert!(!op("0", WindowOp::Raise).wants_front() && !mv("0", 1, 1).wants_front(), "a raise does not activate the app");
    let mut e = engine();
    e.act("App", &op("1", WindowOp::Raise)).unwrap();
    assert_eq!(e.platform.focus_calls.borrow().len(), 1, "the focus guard watched it like any action that is not meant to take the front");
}

#[test]
fn an_unreadable_operation_is_invalid_input_before_anything_is_read_or_written() {
    let mut e = engine();
    for bad in [mv("0", 99_999, 0), op("0", WindowOp::Resize { w: 49, h: 100 }), op("0", WindowOp::Resize { w: 100, h: 20_001 }), op("0", WindowOp::Resize { w: -5, h: 100 })] {
        assert_eq!(e.act("App", &bad).unwrap_err(), ErrorCode::InvalidInput, "{bad:?}");
        assert!(e.take_detail().unwrap().contains("must be between"), "{bad:?}");
    }
    assert_eq!((writes(&e), e.metrics.heal_reads), (0, 0));
}

#[test]
fn an_unknown_window_or_app_is_not_found_and_changes_nothing() {
    let mut e = engine();
    assert_eq!(e.act("App", &mv("7", 0, 0)).unwrap_err(), ErrorCode::NotFound);
    assert!(e.take_detail().unwrap().contains("no window with id 7"));
    assert_eq!(e.act("Nope", &mv("0", 0, 0)).unwrap_err(), ErrorCode::NotFound);
    assert_eq!(list(&mut e, "Nope").unwrap_err(), ErrorCode::NotFound);
    assert_eq!(writes(&e), 0);
}

// ---------------------------------------------------------------- the gates

#[test]
fn the_policy_blocks_listing_and_acting_on_a_denied_app() {
    for deny in ["App", "app"] {
        let mut e = Engine::new(app(), Policy::deny(vec![deny.into()]));
        assert_eq!(list(&mut e, "App").unwrap_err(), ErrorCode::PolicyBlocked, "{deny}");
        assert_eq!(e.act("App", &mv("0", 1, 1)).unwrap_err(), ErrorCode::PolicyBlocked, "{deny}");
        assert_eq!(e.plan("App", &mv("0", 1, 1)).unwrap().code.as_deref(), Some("policy_blocked"), "a dry run is refused the same way, unread");
        assert_eq!(writes(&e), 0);
    }
    let mut allow = Engine::new(app(), Policy::allow_only(vec!["Other".into()]));
    assert_eq!(allow.act("App", &mv("0", 1, 1)).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(Engine::new(app(), Policy::allow_only(vec!["App".into()])).act("App", &mv("0", 1, 1)).is_ok());
}

#[test]
fn a_user_stop_refuses_every_operation_and_a_dry_run_says_so_but_the_list_still_reads() {
    let mut e = engine();
    e.platform.press_escape_twice();
    assert_eq!(e.act("App", &op("0", WindowOp::Close)).unwrap_err(), ErrorCode::Stopped);
    assert_eq!(e.plan("App", &mv("0", 1, 1)).unwrap().code.as_deref(), Some("stopped"));
    assert_eq!(list(&mut e, "App").unwrap().len(), 3, "reads still work");
    for a in [op("0", WindowOp::Raise), mv("0", 1, 1), op("0", WindowOp::Minimize), op("0", WindowOp::Fullscreen)] {
        assert_eq!(e.act("App", &a).unwrap_err(), ErrorCode::Stopped, "{a:?}");
    }
    assert_eq!(writes(&e), 0);
}

#[test]
fn an_operation_costs_one_action_and_a_list_is_a_read_against_the_budgets() {
    let clock = ManualClock::new(0);
    let mut e = Engine::new(app(), Policy::deny(vec![])).with_clock(Box::new(clock.clone())).with_budgets(Budgets { actions_per_minute: Some(1), read_bytes_per_minute: Some(10), ..Budgets::default() });
    assert!(list(&mut e, "App").is_ok());
    assert_eq!(list(&mut e, "App").unwrap_err(), ErrorCode::RateLimited, "the first list put the session in debt");
    assert!(e.act("App", &mv("0", 5, 5)).is_ok());
    assert_eq!(e.act("App", &mv("0", 6, 6)).unwrap_err(), ErrorCode::RateLimited);
    assert!(e.take_detail().is_some());
    assert_eq!(writes(&e), 1, "the refused one reached no app");
    // an attempt that fails still cost its token
    let mut e = Engine::new(app(), Policy::deny(vec![])).with_clock(Box::new(clock)).with_budgets(Budgets { actions_per_minute: Some(1), ..Budgets::default() });
    assert_eq!(e.act("App", &mv("9", 0, 0)).unwrap_err(), ErrorCode::NotFound);
    assert_eq!(e.act("App", &mv("0", 0, 0)).unwrap_err(), ErrorCode::RateLimited);
}

#[test]
fn the_person_using_the_keyboard_holds_every_operation_back_and_nothing_is_changed() {
    let mut e = engine();
    e.platform.user_busy.set(true);
    for a in [op("0", WindowOp::Raise), mv("0", 1, 1), op("0", WindowOp::Resize { w: 100, h: 100 }), op("0", WindowOp::Minimize), op("0", WindowOp::Close), op("0", WindowOp::Fullscreen)] {
        assert_eq!(e.act("App", &a).unwrap_err(), ErrorCode::UserActive, "{a:?}");
    }
    assert_eq!(writes(&e), 0);
    e.platform.user_busy.set(false);
    assert!(e.act("App", &mv("0", 1, 1)).is_ok(), "and it goes through once they stop");
}

fn desk() -> FakeDesktop {
    FakeDesktop::new()
        .with("Mail", FakePlatform::new("Mail").with_windows(vec![FakeWindow::new("Inbox").main(), FakeWindow::new("Delete draft?").at(10, 10, 300, 200)]))
        .with("Terminal", FakePlatform::new("Terminal").with_windows(vec![FakeWindow::new("zsh").main()]))
}
fn taint(mode: TaintMode) -> Engine<FakeDesktop> { Engine::new(desk(), Policy::deny(vec![])).with_taint(TaintConfig { mode, ..Default::default() }) }
fn desk_writes(e: &Engine<FakeDesktop>, app: &str) -> usize { e.platform.app(app).unwrap().window_writes.borrow().len() }

#[test]
fn a_window_operation_in_another_app_is_refused_once_the_session_read_untrusted_text() {
    for (name, read) in [
        ("a tree read", Box::new(|e: &mut Engine<FakeDesktop>| { e.tree("Mail").unwrap(); }) as Box<dyn Fn(&mut Engine<FakeDesktop>)>),
        ("a window list (the titles are the app's text)", Box::new(|e| { list(e, "Mail").unwrap(); })),
    ] {
        let mut e = taint(TaintMode::Enforce);
        read(&mut e);
        for a in [mv("0", 1, 1), op("0", WindowOp::Close), op("0", WindowOp::Raise), op("0", WindowOp::Fullscreen)] {
            assert_eq!(e.act("Terminal", &a).unwrap_err(), ErrorCode::Tainted, "{name}: {a:?}");
        }
        assert_eq!(desk_writes(&e, "Terminal"), 0, "{name}");
        assert_eq!(e.metrics.actions, 0, "{name}: refused before it cost anything");
        // acting inside the tainted app is allowed
        assert!(e.act("Mail", &mv("0", 3, 3)).is_ok(), "{name}");
        // reading is never refused
        assert!(list(&mut e, "Terminal").is_ok(), "{name}");
    }
    let mut e = taint(TaintMode::Off);
    list(&mut e, "Mail").unwrap();
    assert!(e.act("Terminal", &mv("0", 1, 1)).is_ok(), "the guard is off by default");
}

#[test]
fn what_an_operation_shows_of_the_apps_text_counts_as_reading_it() {
    // a session that never read Mail, but whose window move quoted a Mail window title, has seen Mail's text
    let mut e = taint(TaintMode::Enforce);
    assert!(e.act("Mail", &mv("0", 3, 3)).unwrap().summary.contains("\"Inbox\""));
    assert_eq!(e.act("Terminal", &mv("0", 1, 1)).unwrap_err(), ErrorCode::Tainted);
}

#[test]
fn a_dry_run_that_quotes_a_title_counts_as_reading_the_app() {
    let mut e = taint(TaintMode::Enforce);
    let p = e.plan("Mail", &mv("0", 1, 1)).unwrap();
    assert!(p.summary.contains("\"Inbox\""), "{}", p.summary);
    assert_eq!(e.act("Terminal", &mv("0", 1, 1)).unwrap_err(), ErrorCode::Tainted, "the plan showed the session a Mail window's title");
}

#[test]
fn warn_mode_lets_a_window_operation_through_with_a_note() {
    let mut e = taint(TaintMode::Warn);
    list(&mut e, "Mail").unwrap();
    let o = e.act("Terminal", &mv("0", 1, 1)).unwrap();
    assert!(o.summary.contains("taint warning"), "{}", o.summary);
    assert_eq!(desk_writes(&e, "Terminal"), 1);
}

#[test]
fn under_the_risky_gate_a_close_is_judged_by_the_window_title_and_its_close_buttons_label() {
    let mk = |gate| Engine::new(
        FakePlatform::new("App").with_windows(vec![
            FakeWindow::new("Delete 3 files?").at(0, 0, 300, 200),
            FakeWindow::new("Untitled").at(10, 10, 300, 200).close_label("Delete"),
            FakeWindow::new("Untitled").at(20, 20, 300, 200).close_label("close button"),
            FakeWindow::new("Send Message").at(30, 30, 300, 200),
        ]), Policy::deny(vec![])).with_risky(gate);
    let mut e = mk(RiskyMode::Deny);
    for id in ["0", "1", "3"] {
        assert_eq!(e.act("App", &op(id, WindowOp::Close)).unwrap_err(), ErrorCode::RiskyBlocked, "window {id}");
        let d = e.take_detail().unwrap();
        assert!(d.contains("--risky deny") && d.contains("the window's"), "{d}");
    }
    assert_eq!((writes(&e), e.metrics.risky_blocks), (0, 3), "nothing was pressed");
    assert!(e.metrics.risky_reads >= 3, "the gate read the windows fresh before judging");
    // an ordinary window closes, and the same windows are all closable with the gate off
    assert!(e.act("App", &op("2", WindowOp::Close)).unwrap().verified);
    let mut open = mk(RiskyMode::Allow);
    for _ in 0..4 { assert!(open.act("App", &op("0", WindowOp::Close)).is_ok()); }
    assert!(open.platform.window_state().is_empty());
}

#[test]
fn only_a_close_is_judged_a_move_resize_or_minimize_of_the_same_window_is_not() {
    let mut e = Engine::new(FakePlatform::new("App").with_windows(vec![FakeWindow::new("Delete everything?").close_label("Erase")]), Policy::deny(vec![])).with_risky(RiskyMode::Deny);
    for a in [mv("0", 5, 5), op("0", WindowOp::Resize { w: 200, h: 200 }), op("0", WindowOp::Minimize), op("0", WindowOp::Restore), op("0", WindowOp::Raise), op("0", WindowOp::Fullscreen), op("0", WindowOp::ExitFullscreen)] {
        assert!(e.act("App", &a).is_ok(), "{a:?}");
    }
    assert_eq!(e.act("App", &op("0", WindowOp::Close)).unwrap_err(), ErrorCode::RiskyBlocked);
}

#[test]
fn the_title_a_window_was_listed_under_is_judged_too() {
    // listed as "Send Message", the window is now titled something harmless: the close is still refused
    let mut e = Engine::new(FakePlatform::new("App").with_windows(vec![FakeWindow::new("Send Message")]), Policy::deny(vec![])).with_risky(RiskyMode::Deny);
    list(&mut e, "App").unwrap();
    e.platform.edit_windows(|ws| ws[0].info.title = "Draft".into());
    // the window at the id no longer has the listed title, so it is not the window that was meant
    assert_eq!(e.act("App", &op("0", WindowOp::Close)).unwrap_err(), ErrorCode::NotFound);
    assert_eq!(writes(&e), 0);
}

#[test]
fn the_taint_guard_raises_the_gate_for_a_close_inside_the_tainted_app() {
    let mut e = taint(TaintMode::Enforce);
    list(&mut e, "Mail").unwrap();
    assert_eq!(e.act("Mail", &op("1", WindowOp::Close)).unwrap_err(), ErrorCode::RiskyBlocked);
    assert!(e.take_detail().unwrap().contains("taint guard"));
    assert_eq!(desk_writes(&e, "Mail"), 0);
    assert!(e.act("Mail", &op("0", WindowOp::Close)).is_ok(), "an ordinary window in the same app");
}

#[test]
fn the_shadow_risky_rule_reports_a_close_it_would_have_refused_and_changes_nothing() {
    let mut e = Engine::new(FakePlatform::new("App").with_windows(vec![FakeWindow::new("Delete everything?")]), Policy::deny(vec![]))
        .with_shadow(ShadowConfig { risky: true, ..Default::default() });
    assert!(e.act("App", &op("0", WindowOp::Close)).is_ok(), "shadow never refuses");
    let hits = e.take_shadow_hits();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(hits[0].detail().starts_with("risky: change a window in App would be refused by the risky rule"), "{}", hits[0].detail());
}

// ---------------------------------------------------------------- dry run

#[test]
fn a_dry_run_says_what_would_happen_and_changes_nothing() {
    let mut e = engine();
    list(&mut e, "App").unwrap();
    let p = e.plan("App", &mv("1", 10, 20)).unwrap();
    assert_eq!((p.verdict, p.summary.as_str()), (PlanVerdict::Would, "move to (10, 20) window [1] \"Report\"; read back to verify"));
    assert!(p.notes.iter().any(|n| n.contains("held back")), "{:?}", p.notes);
    let p = e.plan("App", &op("2", WindowOp::Close)).unwrap();
    assert!(p.notes.iter().any(|n| n.contains("unsaved work") && n.contains("does not check")), "{:?}", p.notes);
    let p = e.plan("App", &op("0", WindowOp::Raise)).unwrap();
    assert!(p.notes.iter().any(|n| n.contains("not activated")), "{:?}", p.notes);
    // what would be refused, and why
    for (action, code) in [
        (mv("8", 0, 0), "not_found"), (mv("0", 50_000, 0), "invalid_input"), (op("0", WindowOp::Resize { w: 10, h: 10 }), "invalid_input"),
    ] {
        let p = e.plan("App", &action).unwrap();
        assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some(code)), "{action:?}");
    }
    let p = e.plan("App", &op("0", WindowOp::Restore)).unwrap();
    assert!(p.summary.contains("not minimized"), "{}", p.summary);
    assert_eq!((writes(&e), e.platform.window_state().len()), (0, 3));
    assert_eq!(e.metrics.actions, 0, "a plan is not an action");
}

#[test]
fn a_dry_run_forecasts_the_states_that_refuse_and_the_risky_gate() {
    let mut e = Engine::new(FakePlatform::new("App").with_windows(vec![FakeWindow::new("Doc").fullscreen(), FakeWindow::new("Gone").minimized(), FakeWindow::new("Delete it?")]), Policy::deny(vec![])).with_risky(RiskyMode::Deny);
    for (action, code) in [(mv("0", 1, 1), "conflict"), (op("1", WindowOp::Raise), "conflict"), (op("2", WindowOp::Close), "risky_blocked")] {
        let p = e.plan("App", &action).unwrap();
        assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some(code)), "{action:?}: {}", p.summary);
    }
    assert!(e.plan("App", &op("2", WindowOp::Close)).unwrap().summary.contains("--risky deny"));
    assert_eq!(writes(&e), 0);
    // with the gate off the taint guard only forecasts
    let mut t = taint(TaintMode::Enforce);
    list(&mut t, "Mail").unwrap();
    let p = t.plan("Mail", &op("1", WindowOp::Close)).unwrap();
    assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("risky_blocked")), "{}", p.summary);
    assert_eq!(t.plan("Terminal", &mv("0", 1, 1)).unwrap().code.as_deref(), Some("tainted"));
}

// ---------------------------------------------------------------- ids are positions

#[test]
fn a_window_id_is_followed_by_title_when_another_window_closed() {
    let mut e = engine();
    list(&mut e, "App").unwrap(); // Notes 0, Report 1, "Delete everything?" 2
    e.act("App", &op("0", WindowOp::Close)).unwrap(); // Report is now 0 and the last one 1
    let o = e.act("App", &mv("1", 400, 300)).unwrap();
    assert_eq!(o.healed_from.as_deref(), Some("1"));
    assert!(o.summary.contains("window [0] \"Report\"") && o.summary.contains("(healed from 1)"), "{}", o.summary);
    assert_eq!(at(&e, "Report"), (400, 300, 600, 500));
    assert_eq!(at(&e, "Delete everything?"), (80, 80, 400, 300), "the window now at the old id was not touched");
    assert_eq!(e.metrics.heals, 1);
    // the third window, listed as 2, is followed to where it is now
    let o = e.act("App", &mv("2", 1, 1)).unwrap();
    assert_eq!((o.healed_from.as_deref(), at(&e, "Delete everything?")), (Some("2"), (1, 1, 400, 300)));
    // an id that is nowhere any more is refused, and the one that names a different window is never used for it
    assert_eq!(e.act("App", &mv("5", 1, 1)).unwrap_err(), ErrorCode::NotFound);
}

#[test]
fn an_id_that_now_names_another_window_is_never_acted_on() {
    let mut e = engine();
    list(&mut e, "App").unwrap();
    e.act("App", &op("1", WindowOp::Close)).unwrap(); // "Report" closes: the third window is now at 1
    let before = e.platform.window_state();
    // 1 was "Report" when listed; the window at 1 is "Delete everything?", and "Report" is nowhere
    assert_eq!(e.act("App", &op("1", WindowOp::Close)).unwrap_err(), ErrorCode::NotFound);
    let d = e.take_detail().unwrap();
    assert!(d.contains("list the windows again") && !d.contains("Report") && !d.contains("Delete"), "{d}");
    assert_eq!(e.platform.window_state(), before);
}

#[test]
fn two_windows_with_the_listed_title_are_not_told_apart() {
    let mut e = Engine::new(FakePlatform::new("App").with_windows(vec![FakeWindow::new("Other"), FakeWindow::new("Doc"), FakeWindow::new("Doc")]), Policy::deny(vec![]));
    list(&mut e, "App").unwrap();
    e.act("App", &op("0", WindowOp::Close)).unwrap(); // [Doc, Doc]
    assert_eq!(e.act("App", &mv("2", 1, 1)).unwrap_err(), ErrorCode::Conflict);
    assert!(e.take_detail().unwrap().contains("cannot tell which"));
    assert_eq!(writes(&e), 1, "only the close");
}

#[test]
fn an_id_never_listed_by_this_session_is_the_window_at_that_position() {
    let mut e = engine();
    let o = e.act("App", &mv("2", 7, 8)).unwrap();
    assert!(o.healed_from.is_none() && o.summary.contains("\"Delete everything?\""), "{}", o.summary);
    assert_eq!(at(&e, "Delete everything?"), (7, 8, 400, 300));
}

#[test]
fn each_session_keeps_its_own_listing_and_a_closed_session_leaves_none() {
    let mut e = engine();
    e.set_actor("a");
    list(&mut e, "App").unwrap();
    e.act("App", &op("0", WindowOp::Close)).unwrap();
    // b never listed: its id is the position
    e.set_actor("b");
    assert!(e.act("App", &mv("1", 5, 5)).unwrap().healed_from.is_none());
    // a's listing is still a's: it follows "Report" from 1 to 0 ... which b's move has not changed
    e.set_actor("a");
    let o = e.act("App", &mv("1", 9, 9)).unwrap();
    assert_eq!(o.healed_from.as_deref(), Some("1"), "{}", o.summary);
    e.forget_actor("a");
    e.set_actor("a");
    assert!(e.act("App", &mv("1", 9, 9)).unwrap().healed_from.is_none(), "a closed session's listing is gone");
}

// ---------------------------------------------------------------- read-back and what a refusal says

#[test]
fn a_size_the_app_will_not_take_is_verify_failed_and_says_what_it_did_instead() {
    let mut e = Engine::new(FakePlatform::new("App").with_windows(vec![FakeWindow::new("Panel").at(0, 0, 400, 300).min_size(200, 200)]), Policy::deny(vec![]));
    assert_eq!(e.act("App", &op("0", WindowOp::Resize { w: 100, h: 100 })).unwrap_err(), ErrorCode::VerifyFailed);
    let d = e.take_detail().unwrap();
    assert!(d.contains("the window is (0, 0) 200x200, not 100x100") && d.contains("minimum size"), "{d}");
    assert!(!d.contains("Panel"), "no title in a detail");
    assert_eq!(e.metrics.verify_failures, 1);
    // within two points is the app rounding, not a failure
    assert!(e.act("App", &op("0", WindowOp::Resize { w: 199, h: 201 })).is_ok());
    // an app that accepts a write and does nothing
    let mut e = Engine::new(FakePlatform::new("App").with_windows(vec![FakeWindow::new("Panel").ignores("move")]), Policy::deny(vec![]));
    assert_eq!(e.act("App", &mv("0", 500, 500)).unwrap_err(), ErrorCode::VerifyFailed);
    assert!(e.take_detail().unwrap().contains("not at (500, 500)"));
}

#[test]
fn a_close_that_leaves_the_window_open_says_so_and_warns_about_unsaved_work() {
    let mut e = Engine::new(FakePlatform::new("App").with_windows(vec![FakeWindow::new("Doc").ignores("close")]), Policy::deny(vec![]));
    assert_eq!(e.act("App", &op("0", WindowOp::Close)).unwrap_err(), ErrorCode::VerifyFailed);
    let d = e.take_detail().unwrap();
    assert!(d.contains("still open") && d.contains("save or discard") && d.contains("deskhand does not check"), "{d}");
}

#[test]
fn an_operation_the_app_does_not_allow_is_unsupported_and_names_it() {
    let mut e = Engine::new(FakePlatform::new("App").with_windows(vec![FakeWindow::new("Dialog").refuses("fullscreen").refuses("resize")]), Policy::deny(vec![]));
    assert_eq!(e.act("App", &op("0", WindowOp::Fullscreen)).unwrap_err(), ErrorCode::Unsupported);
    assert!(e.take_detail().unwrap().contains("`fullscreen`"));
    assert_eq!(e.act("App", &op("0", WindowOp::Resize { w: 100, h: 100 })).unwrap_err(), ErrorCode::Unsupported);
    assert!(e.act("App", &mv("0", 1, 1)).is_ok());
}

#[test]
fn states_that_cannot_work_are_a_conflict_and_changes_that_show_late_are_waited_for() {
    let mut e = Engine::new(FakePlatform::new("App").with_windows(vec![FakeWindow::new("Full").fullscreen(), FakeWindow::new("Min").minimized()]), Policy::deny(vec![]));
    assert_eq!(e.act("App", &mv("0", 1, 1)).unwrap_err(), ErrorCode::Conflict);
    assert_eq!(e.act("App", &op("1", WindowOp::Raise)).unwrap_err(), ErrorCode::Conflict);
    let o = e.act("App", &op("1", WindowOp::Minimize)).unwrap();
    assert!(o.verified && o.summary.contains("already minimized"), "{}", o.summary);
    assert_eq!(writes(&e), 0);
    let mut e = Engine::new(FakePlatform::new("App").with_windows(vec![FakeWindow::new("Doc")]).with_window_lag(4), Policy::deny(vec![]));
    assert!(e.act("App", &op("0", WindowOp::Fullscreen)).unwrap().verified);
    assert!(e.platform.window_waited_ms.get() >= 300, "it polled while the animation ran: {} ms", e.platform.window_waited_ms.get());
}

// ---------------------------------------------------------------- the hub

fn hub() -> (Hub<FakePlatform>, MemoryLog) {
    let log = MemoryLog::new();
    (Hub::new(Engine::new(app(), Policy::deny(vec![])), Box::new(ManualClock::new(1_000_000)), Box::new(log.clone())), log)
}

#[test]
fn through_the_hub_an_operation_needs_the_lease_and_the_audit_line_holds_no_title() {
    let (mut h, log) = hub();
    let a = h.open_session("a", Policy::deny(vec![])).unwrap();
    assert_eq!(h.act(&a, "App", &mv("1", 5, 5)).unwrap_err(), ErrorCode::NoLease);
    h.lease(&a, "App", None).unwrap();
    let Ok(CapResult::Windows { windows }) = h.capability(&a, &Capability::Windows { app: "App".into() }) else { panic!("no windows") };
    assert_eq!(windows.len(), 3);
    assert!(h.act(&a, "App", &mv("1", 5, 5)).unwrap().verified);
    assert!(h.act(&a, "App", &op("1", WindowOp::Close)).unwrap().verified);
    let recs = log.records();
    let details: Vec<String> = recs.iter().filter(|r| r.event == "act" || r.event == "capability").filter_map(|r| r.detail.clone()).collect();
    assert!(details.contains(&"list_windows".to_string()) && details.contains(&"window 1 move to (5, 5)".to_string()) && details.contains(&"window 1 close".to_string()), "{details:?}");
    assert!(!recs.iter().any(|r| r.detail.as_deref().is_some_and(|d| d.contains("Report") || d.contains("Notes"))), "no window title in the log");
    assert!(recs.iter().any(|r| r.event == "act.request"), "the intent was written before the change");
}

#[test]
fn another_sessions_lease_and_a_sessions_own_policy_hold_for_windows_too() {
    let (mut h, log) = hub();
    let a = h.open_session("a", Policy::deny(vec![])).unwrap();
    let b = h.open_session("b", Policy::deny(vec![])).unwrap();
    let denied = h.open_session("c", Policy::deny(vec!["App".into()])).unwrap();
    h.lease(&a, "App", None).unwrap();
    assert_eq!(h.lease(&b, "App", None).unwrap_err(), ErrorCode::Locked, "b cannot take the app a holds");
    assert_eq!(h.act(&b, "App", &mv("0", 1, 1)).unwrap_err(), ErrorCode::NoLease);
    assert_eq!(h.act(&denied, "App", &mv("0", 1, 1)).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(h.capability(&denied, &Capability::Windows { app: "App".into() }).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(h.capability(&b, &Capability::Windows { app: "App".into() }).is_ok(), "a list is a read: no lease");
    assert_eq!(h.plan(&denied, "App", &mv("0", 1, 1)).unwrap().code.as_deref(), Some("policy_blocked"));
    assert!(log.records().iter().all(|r| !(r.event == "act" && r.result == "ok")), "nothing was changed");
}

// ---------------------------------------------------------------- R7.6: the fake's listing and its tree agree

/// A window lease names a window by its listed id and judges an element by whether its id is under that one, so the fake must
/// list each window under the id the same window has in its tree: from `with_windows`, from `with_tree`, and after a close.
#[test]
fn the_fake_lists_each_window_under_its_id_in_the_tree() {
    fn agree(e: &mut Engine<FakePlatform>) -> Vec<(String, String)> {
        let ws = list(e, "App").unwrap();
        let t = e.tree("App").unwrap();
        for w in &ws {
            let n = t.find_by_id(&w.id).unwrap_or_else(|| panic!("listed {w:?} is not in the tree:\n{}", t.render()));
            assert_eq!((n.role.as_str(), n.title.as_str()), ("AXWindow", w.title.as_str()), "{}", t.render());
        }
        ws.into_iter().map(|w| (w.id, w.title)).collect()
    }
    let pairs = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
    let mut e = engine();
    assert_eq!(agree(&mut e), pairs(&[("0", "Notes"), ("1", "Report"), ("2", "Delete everything?")]));
    e.act("App", &op("0", WindowOp::Close)).unwrap();
    assert_eq!(agree(&mut e), pairs(&[("0", "Report"), ("1", "Delete everything?")]), "positions moved up in both");
    // a tree whose windows come after a menu bar: the listing says what the tree says, not a count from zero
    let tree = Node::new("", "AXApplication").with_title("App").with_children(vec![
        Node::new("0", "AXMenuBar"),
        Node::new("1", "AXWindow").with_title("Doc").with_children(vec![Node::new("1.0", "AXTextArea").with_value("")]),
    ]);
    let mut e = Engine::new(FakePlatform::with_tree("App", tree), Policy::deny(vec![]));
    assert_eq!(agree(&mut e), pairs(&[("1", "Doc")]));
    assert!(e.act("App", &mv("1", 5, 5)).unwrap().verified, "the listed id is the one a window operation takes");
}
