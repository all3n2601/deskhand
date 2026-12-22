//! `press` by element id: the accessibility press, and, for an element that has none (a text field or area: what a model presses to
//! focus it), keyboard focus instead, said plainly. Nothing is clicked with a pointer. Only `unsupported` falls back: any other refusal is final.
use deskhand_core::{Action, ElementId, Engine, ErrorCode, Node, Outcome, Platform, Policy, RiskyMode, Verb};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// An app with a field (a text area unless told otherwise: no press action, but it can take focus), a button (pressable) and a label (neither).
struct Desk { acts: Rc<RefCell<Vec<String>>>, focus_works: bool, field: (&'static str, &'static str) }
impl Platform for Desk {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        Ok(Node::new("", "AXApplication").with_title(app).with_children(vec![
            Node::new("0", "AXWindow").with_title("Doc").with_children(vec![
                Node::new("0.0", self.field.0).with_title(self.field.1), Node::new("0.1", "AXButton").with_title("Go"), Node::new("0.2", "AXStaticText").with_title("note"),
            ]),
        ]))
    }
    fn act(&self, _: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        self.acts.borrow_mut().push(format!("{action:?}"));
        match action {
            Action::Click(ElementId(id)) if id == "0.1" => Ok(Outcome::new("pressed 0.1".to_string(), false)),
            Action::Click(_) => Err(ErrorCode::Unsupported),
            Action::Perform(ElementId(id), Verb::Focus) if self.focus_works && id == "0.0" => Ok(Outcome::new("focus 0.0".to_string(), false)),
            _ => Err(ErrorCode::Unsupported),
        }
    }
}

fn rig_with(focus_works: bool, field: (&'static str, &'static str), risky: Option<RiskyMode>) -> (Local<Desk>, Rc<RefCell<Vec<String>>>) {
    let acts = Rc::new(RefCell::new(vec![]));
    let mut engine = Engine::new(Desk { acts: acts.clone(), focus_works, field }, Policy::deny(vec![]));
    if let Some(r) = risky { engine = engine.with_risky(r); }
    (Local(engine), acts)
}
fn rig(focus_works: bool) -> (Local<Desk>, Rc<RefCell<Vec<String>>>) { rig_with(focus_works, ("AXTextArea", ""), None) }
fn call(b: &mut impl deskhand_mcp::Backend, name: &str, args: Value) -> (bool, String) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["isError"].as_bool().unwrap_or(false), r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string())
}
const FIELD: &str = "0.0";
const BUTTON: &str = "0.1";
const LABEL: &str = "0.2";

#[test]
fn a_field_with_no_press_action_is_given_focus_and_the_answer_says_what_happened() {
    let (mut b, acts) = rig(true);
    let (err, text) = call(&mut b, "press", json!({"app": "Doc App", "id": FIELD}));
    assert!(!err, "{text}");
    assert!(text.contains("focus") && text.contains("no press action") && text.contains("nothing was clicked with a pointer"), "{text}");
    let acts = acts.borrow();
    assert!(acts[0].starts_with("Click") && acts[1].starts_with("Perform"), "press first, then focus: {acts:?}");
}

#[test]
fn a_pressable_element_is_pressed_and_never_focused() {
    let (mut b, acts) = rig(true);
    let (err, text) = call(&mut b, "press", json!({"app": "Doc App", "id": BUTTON}));
    assert!(!err && text.contains("pressed") && !text.contains("no press action"), "{text}");
    assert_eq!(acts.borrow().len(), 1, "{:?}", acts.borrow());
}

#[test]
fn an_element_that_can_neither_be_pressed_nor_focused_keeps_the_presses_own_refusal() {
    let (mut b, _) = rig(false);
    for id in [LABEL, FIELD] {
        let (err, text) = call(&mut b, "press", json!({"app": "Doc App", "id": id}));
        assert!(err && text.contains("unsupported") && !text.contains("focus"), "{id}: {text}");
    }
}

#[test]
fn a_risky_labelled_field_with_no_press_action_stays_risky_blocked() {
    let (mut b, acts) = rig_with(true, ("AXGroup", "Delete"), Some(RiskyMode::Deny));
    call(&mut b, "read_tree", json!({"app": "Doc App"})); // the gate judges the element by the label it was read with
    let (err, text) = call(&mut b, "press", json!({"app": "Doc App", "id": FIELD}));
    assert!(err && text.starts_with("error: risky_blocked"), "{text}");
    assert!(acts.borrow().iter().all(|a| !a.starts_with("Perform")), "no focus was tried: {:?}", acts.borrow());
}
