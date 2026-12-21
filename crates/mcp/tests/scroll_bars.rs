//! `scroll` by element id under `--compat`: the area's own scroll bars first (no pointer, so the app may stay in the background), the
//! pointer only when the area has no bar to move, and any other refusal is final.
use deskhand_core::{Action, ElementId, Engine, ErrorCode, Node, Outcome, Platform, Pointer, Policy, Verb};
use deskhand_mcp::{handle, Compat, Local};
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

fn rig(bars: Bars) -> (Compat<Local<Desk>>, Rc<RefCell<Vec<String>>>) {
    let acts = Rc::new(RefCell::new(vec![]));
    (Compat::new(Local(Engine::new(Desk { acts: acts.clone(), bars }, Policy::deny(vec![])))), acts)
}
fn call(b: &mut impl deskhand_mcp::Backend, name: &str, args: Value) -> (bool, String) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["isError"].as_bool().unwrap_or(false), r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string())
}
fn area(b: &mut impl deskhand_mcp::Backend) -> String {
    let (_, state) = call(b, "get_app_state", json!({"app": "Doc App"}));
    state.lines().find(|l| l.contains("TextArea")).and_then(|l| l.split_whitespace().next()).expect("a text area").trim_matches(['[', ']']).to_string()
}

#[test]
fn the_bars_move_and_no_pointer_is_used() {
    let (mut b, acts) = rig(Bars::Moves);
    let id = area(&mut b);
    let (err, text) = call(&mut b, "scroll", json!({"element_id": id, "direction": "down", "amount": 7}));
    assert!(!err && text.contains("0.00 -> 0.05"), "{text}");
    assert_eq!(acts.borrow().as_slice(), ["perform scroll:7:0"]);
}

#[test]
fn each_direction_is_a_signed_line_count() {
    for (dir, want) in [("up", "scroll:-3:0"), ("down", "scroll:3:0"), ("left", "scroll:0:-3"), ("right", "scroll:0:3")] {
        let (mut b, acts) = rig(Bars::Moves);
        let id = area(&mut b);
        let (err, text) = call(&mut b, "scroll", json!({"element_id": id, "direction": dir, "amount": 3}));
        assert!(!err, "{dir}: {text}");
        assert_eq!(acts.borrow().as_slice(), [format!("perform {want}")], "{dir}");
    }
}

#[test]
fn an_area_with_no_bar_falls_back_to_the_pointer() {
    let (mut b, acts) = rig(Bars::NoBar);
    let id = area(&mut b);
    let (_, text) = call(&mut b, "scroll", json!({"element_id": id, "direction": "down", "amount": 2}));
    let acts = acts.borrow();
    assert_eq!(acts[0], "perform scroll:2:0", "bars first: {acts:?}");
    assert_eq!(acts.as_slice(), ["perform scroll:2:0", "pointer scroll 0 2"]);
    assert!(text.contains("via event"), "{text}");
}

#[test]
fn any_other_refusal_is_final_and_the_pointer_is_not_tried() {
    for code in [ErrorCode::NotFound, ErrorCode::Unavailable] {
        let (mut b, acts) = rig(Bars::Refuses(code));
        let id = area(&mut b);
        let (err, text) = call(&mut b, "scroll", json!({"element_id": id, "direction": "down"}));
        assert!(err, "{code:?}: {text}");
        assert_eq!(acts.borrow().as_slice(), ["perform scroll:5:0"], "{code:?}");
    }
}
