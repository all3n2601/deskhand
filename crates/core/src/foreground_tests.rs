//! The foreground rule (`--foreground block|ask|allow`): what happens to a pointer action or a `cmd` chord aimed at an
//! app that is not in front. The fake refuses those the way the macOS backend does (`enforce_front`), and logs every
//! action that went out (`sent`), so the order of bring-forward, act and hand-back is visible.
use crate::*;

const APP: &str = "TextEdit";

/// A fake whose front app is Terminal and which refuses, like macOS, a pointer action or a `cmd` chord while
/// TextEdit is not in front.
fn fake() -> FakePlatform {
    let mut p = FakePlatform::new(APP);
    p.enforce_front = true;
    p
}

fn engine(rule: ForegroundRule) -> Engine<FakePlatform> { Engine::new(fake(), Policy::deny(vec![])).with_foreground(rule) }

fn pt(x: i32, y: i32) -> Spot { Spot::Point { x, y } }
fn click_at(x: i32, y: i32) -> Action { Action::Pointer(Pointer::Click { at: pt(x, y), button: Button::Left, count: 1 }) }

/// Every pointer tool, aimed by point and by id, and a `cmd` chord.
fn front_actions() -> Vec<Action> {
    vec![
        click_at(10, 20),
        Action::Pointer(Pointer::Click { at: Spot::Element(ElementId("0.0".into())), button: Button::Left, count: 1 }),
        Action::Pointer(Pointer::Hover { at: pt(10, 20) }),
        Action::Pointer(Pointer::Drag { from: pt(1, 2), to: pt(30, 40) }),
        Action::Pointer(Pointer::Scroll { at: pt(5, 5), dx: 0, dy: 3, unit: ScrollUnit::Lines }),
        Action::Pointer(Pointer::Scroll { at: pt(5, 5), dx: 0, dy: 40, unit: ScrollUnit::Pixels }),
        Action::Key("cmd+s".into()),
    ]
}

fn sent(e: &Engine<FakePlatform>) -> Vec<String> { e.platform.sent.borrow().clone() }
fn front(e: &Engine<FakePlatform>) -> Option<String> { e.platform.frontmost() }

#[test]
fn block_is_the_default_and_refuses_with_foreground_required() {
    for a in front_actions() {
        for mut e in [Engine::new(fake(), Policy::deny(vec![])), engine(ForegroundRule::Block)] {
            assert_eq!(e.act(APP, &a).unwrap_err(), ErrorCode::ForegroundRequired, "{a:?}");
            assert!(sent(&e).is_empty(), "nothing went out for {a:?}: {:?}", sent(&e));
            assert_eq!(front(&e).as_deref(), Some("Terminal"), "nothing was brought forward");
            assert!(e.take_brought_forward().is_empty());
        }
    }
}

#[test]
fn allow_brings_the_app_forward_acts_and_hands_the_front_back() {
    for a in front_actions() {
        let mut e = engine(ForegroundRule::Allow);
        let o = e.act(APP, &a).unwrap_or_else(|c| panic!("{a:?}: {c}"));
        assert_eq!(sent(&e), vec!["activate TextEdit".to_string(), crate::hub::describe(&a), "activate Terminal".to_string()], "{a:?}");
        assert_eq!(front(&e).as_deref(), Some("Terminal"), "the front was handed back");
        assert!(o.summary.contains("brought TextEdit forward for this action (--foreground allow)"), "{}", o.summary);
        assert!(o.summary.contains("the front was handed back to Terminal"), "{}", o.summary);
        assert!(!o.focus_stolen, "bringing it forward on purpose is not a steal");
        assert_eq!(e.metrics.focus_steals, 0);
        // the audit log hears about it as its own line
        let b = e.take_brought_forward();
        assert_eq!(b.len(), 1);
        assert_eq!((b[0].app.as_str(), b[0].result.as_str()), (APP, "ok"));
        assert!(b[0].detail.contains(&crate::hub::describe(&a)) && b[0].detail.contains("Terminal"), "{}", b[0].detail);
    }
}

#[test]
fn allow_hands_the_front_back_even_when_the_action_fails() {
    let mut e = engine(ForegroundRule::Allow);
    let gone = Action::Pointer(Pointer::Click { at: Spot::Element(ElementId("9.9".into())), button: Button::Left, count: 1 });
    assert_eq!(e.act(APP, &gone).unwrap_err(), ErrorCode::NotFound);
    assert_eq!(sent(&e), vec!["activate TextEdit", "activate Terminal"]);
    assert_eq!(front(&e).as_deref(), Some("Terminal"));
    let d = e.take_detail().unwrap_or_default();
    assert!(d.contains("handed back to Terminal"), "{d}");
}

