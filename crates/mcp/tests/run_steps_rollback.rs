//! `run_steps` with `rollback: true` (roadmap R3.4): when a step fails, the value edits that earlier steps of the
//! batch made are put back through the engine's undo history, and the answer says which steps were put back and
//! which could not be. Fake platform only; nothing here touches a real app.
use deskhand_core::{Action, Engine, ErrorCode, FakePlatform, Node, Outcome, Platform, Policy};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};
use std::cell::Cell;
use std::rc::Rc;

fn backend() -> Local<FakePlatform> {
    Local(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])))
}

fn tool<P: Platform>(b: &mut Local<P>, name: &str, args: Value) -> (String, bool) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["result"]["isError"].as_bool().unwrap())
}

/// What the text area holds now, read straight off the tree (not through a tool that might be under test).
fn area<P: Platform>(b: &mut Local<P>) -> String {
    let t = b.0.tree("TextEdit").unwrap();
    t.find_by_id("0.1").and_then(|n| n.value.clone()).unwrap_or_default()
}

fn set(text: &str) -> Value { json!({"tool": "set_value", "id": "0.1", "text": text}) }
fn append(text: &str) -> Value { json!({"tool": "append_text", "id": "0.1", "text": text}) }
fn fail() -> Value { json!({"tool": "press", "id": "9.9"}) }

/// The answer's line that starts with `prefix`, or "" (the lines are `rolled back: ...` and `NOT rolled back: ...`).
fn line<'a>(text: &'a str, prefix: &str) -> &'a str {
    text.lines().find(|l| l.starts_with(prefix)).unwrap_or("")
}

#[test]
fn a_failed_batch_with_rollback_puts_back_the_earlier_value_edits_in_reverse_order() {
    let mut b = backend();
    tool(&mut b, "set_value", json!({"app": "TextEdit", "id": "0.1", "text": "original"}));
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "rollback": true, "steps": [set("one"), append(" two"), json!({"tool": "type_text", "text": " three"}), fail(), set("never")]}));
    assert!(e, "{t}");
    assert_eq!(area(&mut b), "original", "all three edits were put back: {t}");
    let rolled = line(&t, "rolled back: ");
    assert!(rolled.contains("step 1 set_value") && rolled.contains("step 2 append_text") && rolled.contains("step 3 type_text"), "{t}");
    assert!(!t.contains("5. "), "the step after the failure never ran: {t}");
    assert!(t.contains("4. press: FAILED") && t.contains("stopped at step 4 of 5"), "{t}");
    assert!(!t.contains("were not undone"), "with rollback the answer must not claim the opposite: {t}");
}

#[test]
fn without_rollback_nothing_is_undone_and_the_answer_says_so() {
    let mut b = backend();
    for args in [json!({"app": "TextEdit", "steps": [set("kept"), fail()]}), json!({"app": "TextEdit", "rollback": false, "steps": [set("kept"), fail()]})] {
        let (t, e) = tool(&mut b, "run_steps", args);
        assert!(e, "{t}");
        assert_eq!(area(&mut b), "kept", "{t}");
        assert!(t.contains("not undone"), "{t}");
        assert!(line(&t, "rolled back: ").is_empty() && line(&t, "NOT rolled back: ").is_empty(), "{t}");
        tool(&mut b, "set_value", json!({"app": "TextEdit", "id": "0.1", "text": ""}));
    }
}

#[test]
fn a_press_or_a_key_is_never_claimed_rolled_back() {
    let mut b = backend();
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "rollback": true, "steps": [
        set("one"),
        json!({"tool": "press", "id": "0.0"}),
        json!({"tool": "press_key", "key": "Return"}),
        fail(),
    ]}));
    assert!(e, "{t}");
    assert_eq!(area(&mut b), "", "the value edit was put back");
    let rolled = line(&t, "rolled back: ");
    assert!(rolled.contains("step 1 set_value") && !rolled.contains("step 2") && !rolled.contains("step 3"), "{t}");
    let not = line(&t, "NOT rolled back: ");
    assert!(not.contains("step 2 press") && not.contains("step 3 press_key"), "the press and the key are named as not undone: {t}");
}

