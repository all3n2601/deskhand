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