#[test]
fn allow_does_not_activate_when_the_person_used_the_input() {
    let mut e = engine(ForegroundRule::Allow);
    e.platform.user_busy.set(true);
    for a in front_actions() {
        assert_eq!(e.act(APP, &a).unwrap_err(), ErrorCode::UserActive, "{a:?}");
    }
    assert!(sent(&e).is_empty(), "nothing activated, nothing sent: {:?}", sent(&e));
    assert_eq!(front(&e).as_deref(), Some("Terminal"));
    assert!(e.take_detail().unwrap_or_default().contains("not brought forward"));
}

#[test]
fn allow_never_overrides_the_stop_the_budget_or_the_risky_gate() {
    // the stop key
    let mut e = engine(ForegroundRule::Allow);
    e.stop();
    assert_eq!(e.act(APP, &click_at(10, 20)).unwrap_err(), ErrorCode::Stopped);
    assert!(sent(&e).is_empty());
    // a budget
    let clock = ManualClock::new(1_000_000);
    let mut e = engine(ForegroundRule::Allow).with_clock(Box::new(clock)).with_budgets(Budgets { actions_per_minute: Some(1), ..Budgets::default() });
    e.act(APP, &click_at(10, 20)).unwrap();
    let before = sent(&e);
    assert_eq!(e.act(APP, &click_at(10, 20)).unwrap_err(), ErrorCode::RateLimited);
    assert_eq!(sent(&e), before, "the second call brought nothing forward");
    assert_eq!(front(&e).as_deref(), Some("Terminal"));
    // the risky gate
    let mut delete = Node::new("", "AXButton").with_title("Delete");
    delete.bounds = Some(Bounds::new(0, 0, 50, 20));
    let mut win = Node::new("", "AXWindow").with_children(vec![delete]);
    win.bounds = Some(Bounds::new(0, 0, 400, 300));
    let mut t = Node::new("", "AXApplication").with_children(vec![win]);
    t.assign_ids();
    let mut p = FakePlatform::with_tree(APP, t);
    p.enforce_front = true;
    let mut e = Engine::new(p, Policy::deny(vec![])).with_foreground(ForegroundRule::Allow).with_risky(RiskyMode::Deny);
    let press = Action::Pointer(Pointer::Click { at: Spot::Element(ElementId("0.0".into())), button: Button::Left, count: 1 });
    e.tree(APP).unwrap();
    assert_eq!(e.act(APP, &press).unwrap_err(), ErrorCode::RiskyBlocked);
    assert_eq!(e.act(APP, &click_at(10, 10)).unwrap_err(), ErrorCode::RiskyBlocked);
    assert!(sent(&e).is_empty());
    assert_eq!(front(&e).as_deref(), Some("Terminal"));
}

