//! Anchored pointer targets through the tools: `id` with `rx`, `ry` (and `margin`) on `click_at`, `hover`, `drag`
//! and `scroll`, in `run_steps`, and in a dry run. The platform here has a canvas whose bounds can change between
//! calls, and records what reaches it: a point, worked out from the bounds at the time of the call.
use deskhand_core::{Action, Bounds, Engine, ErrorCode, Node, Outcome, Platform, Policy, Pointer, Spot};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

struct Paint { canvas: Rc<RefCell<Option<Bounds>>>, seen: Rc<RefCell<Vec<Action>>> }

impl Platform for Paint {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        let mut canvas = Node::new("", "AXGroup").with_title("Canvas");
        canvas.bounds = *self.canvas.borrow();
        let mut t = Node::new("", "AXApplication").with_title(app).with_children(vec![Node::new("", "AXWindow").with_title("Doc").with_children(vec![canvas])]);
        t.assign_ids();
        Ok(t)
    }
    fn act(&self, _: &str, a: &Action) -> Result<Outcome, ErrorCode> {
        self.seen.borrow_mut().push(a.clone());
        let Action::Pointer(p) = a else { return Ok(Outcome::new("did it", false)) };
        Ok(Outcome::new(format!("{}; effect not read back", p.describe()), false).with_delivery("event"))
    }
}

type Rig = (Local<Paint>, Rc<RefCell<Option<Bounds>>>, Rc<RefCell<Vec<Action>>>);

fn rig() -> Rig {
    let (canvas, seen) = (Rc::new(RefCell::new(Some(Bounds::new(100, 50, 200, 100)))), Rc::new(RefCell::new(vec![])));
    (Local(Engine::new(Paint { canvas: canvas.clone(), seen: seen.clone() }, Policy::deny(vec![]))), canvas, seen)
}

fn tool(b: &mut Local<Paint>, name: &str, mut args: Value) -> (String, bool) {
    args["app"] = json!("Paint");
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["result"]["isError"].as_bool().unwrap())
}

fn pt(x: i32, y: i32) -> Spot { Spot::Point { x, y } }
fn last(seen: &Rc<RefCell<Vec<Action>>>) -> Pointer {
    match seen.borrow().last() { Some(Action::Pointer(p)) => p.clone(), other => panic!("{other:?}") }
}

/// The canvas is the only element with an id of its own to name: the first read finds it.
fn canvas(b: &mut Local<Paint>) -> String {
    let (t, e) = tool(b, "find", json!({"role": "AXGroup"}));
    assert!(!e, "{t}");
    t.split(['[', ']']).nth(1).unwrap().to_string()
}

#[test]
fn every_pointer_tool_takes_an_anchor_and_the_platform_gets_the_point() {
    let (mut b, bounds, seen) = rig();
    let id = canvas(&mut b);
    let (t, e) = tool(&mut b, "click_at", json!({"id": id, "rx": 0.72, "ry": 0.18}));
    assert!(!e && t.contains("-> (243, 68)") && t.contains("via event"), "{t}");
    assert_eq!(last(&seen), Pointer::Click { at: pt(243, 68), button: deskhand_core::Button::Left, count: 1 });
    tool(&mut b, "click_at", json!({"id": id, "rx": 0, "ry": 0, "margin": 10.0, "button": "right"}));
    assert_eq!(last(&seen), Pointer::Click { at: pt(110, 60), button: deskhand_core::Button::Right, count: 1 });
    tool(&mut b, "hover", json!({"id": id, "rx": 1, "ry": 1}));
    assert_eq!(last(&seen), Pointer::Hover { at: pt(299, 149) });
    tool(&mut b, "scroll", json!({"id": id, "rx": 0.5, "ry": 0.5, "dy": 3}));
    assert!(matches!(last(&seen), Pointer::Scroll { at, dy: 3, .. } if at == pt(200, 100)));
    // a slider track: drag from 10% to 90% of its width, at mid height
    tool(&mut b, "drag", json!({"id": id, "rx": 0.1, "ry": 0.5, "to_id": id, "to_rx": 0.9, "to_ry": 0.5}));
    assert_eq!(last(&seen), Pointer::Drag { from: pt(120, 100), to: pt(279, 100) });
    // the window moved: the same call lands somewhere else, because it is measured when it is made
    *bounds.borrow_mut() = Some(Bounds::new(1000, 600, 400, 200));
    tool(&mut b, "click_at", json!({"id": id, "rx": 0.5, "ry": 0.5}));
    assert_eq!(last(&seen), Pointer::Click { at: pt(1200, 700), button: deskhand_core::Button::Left, count: 1 });
}

