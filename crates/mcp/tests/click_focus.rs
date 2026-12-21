//! `click` by element id under `--compat`: the accessibility press, and, for an element that has none (a text field or area: what a model
//! clicks to focus it), keyboard focus instead, said plainly. Nothing is clicked with a pointer.
use deskhand_core::{Action, ElementId, Engine, ErrorCode, Node, Outcome, Platform, Policy, Verb};
use deskhand_mcp::{handle, Compat, Local};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// An app with a text area (no press action; it can take focus), a button (pressable) and a label (neither).
struct Desk { acts: Rc<RefCell<Vec<String>>>, focus_works: bool }
impl Platform for Desk {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        Ok(Node::new("", "AXApplication").with_title(app).with_children(vec![
            Node::new("0", "AXWindow").with_title("Doc").with_children(vec![
                Node::new("0.0", "AXTextArea"), Node::new("0.1", "AXButton").with_title("Go"), Node::new("0.2", "AXStaticText").with_title("note"),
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

fn rig(focus_works: bool) -> (Compat<Local<Desk>>, Rc<RefCell<Vec<String>>>) {
    let acts = Rc::new(RefCell::new(vec![]));
    (Compat::new(Local(Engine::new(Desk { acts: acts.clone(), focus_works }, Policy::deny(vec![])))), acts)
}
fn call(b: &mut impl deskhand_mcp::Backend, name: &str, args: Value) -> (bool, String) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["isError"].as_bool().unwrap_or(false), r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string())
}
fn id_of(state: &str, role: &str) -> String {
    state.lines().find(|l| l.contains(role)).and_then(|l| l.split_whitespace().next()).unwrap_or_else(|| panic!("no {role} in {state}")).trim_matches(['[', ']']).to_string()
}

#[test]
fn a_field_with_no_press_action_is_given_focus_and_the_answer_says_what_happened() {
    let (mut b, acts) = rig(true);
    let (_, state) = call(&mut b, "get_app_state", json!({"app": "Doc App"}));
    let (err, text) = call(&mut b, "click", json!({"element_id": id_of(&state, "TextArea")}));
    assert!(!err, "{text}");
    assert!(text.contains("focus") && text.contains("no press action") && text.contains("nothing was clicked with a pointer"), "{text}");
    let acts = acts.borrow();
    assert!(acts[0].starts_with("Click") && acts[1].starts_with("Perform"), "press first, then focus: {acts:?}");
}

#[test]
fn a_pressable_element_is_pressed_and_never_focused() {
    let (mut b, acts) = rig(true);
    let (_, state) = call(&mut b, "get_app_state", json!({"app": "Doc App"}));
    let (err, text) = call(&mut b, "click", json!({"element_id": id_of(&state, "Button")}));
    assert!(!err && text.contains("pressed") && !text.contains("no press action"), "{text}");
    assert_eq!(acts.borrow().len(), 1, "{:?}", acts.borrow());
}

#[test]
fn an_element_that_can_neither_be_pressed_nor_focused_keeps_the_presses_own_refusal() {
    let (mut b, _) = rig(false);
    let (_, state) = call(&mut b, "get_app_state", json!({"app": "Doc App"}));
    for role in ["StaticText", "TextArea"] {
        let (err, text) = call(&mut b, "click", json!({"element_id": id_of(&state, role)}));
        assert!(err && text.contains("unsupported") && !text.contains("focus"), "{role}: {text}");
    }
}

#[test]
fn a_click_with_a_count_or_a_point_is_still_a_pointer_click_and_not_a_focus() {
    let (mut b, acts) = rig(true);
    let (_, state) = call(&mut b, "get_app_state", json!({"app": "Doc App"}));
    let (_, _) = call(&mut b, "click", json!({"element_id": id_of(&state, "TextArea"), "click_count": 2}));
    assert!(acts.borrow().iter().all(|a| !a.starts_with("Perform")), "{:?}", acts.borrow());
}