#[test]
fn a_step_that_changed_nothing_does_not_pull_an_older_change_out_of_the_history() {
    // set_value of what is already there keeps no undo record. A rollback that undid "once per value step" would
    // pop the record of the person's own earlier edit (made before the batch) instead.
    let mut b = backend();
    tool(&mut b, "set_value", json!({"app": "TextEdit", "id": "0.1", "text": "mine"}));
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "rollback": true, "steps": [set("mine"), fail()]}));
    assert!(e, "{t}");
    assert_eq!(area(&mut b), "mine", "the edit made before the batch is not undone: {t}");
    assert!(line(&t, "rolled back: ").is_empty(), "{t}");
    assert!(line(&t, "NOT rolled back: ").contains("step 1 set_value"), "named, with the reason: {t}");
    // and that edit is still in the history for a later undo
    let (u, ue) = tool(&mut b, "undo", json!({"app": "TextEdit"}));
    assert!(!ue && area(&mut b).is_empty(), "{u}");
}

#[test]
fn an_undo_step_inside_the_batch_is_counted_so_the_rollback_stops_at_the_batch_edge() {
    // step 1 edits, step 2 undoes it (the record is spent), step 3 fails. Rolling back must not undo once more:
    // that would reach the edit made before the batch.
    let mut b = backend();
    tool(&mut b, "set_value", json!({"app": "TextEdit", "id": "0.1", "text": "before-batch"}));
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "rollback": true, "steps": [set("x"), json!({"tool": "undo"}), fail()]}));
    assert!(e, "{t}");
    assert_eq!(area(&mut b), "before-batch", "{t}");
    assert!(line(&t, "rolled back: ").contains("step 1 set_value") && line(&t, "rolled back: ").contains("step 2"), "step 1 is reported as already put back by step 2: {t}");
    assert!(line(&t, "NOT rolled back: ").contains("step 2 undo"), "an undo itself cannot be undone: {t}");
}

#[test]
fn an_edit_that_something_else_changed_since_is_reported_not_forced() {
    // the press changes the text area (a click effect) after step 1 set it: step 1's undo would be a conflict
    let mut b = Local(Engine::new(FakePlatform::new("TextEdit").on_click("0.0", "0.1", "!"), Policy::deny(vec![])));
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "rollback": true, "steps": [set("one"), json!({"tool": "press", "id": "0.0"}), fail()]}));
    assert!(e, "{t}");
    assert_eq!(area(&mut b), "one!", "nothing was forced over the newer value: {t}");
    assert!(line(&t, "rolled back: ").is_empty(), "{t}");
    let not = line(&t, "NOT rolled back: ");
    assert!(not.contains("step 1 set_value") && not.contains("changed"), "{t}");
}

#[test]
fn a_rollback_that_cannot_proceed_stops_instead_of_undoing_the_wrong_change() {
    // The platform refuses the write of the undo of step 3, once. Its record stays on top of the history, so an undo
    // made "for step 2" next would put step 3 back instead (and "step 1" would get step 2's): the rollback must stop
    // at the refusal, leave the value as it is and say why, not carry on and report steps it did not put back.
    struct Flaky { inner: FakePlatform, refusals: Rc<Cell<u32>>, armed: Cell<bool> }
    impl Platform for Flaky {
        fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.inner.tree(app) }
        fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> {
            if matches!(a, Action::Click(_)) { self.armed.set(true); } // the press of the batch: from here the next write is refused
            if self.armed.get() && matches!(a, Action::SetValue(..)) { self.armed.set(false); self.refusals.set(self.refusals.get() + 1); return Err(ErrorCode::Unavailable); }
            self.inner.act(app, a)
        }
    }
    let refusals = Rc::new(Cell::new(0));
    let mut b = Local(Engine::new(Flaky { inner: FakePlatform::new("TextEdit"), refusals: refusals.clone(), armed: Cell::new(false) }, Policy::deny(vec![])));
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "rollback": true, "steps": [set("a"), append("b"), append("c"), json!({"tool": "press", "id": "0.0"}), fail()]}));
    assert!(e, "{t}");
    assert_eq!(refusals.get(), 1, "exactly one undo was attempted: {t}");
    assert_eq!(area(&mut b), "abc", "no undo got through, and none was applied to the wrong change: {t}");
    assert!(line(&t, "rolled back: ").is_empty(), "{t}");
    let not = line(&t, "NOT rolled back: ");
    assert!(not.contains("step 3 append_text") && not.contains("step 2 append_text") && not.contains("step 1 set_value"), "every edit is named as not put back: {t}");
}

