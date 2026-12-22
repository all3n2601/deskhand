//! The activity hook: told when a call about an app starts and ends, with the refusal if there was one.
use crate::*;
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<String>>>;

fn engine(policy: Policy) -> (Engine<FakePlatform>, Seen) {
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let hook: ActivityHook = Box::new(move |a| {
        log.lock().unwrap().push(match a {
            Activity::Begin(app) => format!("begin {app}"),
            Activity::End(app, None) => format!("end {app} ok"),
            Activity::End(app, Some(code)) => format!("end {app} {code:?}"),
            Activity::Pointer { app, x, y, kind } => format!("pointer {app} {x},{y} {kind:?}"),
        });
    });
    (Engine::new(FakePlatform::new("TextEdit"), policy).with_activity(hook), seen)
}

#[test]
fn a_read_and_an_action_are_reported_as_start_then_end() {
    let (mut e, seen) = engine(Policy::deny(vec![]));
    let tree = e.tree("TextEdit").unwrap();
    let id = tree.children.iter().flat_map(|w| w.children.iter()).find(|n| n.role == "AXTextArea").map(|n| n.id.clone()).expect("a text area");
    e.act("TextEdit", &Action::SetValue(ElementId(id), "x".into())).unwrap();
    assert_eq!(seen.lock().unwrap().as_slice(), ["begin TextEdit", "end TextEdit ok", "begin TextEdit", "end TextEdit ok"]);
}