#[test]
fn the_allow_and_deny_lists_still_apply_first() {
    let mut e = Engine::new(fake(), Policy::deny(vec![APP.into()])).with_foreground(ForegroundRule::Allow);
    assert_eq!(e.act(APP, &click_at(10, 20)).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(sent(&e).is_empty());
}

#[test]
fn a_window_covering_the_point_after_activation_is_still_refused() {
    let mut e = engine(ForegroundRule::Allow);
    e.platform.covered = true;
    assert_eq!(e.act(APP, &click_at(10, 20)).unwrap_err(), ErrorCode::ForegroundRequired);
    assert_eq!(sent(&e), vec!["activate TextEdit", "activate Terminal"], "brought forward, nothing sent, handed back");
    assert_eq!(front(&e).as_deref(), Some("Terminal"));
    let d = e.take_detail().unwrap_or_default();
    assert!(d.contains("still refused") && d.contains("handed back to Terminal"), "{d}");
}

#[test]
fn ask_answers_approval_required_first_then_acts_once_approved_and_not_twice() {
    let clock = ManualClock::new(1_000_000);
    let mut e = engine(ForegroundRule::Ask).with_clock(Box::new(clock)).with_approver(true);
    let a = click_at(10, 20);
    assert_eq!(e.act(APP, &a).unwrap_err(), ErrorCode::ApprovalRequired);
    assert!(sent(&e).is_empty(), "nothing before a person approves");
    let n = e.take_approval_notice().expect("a notice");
    assert!(n.summary.contains("TextEdit") && n.summary.contains("click") && n.summary.contains("Terminal"), "names the app, the action and the app in front: {}", n.summary);
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    let o = e.act(APP, &a).unwrap();
    assert!(o.summary.contains("(--foreground ask)"), "{}", o.summary);
    assert_eq!(sent(&e), vec!["activate TextEdit".to_string(), crate::hub::describe(&a), "activate Terminal".to_string()]);
    // one approval, one use
    assert_eq!(e.act(APP, &a).unwrap_err(), ErrorCode::ApprovalRequired);
    assert_eq!(sent(&e).len(), 3);
    // nobody to approve: refused, nothing brought forward
    let mut e = engine(ForegroundRule::Ask);
    assert_eq!(e.act(APP, &a).unwrap_err(), ErrorCode::ApprovalDenied);
    assert!(sent(&e).is_empty());
}

#[test]
fn dry_run_says_it_would_bring_the_app_forward_and_does_nothing() {
    for a in front_actions() {
        let mut e = engine(ForegroundRule::Allow);
        let p = e.plan(APP, &a).unwrap();
        assert_eq!(p.verdict, PlanVerdict::Would, "{a:?}: {p:?}");
        assert!(p.notes.iter().any(|n| n.contains("would bring TextEdit forward (--foreground allow)")), "{a:?}: {:?}", p.notes);
        let mut e = engine(ForegroundRule::Ask);
        let p = e.plan(APP, &a).unwrap();
        assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::WouldAsk, Some("approval_required")), "{a:?}: {p:?}");
        assert!(p.notes.iter().any(|n| n.contains("would bring TextEdit forward (--foreground ask)")), "{a:?}: {:?}", p.notes);
        let mut e = engine(ForegroundRule::Block);
        assert_eq!(e.plan(APP, &a).unwrap().code.as_deref(), Some("foreground_required"));
        assert!(sent(&e).is_empty());
        assert_eq!(front(&e).as_deref(), Some("Terminal"));
    }
}

#[test]
fn an_app_already_in_front_is_acted_on_with_no_activation_under_every_rule() {
    for rule in [ForegroundRule::Block, ForegroundRule::Ask, ForegroundRule::Allow] {
        for a in front_actions() {
            let mut e = engine(rule);
            e.platform.set_frontmost(APP);
            let o = e.act(APP, &a).unwrap_or_else(|c| panic!("{rule:?} {a:?}: {c}"));
            assert_eq!(sent(&e), vec![crate::hub::describe(&a)], "{rule:?}");
            assert!(!o.summary.contains("foreground"), "{}", o.summary);
            assert!(e.take_brought_forward().is_empty());
        }
    }
}

#[test]
fn an_accessibility_action_never_activates_under_allow() {
    let mut e = engine(ForegroundRule::Allow);
    for a in [Action::Click(ElementId("0.0".into())), Action::SetValue(ElementId("0.1".into()), "x".into()), Action::Key("Return".into()), Action::TypeText("y".into())] {
        e.act(APP, &a).unwrap_or_else(|c| panic!("{a:?}: {c}"));
    }
    assert!(!sent(&e).iter().any(|s| s.starts_with("activate")), "{:?}", sent(&e));
    assert_eq!(front(&e).as_deref(), Some("Terminal"));
}

#[test]
fn the_hub_writes_the_bring_forward_as_its_own_audit_line() {
    let log = MemoryLog::new();
    let mut h = Hub::new(engine(ForegroundRule::Allow), Box::new(ManualClock::new(1_000_000)), Box::new(log.clone()));
    let s = h.open_session("a", Policy::deny(vec![])).unwrap();
    h.lease(&s, APP, None).unwrap();
    h.act(&s, APP, &click_at(10, 20)).unwrap();
    let r = log.records();
    let fg: Vec<_> = r.iter().filter(|x| x.event == "foreground.bring").collect();
    assert_eq!(fg.len(), 1, "{r:?}");
    assert_eq!((fg[0].app.as_deref(), fg[0].result.as_str(), fg[0].session.as_str()), (Some(APP), "ok", s.as_str()));
    let act = r.iter().position(|x| x.event == "act").expect("the act's own line");
    assert!(r.iter().position(|x| x.event == "foreground.bring").unwrap() < act, "before the act's own line");
}

