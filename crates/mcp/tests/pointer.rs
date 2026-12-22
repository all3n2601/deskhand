//! The pointer tools (`click_at`, `hover`, `drag`, `scroll`): what reaches the platform, what is refused
//! before it gets there, and what the model is told when the platform refuses.
use deskhand_core::{Action, Button, Engine, ErrorCode, Node, Outcome, Platform, Policy, Pointer, ScrollUnit, Spot};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// A platform that records what it was asked to do and answers with a scripted result.
struct Scripted { seen: Rc<RefCell<Vec<Action>>>, answer: Result<(), ErrorCode> }

impl Platform for Scripted {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { Ok(Node::new("", "AXApplication").with_title(app)) }
    fn act(&self, _: &str, a: &Action) -> Result<Outcome, ErrorCode> {
        self.seen.borrow_mut().push(a.clone());
        self.answer.map(|_| Outcome::new("did it; effect not read back", false).with_delivery("event"))
    }
}

fn backend(answer: Result<(), ErrorCode>) -> (Local<Scripted>, Rc<RefCell<Vec<Action>>>) {
    let seen = Rc::new(RefCell::new(vec![]));
    (Local(Engine::new(Scripted { seen: seen.clone(), answer }, Policy::deny(vec![]))), seen)
}

fn tool(b: &mut Local<Scripted>, name: &str, args: Value) -> (String, bool) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["result"]["isError"].as_bool().unwrap())
}

fn only(seen: &Rc<RefCell<Vec<Action>>>) -> Pointer {
    match seen.borrow().as_slice() { [Action::Pointer(p)] => p.clone(), other => panic!("expected one pointer action, saw {other:?}") }
}

fn pt(x: i32, y: i32) -> Spot { Spot::Point { x, y } }

#[test]
fn each_tool_sends_the_action_it_names() {
    let cases: Vec<(&str, Value, Pointer)> = vec![
        ("click_at", json!({"x": 10, "y": 20}), Pointer::Click { at: pt(10, 20), button: Button::Left, count: 1 }),
        ("click_at", json!({"x": 10, "y": 20, "count": 2}), Pointer::Click { at: pt(10, 20), button: Button::Left, count: 2 }),
        ("click_at", json!({"x": 10, "y": 20, "count": 3}), Pointer::Click { at: pt(10, 20), button: Button::Left, count: 3 }),
        ("click_at", json!({"x": 10, "y": 20, "button": "right"}), Pointer::Click { at: pt(10, 20), button: Button::Right, count: 1 }),
        ("click_at", json!({"id": "0.1"}), Pointer::Click { at: Spot::Element(deskhand_core::ElementId("0.1".into())), button: Button::Left, count: 1 }),
        ("hover", json!({"x": -5, "y": 7}), Pointer::Hover { at: pt(-5, 7) }),
        ("drag", json!({"x": 1, "y": 2, "to_x": 30, "to_y": 40}), Pointer::Drag { from: pt(1, 2), to: pt(30, 40) }),
        ("scroll", json!({"x": 5, "y": 5, "dy": 3}), Pointer::Scroll { at: pt(5, 5), dx: 0, dy: 3, unit: ScrollUnit::Lines }),
        ("scroll", json!({"x": 5, "y": 5, "dx": -2, "dy": 40, "unit": "pixels"}), Pointer::Scroll { at: pt(5, 5), dx: -2, dy: 40, unit: ScrollUnit::Pixels }),
    ];
    for (name, mut args, want) in cases {
        let (mut b, seen) = backend(Ok(()));
        args["app"] = json!("TextEdit");
        let (t, e) = tool(&mut b, name, args.clone());
        assert!(!e, "{name} {args}: {t}");
        assert!(t.contains("via event"), "the result says how it was delivered: {t}");
        assert_eq!(only(&seen), want, "{name} {args}");
    }
}

#[test]
fn coordinates_may_be_fractional_and_are_made_whole() {
    let (mut b, seen) = backend(Ok(()));
    let (_, e) = tool(&mut b, "click_at", json!({"app": "TextEdit", "x": 100.0, "y": 20.6}));
    assert!(!e);
    assert_eq!(only(&seen), Pointer::Click { at: pt(100, 21), button: Button::Left, count: 1 });
}