#[test]
fn a_batch_that_succeeds_is_unchanged_by_rollback() {
    let mut b = backend();
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "rollback": true, "steps": [set("one"), append(" two")]}));
    assert!(!e, "{t}");
    assert!(t.starts_with("ran all 2 steps"), "{t}");
    assert_eq!(area(&mut b), "one two");
    assert!(line(&t, "rolled back: ").is_empty(), "{t}");
}

#[test]
fn rollback_must_be_a_boolean_and_is_checked_before_anything_runs() {
    let mut b = backend();
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "rollback": "yes", "steps": [set("x")]}));
    assert!(e && t.contains("invalid_input"), "{t}");
    assert_eq!(area(&mut b), "", "nothing ran");
}

#[test]
fn a_dry_run_with_rollback_runs_nothing() {
    let mut b = backend();
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "rollback": true, "dry_run": true, "steps": [set("x"), fail()]}));
    assert!(!e, "{t}");
    assert_eq!(area(&mut b), "");
    assert!(t.starts_with("dry run of 2 steps"), "{t}");
}

#[test]
fn the_tool_list_offers_rollback_as_an_optional_boolean_defaulting_to_off() {
    let mut b = backend();
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let r: Value = serde_json::from_str(&handle(&mut b, &req.to_string()).unwrap()).unwrap();
    let tool = r["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "run_steps").unwrap().clone();
    let p = &tool["inputSchema"]["properties"]["rollback"];
    assert_eq!(p["type"], "boolean", "{tool}");
    assert!(!tool["inputSchema"]["required"].as_array().unwrap().iter().any(|x| x == "rollback"), "optional");
    assert!(tool["description"].as_str().unwrap().contains("rollback"), "the description says what it does");
}

#[test]
fn a_step_whose_expect_failed_after_it_wrote_is_put_back_with_the_rest() {
    // the write landed and was kept for undo; only the check after it failed. The batch stopped there, so it is rolled back too.
    let mut b = backend();
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "rollback": true, "steps": [
        set("one"),
        json!({"tool": "set_value", "id": "0.1", "text": "two", "expect": {"value_contains": {"text": "NOT THERE"}}}),
    ]}));
    assert!(e, "{t}");
    assert_eq!(area(&mut b), "", "both writes were put back: {t}");
    let rolled = line(&t, "rolled back: ");
    assert!(rolled.contains("step 1 set_value") && rolled.contains("step 2 set_value"), "{t}");
}

#[test]
fn a_step_waiting_for_the_person_is_held_not_failed_and_nothing_is_rolled_back() {
    use deskhand_core::{AskRules, Policy};
    let policy = Policy::deny(vec![]).with_ask(AskRules { actions: vec!["press".into()], ..Default::default() });
    // somebody is connected who can approve, so the press is parked for them
    let mut b = Local(Engine::new(FakePlatform::new("TextEdit"), policy).with_approver(true));
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "rollback": true, "steps": [set("one"), json!({"tool": "press", "id": "0.0"})]}));
    assert!(e && t.contains("approval_required"), "{t}");
    assert_eq!(area(&mut b), "one", "a held step is not a failure: the earlier edit stays: {t}");
    assert!(line(&t, "rolled back: ").is_empty() && t.contains("nothing was rolled back") && t.contains("waiting for the person"), "{t}");
}

#[test]
fn a_refusal_that_nobody_can_approve_is_a_failure_and_does_roll_back() {
    use deskhand_core::{AskRules, Policy};
    let policy = Policy::deny(vec![]).with_ask(AskRules { actions: vec!["press".into()], ..Default::default() });
    let mut b = Local(Engine::new(FakePlatform::new("TextEdit"), policy)); // no approver connected
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "TextEdit", "rollback": true, "steps": [set("one"), json!({"tool": "press", "id": "0.0"})]}));
    assert!(e && t.contains("approval_denied"), "{t}");
    assert_eq!(area(&mut b), "", "{t}");
    assert!(line(&t, "rolled back: ").contains("step 1 set_value"), "{t}");
}