#[test]
fn a_third_app_taking_the_front_during_a_brought_forward_action_is_a_steal_counted_against_the_budget() {
    // a link in TextEdit opens Safari: under `allow` it counts as it does under `block` after activate_app
    let budget = Budgets { max_focus_steals: Some(1), ..Budgets::default() };
    let safari = |rule: ForegroundRule| {
        let mut p = fake();
        p.steal_focus = true;
        p.steal_focus_to = Some("Safari".into());
        Engine::new(p, Policy::deny(vec![])).with_foreground(rule).with_budgets(budget).with_clock(Box::new(ManualClock::new(1_000_000)))
    };
    let mut e = safari(ForegroundRule::Allow);
    let o = e.act(APP, &click_at(10, 20)).unwrap();
    assert!(o.focus_stolen, "{}", o.summary);
    assert_eq!(e.metrics.focus_steals, 1);
    assert_eq!(front(&e).as_deref(), Some("Safari"), "only the action's own app is ever handed back; Safari is left, as the focus watch leaves it");
    assert_eq!(sent(&e), vec!["activate TextEdit".to_string(), crate::hub::describe(&click_at(10, 20))], "no hand-back");
    assert!(o.summary.contains("Safari came to the front during the action, so the front was left as it is"), "{}", o.summary);
    assert_eq!(e.act(APP, &click_at(10, 20)).unwrap_err(), ErrorCode::RateLimited, "the steal budget is spent");
    // the same through the only route under block: activate_app, then the click
    let mut b = safari(ForegroundRule::Block);
    b.act(APP, &Action::Activate).unwrap();
    assert!(b.act(APP, &click_at(10, 20)).unwrap().focus_stolen);
    assert_eq!(b.metrics.focus_steals, 1);
    assert_eq!(b.act(APP, &click_at(10, 20)).unwrap_err(), ErrorCode::RateLimited);
}

#[test]
fn the_app_brought_forward_staying_in_front_is_not_a_steal() {
    let mut p = fake();
    p.steal_focus = true; // the app pulls itself forward: it was already, on purpose
    let mut e = Engine::new(p, Policy::deny(vec![])).with_foreground(ForegroundRule::Allow).with_budgets(Budgets { max_focus_steals: Some(1), ..Budgets::default() });
    for _ in 0..3 { assert!(!e.act(APP, &click_at(10, 20)).unwrap().focus_stolen); }
    assert_eq!(e.metrics.focus_steals, 0);
    assert_eq!(front(&e).as_deref(), Some("Terminal"));
}

#[test]
fn bring_forward_records_are_capped_when_nothing_takes_them() {
    let mut e = engine(ForegroundRule::Allow);
    for _ in 0..70 { e.act(APP, &click_at(10, 20)).unwrap(); }
    assert_eq!(e.take_brought_forward().len(), 64, "an in-process server has no hub to drain them");
    assert!(e.take_brought_forward().is_empty());
}

#[test]
fn a_dry_run_under_allow_asks_when_a_rule_asks_about_activate_app_and_says_when_nobody_can_approve() {
    let asks = Policy::deny(vec![]).with_ask(AskRules { actions: vec!["activate_app".into()], ..Default::default() });
    let mut e = Engine::new(fake(), asks.clone()).with_foreground(ForegroundRule::Allow).with_approver(true);
    let p = e.plan(APP, &click_at(10, 20)).unwrap();
    assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::WouldAsk, Some("approval_required")), "{p:?}");
    assert_eq!(e.act(APP, &click_at(10, 20)).unwrap_err(), ErrorCode::ApprovalRequired, "the real call agrees");
    // in front already: nothing to bring forward, nothing to ask
    let mut e = Engine::new(fake(), asks).with_foreground(ForegroundRule::Allow).with_approver(true);
    e.platform.set_frontmost(APP);
    assert_eq!(e.plan(APP, &click_at(10, 20)).unwrap().verdict, PlanVerdict::Would);
    // `--foreground ask` with nobody connected says it would be refused, once
    let nobody = "nobody is connected to approve it right now, so it would be refused (approval_denied)";
    let p = engine(ForegroundRule::Ask).plan(APP, &click_at(10, 20)).unwrap();
    assert_eq!(p.notes.iter().filter(|n| *n == nobody).count(), 1, "{:?}", p.notes);
    let p = engine(ForegroundRule::Ask).with_approver(true).plan(APP, &click_at(10, 20)).unwrap();
    assert!(!p.notes.iter().any(|n| n == nobody), "{:?}", p.notes);
}