#[test]
fn a_refusal_is_reported_with_its_code_so_the_sign_can_go_at_once() {
    let (mut e, seen) = engine(Policy::allow_only(vec!["Other".into()]));
    assert_eq!(e.tree("TextEdit").unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(seen.lock().unwrap().as_slice(), ["begin TextEdit", "end TextEdit PolicyBlocked"]);
}

#[test]
fn a_request_with_no_app_is_not_reported() {
    let (mut e, seen) = engine(Policy::deny(vec![]));
    let _ = e.capability(&Capability::ListDisplays);
    assert!(seen.lock().unwrap().is_empty(), "{:?}", seen.lock().unwrap());
}

#[test]
fn a_request_about_an_app_is_reported() {
    let (mut e, seen) = engine(Policy::deny(vec![]));
    let _ = e.capability(&Capability::Windows { app: "TextEdit".into() });
    assert_eq!(seen.lock().unwrap().first().map(String::as_str), Some("begin TextEdit"));
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[test]
fn no_hook_costs_nothing_and_changes_nothing() {
    let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
    assert!(e.tree("TextEdit").is_ok());
}

fn pointers(seen: &Seen) -> Vec<String> { seen.lock().unwrap().iter().filter(|l| l.starts_with("pointer")).cloned().collect() }
fn pt(x: i32, y: i32) -> Spot { Spot::Point { x, y } }
fn click_at(x: i32, y: i32) -> Action { Action::Pointer(Pointer::Click { at: pt(x, y), button: Button::Left, count: 1 }) }

#[test]
fn a_pointer_action_that_passed_the_gates_emits_a_pointer_activity_with_its_point() {
    let (mut e, seen) = engine(Policy::deny(vec![]));
    e.act("TextEdit", &click_at(10, 20)).unwrap();
    assert_eq!(seen.lock().unwrap().as_slice(), ["begin TextEdit", "pointer TextEdit 10,20 Click", "end TextEdit ok"]);
    let cases = [
        (Action::Pointer(Pointer::Click { at: pt(1, 2), button: Button::Left, count: 2 }), "pointer TextEdit 1,2 DoubleClick"),
        (Action::Pointer(Pointer::Click { at: pt(1, 2), button: Button::Right, count: 1 }), "pointer TextEdit 1,2 Click"),
        (Action::Pointer(Pointer::Hover { at: pt(3, 4) }), "pointer TextEdit 3,4 Move"),
        (Action::Pointer(Pointer::Scroll { at: pt(-5, 6), dx: 0, dy: 3, unit: ScrollUnit::Lines }), "pointer TextEdit -5,6 Scroll"),
    ];
    for (a, want) in cases {
        let (mut e, seen) = engine(Policy::deny(vec![]));
        e.act("TextEdit", &a).unwrap();
        assert_eq!(pointers(&seen), [want], "{a:?}");
    }
}

#[test]
fn a_pointer_action_brought_forward_under_allow_emits_it_too() {
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let hook: ActivityHook = Box::new(move |a| if let Activity::Pointer { x, y, .. } = a { log.lock().unwrap().push(format!("pointer {x},{y}")); });
    let mut p = FakePlatform::new("TextEdit");
    p.enforce_front = true;
    let mut e = Engine::new(p, Policy::deny(vec![])).with_foreground(ForegroundRule::Allow).with_activity(hook);
    e.act("TextEdit", &click_at(7, 8)).unwrap();
    assert_eq!(seen.lock().unwrap().as_slice(), ["pointer 7,8"]);
}

#[test]
fn a_refused_call_emits_no_pointer_activity() {
    // an app the policy blocks
    let (mut e, seen) = engine(Policy::allow_only(vec!["Other".into()]));
    assert_eq!(e.act("TextEdit", &click_at(1, 1)).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(pointers(&seen).is_empty());
    // a stopped session
    let (mut e, seen) = engine(Policy::deny(vec![]));
    e.stop();
    assert_eq!(e.act("TextEdit", &click_at(1, 1)).unwrap_err(), ErrorCode::Stopped);
    assert!(pointers(&seen).is_empty());
    // foreground_required: not in front under the default rule, and a window over the point after a bring-forward
    let (mut e, seen) = engine(Policy::deny(vec![]));
    e.platform.enforce_front = true;
    assert_eq!(e.act("TextEdit", &click_at(1, 1)).unwrap_err(), ErrorCode::ForegroundRequired);
    assert!(pointers(&seen).is_empty());
    let (e, seen) = engine(Policy::deny(vec![]));
    let mut e = e.with_foreground(ForegroundRule::Allow);
    e.platform.enforce_front = true;
    e.platform.covered = true;
    assert_eq!(e.act("TextEdit", &click_at(1, 1)).unwrap_err(), ErrorCode::ForegroundRequired);
    assert!(pointers(&seen).is_empty());
    // the risky gate
    let mut delete = Node::new("", "AXButton").with_title("Delete");
    delete.bounds = Some(Bounds::new(0, 0, 50, 20));
    let mut win = Node::new("", "AXWindow").with_children(vec![delete]);
    win.bounds = Some(Bounds::new(0, 0, 400, 300));
    let mut t = Node::new("", "AXApplication").with_children(vec![win]);
    t.assign_ids();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let hook: ActivityHook = Box::new(move |a| if let Activity::Pointer { .. } = a { log.lock().unwrap().push("pointer".into()); });
    let mut e = Engine::new(FakePlatform::with_tree("TextEdit", t), Policy::deny(vec![])).with_risky(RiskyMode::Deny).with_activity(hook);
    e.tree("TextEdit").unwrap();
    assert_eq!(e.act("TextEdit", &click_at(10, 10)).unwrap_err(), ErrorCode::RiskyBlocked);
    assert!(seen.lock().unwrap().is_empty());
    // the action budget
    let (e, seen) = engine(Policy::deny(vec![]));
    let mut e = e.with_budgets(Budgets { actions_per_minute: Some(1), ..Budgets::default() }).with_clock(Box::new(ManualClock::new(0)));
    e.act("TextEdit", &click_at(1, 1)).unwrap();
    assert_eq!(e.act("TextEdit", &click_at(2, 2)).unwrap_err(), ErrorCode::RateLimited);
    assert_eq!(pointers(&seen), ["pointer TextEdit 1,1 Click"], "only the call that went out");
}

#[test]
fn a_press_by_id_emits_none() {
    let (mut e, seen) = engine(Policy::deny(vec![]));
    let tree = e.tree("TextEdit").unwrap();
    let id = tree.children.iter().flat_map(|w| w.children.iter()).find(|n| n.role == "AXTextArea").map(|n| n.id.clone()).expect("a text area");
    e.act("TextEdit", &Action::Click(ElementId(id.clone()))).unwrap();
    e.act("TextEdit", &Action::SetValue(ElementId(id.clone()), "x".into())).unwrap();
    e.act("TextEdit", &Action::Perform(ElementId(id), Verb::ShowMenu)).ok();
    e.act("TextEdit", &Action::Key("cmd+s".into())).unwrap();
    assert!(pointers(&seen).is_empty(), "{:?}", seen.lock().unwrap());
}

#[test]
fn a_drag_emits_its_start_then_its_end() {
    let (mut e, seen) = engine(Policy::deny(vec![]));
    e.act("TextEdit", &Action::Pointer(Pointer::Drag { from: pt(1, 2), to: pt(30, 40) })).unwrap();
    assert_eq!(seen.lock().unwrap().as_slice(), ["begin TextEdit", "pointer TextEdit 1,2 Drag", "pointer TextEdit 30,40 Drag", "end TextEdit ok"]);
}