#[test]
fn a_bad_anchor_is_refused_before_anything_is_read_or_sent() {
    let bad: Vec<(&str, Value, &str)> = vec![
        ("click_at", json!({"id": "0.0.0", "rx": 1.5, "ry": 0.5}), "`rx`"),
        ("click_at", json!({"id": "0.0.0", "rx": 0.5, "ry": -0.1}), "`ry`"),
        ("click_at", json!({"id": "0.0.0", "rx": 0.5}), "both `rx` and `ry`"),
        ("click_at", json!({"rx": 0.5, "ry": 0.5}), "go with an element id"),
        ("click_at", json!({"id": "0.0.0", "rx": 0.5, "ry": 0.5, "x": 3, "y": 4}), "not both"),
        ("click_at", json!({"id": "0.0.0", "rx": 0.5, "ry": 0.5, "margin": -2}), "margin"),
        ("click_at", json!({"id": "0.0.0", "rx": 0.5, "ry": 0.5, "margin": 1e12}), "not a usable number"),
        ("click_at", json!({"id": "0.0.0", "rx": 0.5, "ry": 0.5, "to_rx": 0.5}), "destination"),
        ("hover", json!({"id": "0.0.0", "margin": 3}), "both `rx` and `ry`"),
        ("drag", json!({"id": "0.0.0", "rx": 0.1, "ry": 0.5, "to_id": "0.0.0", "to_rx": 2.0, "to_ry": 0.5}), "the end"),
        ("drag", json!({"id": "0.0.0", "rx": 0.1, "ry": 0.5, "to_id": "0.0.0", "to_rx": 0.1, "to_ry": 0.5}), "same place"),
        ("scroll", json!({"id": "0.0.0", "rx": 0.5, "ry": 0.5}), "non-zero"),
    ];
    for (name, args, what) in bad {
        let (mut b, _, seen) = rig();
        let (t, e) = tool(&mut b, name, args.clone());
        assert!(e && t.starts_with("error: invalid_input") && t.contains(what), "{name} {args}: {t}");
        assert!(seen.borrow().is_empty());
    }
}

#[test]
fn an_element_that_cannot_be_aimed_into_says_why_and_sends_nothing() {
    for (bounds, code, words) in [
        (None, "unsupported", "no position on screen"),
        (Some(Bounds::new(5, 5, 0, 30)), "invalid_input", "no width or no height"),
        (Some(Bounds::new(5, 5, 20, 20)), "invalid_input", "margin"),
    ] {
        let (mut b, canvas_bounds, seen) = rig();
        let id = canvas(&mut b);
        *canvas_bounds.borrow_mut() = bounds;
        let margin = if words == "margin" { 10 } else { 0 };
        let (t, e) = tool(&mut b, "click_at", json!({"id": id, "rx": 0.5, "ry": 0.5, "margin": margin}));
        assert!(e && t.starts_with(&format!("error: {code}")) && t.contains(words), "{t}");
        assert!(seen.borrow().is_empty());
    }
    let (mut b, _, seen) = rig();
    let (t, e) = tool(&mut b, "click_at", json!({"id": "0.7.7", "rx": 0.5, "ry": 0.5}));
    assert!(e && t.starts_with("error: not_found"), "{t}");
    assert!(seen.borrow().is_empty());
}

#[test]
fn anchors_work_in_run_steps_and_a_bad_one_stops_the_batch_before_it_starts() {
    let (mut b, _, seen) = rig();
    let id = canvas(&mut b);
    let (t, e) = tool(&mut b, "run_steps", json!({"steps": [
        {"tool": "hover", "id": id, "rx": 0.25, "ry": 0.25},
        {"tool": "click_at", "id": id, "rx": 0.75, "ry": 0.75, "margin": 4},
        {"tool": "drag", "id": id, "rx": 0.0, "ry": 0.0, "to_id": id, "to_rx": 1.0, "to_ry": 1.0},
    ]}));
    assert!(!e, "{t}");
    let acts: Vec<Pointer> = seen.borrow().iter().map(|a| match a { Action::Pointer(p) => p.clone(), o => panic!("{o:?}") }).collect();
    assert_eq!(acts, vec![
        Pointer::Hover { at: pt(150, 75) },
        Pointer::Click { at: pt(247, 122), button: deskhand_core::Button::Left, count: 1 },
        Pointer::Drag { from: pt(100, 50), to: pt(299, 149) },
    ]);
    let (mut b, _, seen) = rig();
    let id = canvas(&mut b);
    let (t, e) = tool(&mut b, "run_steps", json!({"steps": [
        {"tool": "hover", "id": id, "rx": 0.25, "ry": 0.25}, {"tool": "click_at", "id": id, "rx": 3.0, "ry": 0.5},
    ]}));
    assert!(e && t.contains("step 2") && t.contains("Nothing was run"), "{t}");
    assert!(seen.borrow().is_empty());
}

#[test]
fn a_dry_run_reports_the_resolved_point_for_the_tool_and_for_run_steps() {
    let (mut b, bounds, seen) = rig();
    let id = canvas(&mut b);
    let (t, e) = tool(&mut b, "click_at", json!({"id": id, "rx": 0.72, "ry": 0.18, "dry_run": true}));
    assert!(!e && t.starts_with("dry run") && t.contains("(243, 68)"), "{t}");
    let (t, e) = tool(&mut b, "drag", json!({"id": id, "rx": 0.0, "ry": 0.0, "to_id": id, "to_rx": 1.0, "to_ry": 1.0, "dry_run": true}));
    assert!(!e && t.contains("(100, 50)") && t.contains("(299, 149)"), "{t}");
    let (t, e) = tool(&mut b, "run_steps", json!({"dry_run": true, "steps": [{"tool": "hover", "id": id, "rx": 0.5, "ry": 0.5}, {"tool": "scroll", "id": id, "rx": 1, "ry": 1, "dy": 2}]}));
    assert!(!e && t.contains("(200, 100)") && t.contains("(299, 149)"), "{t}");
    assert!(seen.borrow().is_empty(), "a dry run sends nothing");
    // and says so when it would be refused
    *bounds.borrow_mut() = Some(Bounds::new(0, 0, 0, 0));
    let (t, _) = tool(&mut b, "click_at", json!({"id": id, "rx": 0.5, "ry": 0.5, "dry_run": true}));
    assert!(t.contains("REFUSED") && t.contains("invalid_input"), "{t}");
}