#[test]
fn bad_calls_are_refused_before_the_platform_sees_them() {
    let bad: Vec<(&str, Value, &str)> = vec![
        ("click_at", json!({}), "give an element id, or x and y"),
        ("click_at", json!({"x": 1}), "x and y go together"),
        ("click_at", json!({"x": 1, "y": 2, "id": "0.1"}), "not both"),
        ("click_at", json!({"x": 1e12, "y": 2}), "not a usable number"),
        ("click_at", json!({"x": 1000000, "y": 2}), "beyond"),
        ("click_at", json!({"x": 1, "y": 2, "count": 4}), "1, 2 or 3"),
        ("click_at", json!({"x": 1, "y": 2, "count": 0}), "1, 2 or 3"),
        ("click_at", json!({"x": 1, "y": 2, "button": "right", "count": 2}), "single"),
        ("click_at", json!({"x": 1, "y": 2, "button": "middle"}), "left"),
        ("click_at", json!({"x": 1, "y": 2, "dy": 3}), "amount"),
        ("hover", json!({"x": 1, "y": 2, "button": "left"}), "click_at"),
        ("hover", json!({"x": 1, "y": 2, "to_x": 3}), "destination"),
        ("drag", json!({"x": 1, "y": 2}), "the end"),
        ("drag", json!({"x": 1, "y": 2, "to_x": 1, "to_y": 2}), "same place"),
        ("scroll", json!({"x": 1, "y": 2}), "non-zero"),
        ("scroll", json!({"x": 1, "y": 2, "dy": 0, "dx": 0}), "non-zero"),
        ("scroll", json!({"x": 1, "y": 2, "dy": 201}), "at most 200"),
        ("scroll", json!({"x": 1, "y": 2, "dy": 1, "unit": "pages"}), "lines"),
        ("scroll", json!({"x": 1, "y": 2, "dy": 1, "count": 2}), "click_at"),
    ];
    for (name, mut args, what) in bad {
        let (mut b, seen) = backend(Ok(()));
        args["app"] = json!("TextEdit");
        let (t, e) = tool(&mut b, name, args.clone());
        assert!(e && t.starts_with("error: invalid_input") && t.contains(what), "{name} {args}: {t}");
        assert!(seen.borrow().is_empty(), "{name} {args} reached the platform");
    }
}

#[test]
fn the_model_is_told_why_a_pointer_action_was_refused() {
    for (code, words) in [
        (ErrorCode::ForegroundRequired, "activate_app"),
        (ErrorCode::InvalidInput, "not inside any window"),
        (ErrorCode::UserActive, "nothing was sent"),
        (ErrorCode::Unsupported, "no position on screen"),
    ] {
        let (mut b, _) = backend(Err(code));
        let (t, e) = tool(&mut b, "click_at", json!({"app": "TextEdit", "x": 1, "y": 2}));
        assert!(e && t.starts_with(&format!("error: {code}:")) && t.contains(words), "{code}: {t}");
    }
    // other errors keep the usual text
    let (mut b, _) = backend(Err(ErrorCode::PermissionDenied));
    assert!(tool(&mut b, "hover", json!({"app": "TextEdit", "x": 1, "y": 2})).0.contains("Accessibility"));
}

#[test]
fn pointer_steps_work_in_run_steps_and_a_bad_one_stops_the_batch_before_it_starts() {
    let (mut b, seen) = backend(Ok(()));
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "steps": [
        {"tool": "hover", "x": 5, "y": 5}, {"tool": "click_at", "x": 5, "y": 5, "count": 2}, {"tool": "scroll", "x": 5, "y": 5, "dy": 2}, {"tool": "drag", "x": 1, "y": 1, "to_x": 9, "to_y": 9},
    ]}));
    assert!(!e, "{t}");
    assert_eq!(seen.borrow().len(), 4);
    let (mut b, seen) = backend(Ok(()));
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "steps": [
        {"tool": "hover", "x": 5, "y": 5}, {"tool": "scroll", "x": 5, "y": 5},
    ]}));
    assert!(e && t.contains("step 2") && t.contains("Nothing was run"), "{t}");
    assert!(seen.borrow().is_empty());
}

