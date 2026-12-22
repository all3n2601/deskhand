//! Native `scroll` by element id (in lines): the area's own scroll bars first (no pointer, so the app may stay in the background), the
//! pointer only when the area has no bar to move, and any other refusal is final. Pixels and a point keep the pointer.
use deskhand_core::{Action, ElementId, Engine, ErrorCode, Node, Outcome, Platform, Pointer, Policy, Verb};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// What the platform answers to the scroll-bar verb.
#[derive(Clone, Copy)]
enum Bars { Moves, NoBar, Refuses(ErrorCode) }

struct Desk { acts: Rc<RefCell<Vec<String>>>, bars: Bars }
impl Platform for Desk {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        Ok(Node::new("", "AXApplication").with_title(app).with_children(vec![
            Node::new("0", "AXWindow").with_title("Doc").with_children(vec![Node::new("0.0", "AXTextArea")]),
        ]))
    }
    fn act(&self, _: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        self.acts.borrow_mut().push(match action {
            Action::Perform(_, v) => format!("perform {}", v.label()),
            Action::Pointer(Pointer::Scroll { dx, dy, .. }) => format!("pointer scroll {dx} {dy}"),
            other => format!("{other:?}"),
        });
        match action {
            Action::Perform(ElementId(_), Verb::Scroll { dy, .. }) => match self.bars {
                Bars::Moves => Ok(Outcome::new(format!("scrolled {dy} lines: 0.00 -> 0.05"), true)),
                Bars::NoBar => Err(ErrorCode::Unsupported),
                Bars::Refuses(c) => Err(c),
            },
            Action::Pointer(_) => Ok(Outcome::new("scrolled with the pointer".to_string(), false).with_delivery("event")),
            _ => Err(ErrorCode::Unsupported),
        }
    }
}

fn rig(bars: Bars) -> (Local<Desk>, Rc<RefCell<Vec<String>>>) {
    let acts = Rc::new(RefCell::new(vec![]));
    (Local(Engine::new(Desk { acts: acts.clone(), bars }, Policy::deny(vec![]))), acts)
}
fn call(b: &mut impl deskhand_mcp::Backend, name: &str, args: Value) -> (bool, String) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["isError"].as_bool().unwrap_or(false), r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string())
}
const AREA: &str = "0.0";

#[test]
fn the_bars_move_and_no_pointer_is_used() {
    let (mut b, acts) = rig(Bars::Moves);
    let (err, text) = call(&mut b, "scroll", json!({"app": "Doc App", "id": AREA, "dy": 7, "unit": "lines"}));
    assert!(!err && text.contains("0.00 -> 0.05"), "{text}");
    assert!(text.contains("scroll bars"), "the answer says which route ran: {text}");
    assert_eq!(acts.borrow().as_slice(), ["perform scroll:7:0"]);
}

#[test]
fn lines_is_the_default_unit() {
    let (mut b, acts) = rig(Bars::Moves);
    let (err, text) = call(&mut b, "scroll", json!({"app": "Doc App", "id": AREA, "dy": 2}));
    assert!(!err, "{text}");
    assert_eq!(acts.borrow().as_slice(), ["perform scroll:2:0"]);
}

#[test]
fn each_direction_is_a_signed_line_count() {
    for (args, want) in [(json!({"dy": -3}), "scroll:-3:0"), (json!({"dy": 3}), "scroll:3:0"), (json!({"dx": -3}), "scroll:0:-3"), (json!({"dx": 3}), "scroll:0:3")] {
        let (mut b, acts) = rig(Bars::Moves);
        let mut a = args.clone();
        a["app"] = json!("Doc App");
        a["id"] = json!(AREA);
        a["unit"] = json!("lines");
        let (err, text) = call(&mut b, "scroll", a);
        assert!(!err, "{args}: {text}");
        assert_eq!(acts.borrow().as_slice(), [format!("perform {want}")], "{args}");
    }
}

#[test]
fn an_amount_beyond_what_perform_accepts_is_clamped_and_still_uses_the_bars() {
    let (mut b, acts) = rig(Bars::Moves);
    let (err, text) = call(&mut b, "scroll", json!({"app": "Doc App", "id": AREA, "dy": 150, "dx": -200, "unit": "lines"}));
    assert!(!err, "{text}");
    assert_eq!(acts.borrow().as_slice(), ["perform scroll:100:-100"]);
}

#[test]
fn an_area_with_no_bar_falls_back_to_the_pointer() {
    let (mut b, acts) = rig(Bars::NoBar);
    let (err, text) = call(&mut b, "scroll", json!({"app": "Doc App", "id": AREA, "dy": 2, "unit": "lines"}));
    assert!(!err, "{text}");
    let acts = acts.borrow();
    assert_eq!(acts[0], "perform scroll:2:0", "bars first: {acts:?}");
    assert_eq!(acts.as_slice(), ["perform scroll:2:0", "pointer scroll 0 2"]);
    assert!(text.contains("via event"), "{text}");
    assert!(text.contains("no scroll bar") && text.contains("pointer"), "the answer says which route ran: {text}");
}

#[test]
fn any_other_refusal_is_final_and_the_pointer_is_not_tried() {
    for code in [ErrorCode::NotFound, ErrorCode::Unavailable] {
        let (mut b, acts) = rig(Bars::Refuses(code));
        let (err, text) = call(&mut b, "scroll", json!({"app": "Doc App", "id": AREA, "dy": 5, "unit": "lines"}));
        assert!(err, "{code:?}: {text}");
        assert_eq!(acts.borrow().as_slice(), ["perform scroll:5:0"], "{code:?}");
    }
}

#[test]
fn pixels_and_points_keep_the_pointer_path() {
    let (mut b, acts) = rig(Bars::Moves);
    let (err, text) = call(&mut b, "scroll", json!({"app": "Doc App", "id": AREA, "dy": 40, "unit": "pixels"}));
    assert!(!err, "{text}");
    let (err, text) = call(&mut b, "scroll", json!({"app": "Doc App", "x": 20, "y": 20, "dy": 3}));
    assert!(!err, "{text}");
    let acts = acts.borrow();
    assert_eq!(acts.as_slice(), ["pointer scroll 0 40", "pointer scroll 0 3"], "perform was never called: {acts:?}");
}

#[test]
fn a_stop_refuses_the_bar_route_too() {
    let acts = Rc::new(RefCell::new(vec![]));
    let mut e = Engine::new(Desk { acts: acts.clone(), bars: Bars::Moves }, Policy::deny(vec![]));
    e.stop();
    let mut b = Local(e);
    let (err, text) = call(&mut b, "scroll", json!({"app": "Doc App", "id": AREA, "dy": 3, "unit": "lines"}));
    assert!(err && text.contains("stopped"), "{text}");
    assert!(acts.borrow().is_empty(), "no perform and no pointer call: {:?}", acts.borrow());
}