// ---- a window raise on a backend where it puts the window above other apps' windows (Windows, X11; R3.6) ----

fn raise_engine(rule: ForegroundRule) -> Engine<FakePlatform> {
    let mut p = FakePlatform::new(APP).with_windows(vec![FakeWindow::new("Doc").at(0, 0, 400, 300)]);
    p.enforce_front = true;
    p.window_raise_needs_front = true;
    Engine::new(p, Policy::deny(vec![])).with_foreground(rule)
}

fn window(op: WindowOp) -> Action { Action::Window { id: "0".into(), title: None, op } }

#[test]
fn a_raise_of_an_app_in_the_background_is_foreground_required_under_block_and_nothing_goes_out() {
    let mut e = raise_engine(ForegroundRule::Block);
    assert_eq!(e.act(APP, &window(WindowOp::Raise)).unwrap_err(), ErrorCode::ForegroundRequired);
    assert!(sent(&e).is_empty(), "{:?}", sent(&e));
    assert_eq!(front(&e).as_deref(), Some("Terminal"));
    // the dry run says the same, with the way out
    let p = e.plan(APP, &window(WindowOp::Raise)).unwrap();
    assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("foreground_required")), "{p:?}");
    assert!(p.notes.iter().any(|n| n.contains("--foreground allow")), "{:?}", p.notes);
    // every other window operation needs no front
    assert!(e.act(APP, &window(WindowOp::Move { x: 5, y: 6 })).unwrap().verified);
}

#[test]
fn a_raise_under_allow_brings_the_app_forward_for_that_one_action_and_hands_the_front_back() {
    let mut e = raise_engine(ForegroundRule::Allow);
    let o = e.act(APP, &window(WindowOp::Raise)).unwrap();
    assert_eq!(sent(&e).first().map(String::as_str), Some("activate TextEdit"), "{:?}", sent(&e));
    assert_eq!(sent(&e).last().map(String::as_str), Some("activate Terminal"), "{:?}", sent(&e));
    assert_eq!(front(&e).as_deref(), Some("Terminal"));
    assert!(o.summary.contains("brought TextEdit forward for this action (--foreground allow)"), "{}", o.summary);
    let b = e.take_brought_forward();
    assert_eq!((b.len(), b[0].app.as_str()), (1, APP), "the audit log hears about it");
    let p = e.plan(APP, &window(WindowOp::Raise)).unwrap();
    assert_eq!(p.verdict, PlanVerdict::Would);
    assert!(p.notes.iter().any(|n| n.contains("would bring TextEdit forward (--foreground allow)")), "{:?}", p.notes);
    // ask: the plan says a person must approve first, and nothing is activated by planning
    let mut e = raise_engine(ForegroundRule::Ask);
    let p = e.plan(APP, &window(WindowOp::Raise)).unwrap();
    assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::WouldAsk, Some("approval_required")), "{p:?}");
    assert!(sent(&e).is_empty());
}

#[test]
fn a_raise_of_the_app_in_front_needs_no_activation_under_any_rule() {
    for rule in [ForegroundRule::Block, ForegroundRule::Ask, ForegroundRule::Allow] {
        let mut e = raise_engine(rule);
        e.platform.set_frontmost(APP);
        e.act(APP, &window(WindowOp::Raise)).unwrap_or_else(|c| panic!("{rule:?}: {c}"));
        assert!(!sent(&e).iter().any(|s| s.starts_with("activate")), "{rule:?}: {:?}", sent(&e));
        assert!(e.take_brought_forward().is_empty());
    }
}

#[test]
fn a_raise_that_stays_inside_the_app_never_needs_the_front() {
    // macOS and the fake as it is by default: `NotNeeded`, so no rule applies and nothing is brought forward
    for rule in [ForegroundRule::Block, ForegroundRule::Allow] {
        let mut e = Engine::new(FakePlatform::new(APP).with_windows(vec![FakeWindow::new("Doc").at(0, 0, 400, 300)]), Policy::deny(vec![])).with_foreground(rule);
        e.act(APP, &window(WindowOp::Raise)).unwrap();
        assert!(!sent(&e).iter().any(|s| s.starts_with("activate")), "{rule:?}: {:?}", sent(&e));
        let plan = e.plan(APP, &window(WindowOp::Raise)).unwrap();
        assert!(plan.notes.iter().any(|n| n.contains("the app is not activated")), "{:?}", plan.notes);
    }
}