#[test]
fn pointer_dry_run_plans_and_never_reaches_the_platform() {
    let (mut b, seen) = backend(Ok(()));
    let (t, e) = tool(&mut b, "click_at", json!({"app": "TextEdit", "x": 5, "y": 5, "dry_run": true}));
    assert!(!e && t.starts_with("dry run"), "{t}");
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "dry_run": true, "steps": [
        {"tool": "hover", "x": 5, "y": 5}, {"tool": "scroll", "x": 5, "y": 5, "dy": 2},
    ]}));
    assert!(!e && t.contains("dry run of 2 steps"), "{t}");
    assert!(seen.borrow().is_empty());
}

// ---- the foreground rule: `block` (the default) is exactly what it was before the rule existed

/// The fake with Terminal in front, refusing like macOS a pointer action or a `cmd` chord while TextEdit is behind.
fn behind(rule: Option<deskhand_core::ForegroundRule>) -> Local<deskhand_core::FakePlatform> {
    let mut p = deskhand_core::FakePlatform::new("TextEdit");
    p.enforce_front = true;
    let e = Engine::new(p, Policy::deny(vec![]));
    Local(match rule { Some(r) => e.with_foreground(r), None => e })
}

fn call<P: Platform>(b: &mut Local<P>, name: &str, args: Value) -> (String, bool) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["result"]["isError"].as_bool().unwrap())
}

fn front_calls() -> Vec<(&'static str, Value)> {
    vec![
        ("click_at", json!({"app": "TextEdit", "x": 10, "y": 20})),
        ("click_at", json!({"app": "TextEdit", "id": "0.0"})),
        ("hover", json!({"app": "TextEdit", "x": 10, "y": 20})),
        ("drag", json!({"app": "TextEdit", "x": 1, "y": 2, "to_x": 30, "to_y": 40})),
        ("scroll", json!({"app": "TextEdit", "x": 5, "y": 5, "dy": 3})),
        ("scroll", json!({"app": "TextEdit", "x": 5, "y": 5, "dy": 40, "unit": "pixels"})),
        ("press_key", json!({"app": "TextEdit", "key": "cmd+s"})),
    ]
}

#[test]
fn under_block_a_pointer_action_or_a_cmd_chord_on_an_app_behind_is_refused_and_nothing_is_sent() {
    for rule in [None, Some(deskhand_core::ForegroundRule::Block)] {
        for (name, args) in front_calls() {
            let mut b = behind(rule);
            let (t, e) = call(&mut b, name, args.clone());
            assert!(e && t.starts_with("error: foreground_required:"), "{name} {args}: {t}");
            assert!(!t.contains("--foreground"), "block says nothing new: {t}");
            if name != "press_key" { assert!(t.contains("activate_app"), "{name}: {t}"); }
            assert!(b.0.platform.sent.borrow().is_empty(), "{name} {args}: nothing went out");
            assert_eq!(b.0.platform.frontmost().as_deref(), Some("Terminal"));
        }
    }
}

#[test]
fn under_allow_the_result_says_the_app_was_brought_forward_and_the_front_handed_back() {
    for (name, args) in front_calls() {
        let mut b = behind(Some(deskhand_core::ForegroundRule::Allow));
        let (t, e) = call(&mut b, name, args.clone());
        assert!(!e, "{name} {args}: {t}");
        assert!(t.contains("[foreground: brought TextEdit forward for this action (--foreground allow); the front was handed back to Terminal]"), "{name}: {t}");
        assert_eq!(b.0.platform.frontmost().as_deref(), Some("Terminal"));
        let (t, e) = call(&mut b, name, { let mut a = args.clone(); a["dry_run"] = json!(true); a });
        assert!(!e && t.contains("would bring TextEdit forward (--foreground allow)"), "{name} dry run: {t}");
    }
}

#[test]
fn under_allow_a_refusal_after_the_bring_forward_does_not_send_the_model_to_activate_app() {
    for (name, args) in front_calls() {
        let mut b = behind(Some(deskhand_core::ForegroundRule::Allow));
        b.0.platform.covered = true; // another app's window over every point
        let (t, e) = call(&mut b, name, args.clone());
        if name == "press_key" { assert!(!e, "a chord is not aimed at a point: {t}"); continue; }
        assert!(e && t.starts_with("error: foreground_required: nothing was sent: deskhand was allowed to bring the app forward"), "{name}: {t}");
        assert!(t.contains("activate_app and retrying will not get past that") && t.contains("Detail: TextEdit was brought forward for this action (--foreground allow)"), "{name}: {t}");
        assert_eq!(b.0.platform.frontmost().as_deref(), Some("Terminal"), "handed back");
    }
}
