//! `file_picker_state` and `file_picker_choose`: what reaches the engine, what the model is told about each way a
//! panel can refuse, and that no file can go unless the platform's file policy says so.
use deskhand_core::{Action, CapResult, Capability, Engine, ErrorCode, Node, Outcome, Platform, Policy};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

struct Desk { seen: Rc<RefCell<Vec<Capability>>>, fail: Option<ErrorCode>, allowed: Option<&'static str> }
impl Platform for Desk {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { Ok(Node::new("", "AXApplication").with_title(app)) }
    fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { Err(ErrorCode::Unsupported) }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        self.seen.borrow_mut().push(req.clone());
        if let Some(c) = self.fail { return Err(c); }
        match req {
            Capability::FilePickerState { app, .. } if app == "Empty" => Ok(CapResult::Text { text: "native Open panels linked to the app: 0\nOnly panels reached through the app's own accessibility tree are listed.".into() }),
            Capability::FilePickerState { .. } => Ok(CapResult::Text { text: "native Open panels linked to the app: 1\npicker_id=abc window=0".into() }),
            _ => Ok(CapResult::Done { summary: "picker_completed: the Open panel closed after the file was chosen".into(), verified: false }),
        }
    }
    fn judge_file(&self, path: &str) -> Result<String, ErrorCode> { match self.allowed { Some(d) if path.starts_with(d) => Ok(path.to_string()), _ => Err(ErrorCode::PolicyBlocked) } }
}

fn rig(fail: Option<ErrorCode>, allowed: Option<&'static str>) -> (Local<Desk>, Rc<RefCell<Vec<Capability>>>) {
    let seen = Rc::new(RefCell::new(vec![]));
    (Local(Engine::new(Desk { seen: seen.clone(), fail, allowed }, Policy::deny(vec![]))), seen)
}
fn call(b: &mut impl deskhand_mcp::Backend, name: &str, args: Value) -> (bool, String) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["isError"].as_bool().unwrap_or(false), r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string())
}

#[test]
fn the_state_goes_through_and_a_choice_is_handed_over_as_the_engine_judged_it() {
    let (mut b, seen) = rig(None, Some("/srv/up"));
    let (err, text) = call(&mut b, "file_picker_state", json!({"app": "Chrome", "window": 1}));
    assert!(!err && text.contains("picker_id=abc"), "{text}");
    assert_eq!(seen.borrow()[0], Capability::FilePickerState { app: "Chrome".into(), window: Some(1) });
    let (err, text) = call(&mut b, "file_picker_choose", json!({"app": "Chrome", "picker_id": "abc", "path": "/srv/up/cv.pdf", "timeout_seconds": 3}));
    assert!(!err && text.starts_with("picker_completed"), "{text}");
    assert_eq!(seen.borrow()[1], Capability::FilePickerChoose { app: "Chrome".into(), picker_id: "abc".into(), path: Some("/srv/up/cv.pdf".into()), timeout_ms: 3000 });
    let (err, _) = call(&mut b, "file_picker_choose", json!({"app": "Chrome", "picker_id": "abc", "action": "cancel", "path": "/etc/passwd"}));
    assert!(!err);
    assert_eq!(seen.borrow()[2], Capability::FilePickerChoose { app: "Chrome".into(), picker_id: "abc".into(), path: None, timeout_ms: 5000 }, "a cancel carries no file");
}

#[test]
fn nothing_goes_without_a_file_policy_and_bad_arguments_never_reach_the_engine() {
    let (mut b, seen) = rig(None, None);
    let (err, text) = call(&mut b, "file_picker_choose", json!({"app": "Chrome", "picker_id": "abc", "path": "/srv/up/cv.pdf"}));
    assert!(err && text.contains("policy_blocked") && text.contains("--upload-dirs"), "{text}");
    let (mut b2, seen2) = rig(None, Some("/srv/up"));
    for (args, word) in [
        (json!({"app": "Chrome", "picker_id": "abc"}), "path is required"),
        (json!({"app": "Chrome", "picker_id": "abc", "action": "delete", "path": "/srv/up/a"}), "choose or cancel"),
        (json!({"app": "Chrome", "path": "/srv/up/a"}), "picker_id"),
        (json!({"app": "Chrome", "picker_id": "abc", "path": "/srv/up/a", "timeout_seconds": 99}), "timeout_seconds"),
        (json!({"app": "Chrome", "picker_id": "abc", "path": "/srv/up/a", "timeout_seconds": "5"}), "timeout_seconds"),
        (json!({"app": "Chrome", "picker_id": "../x", "path": "/srv/up/a"}), "invalid_input"),
    ] {
        let (err, text) = call(&mut b2, "file_picker_choose", args.clone());
        assert!(err && text.contains(word), "{args}: {text}");
    }
    let (err, text) = call(&mut b2, "file_picker_state", json!({"app": "Chrome", "window": -1}));
    assert!(err && text.contains("window"), "{text}");
    assert!(seen.borrow().is_empty() && seen2.borrow().is_empty());
}

#[test]
fn each_way_a_panel_can_refuse_says_what_to_do_in_the_pickers_own_terms() {
    for (code, word) in [
        (ErrorCode::NotFound, "file_picker_state again"),
        (ErrorCode::Conflict, "window"),
        (ErrorCode::ForegroundRequired, "browser_upload_file"),
        (ErrorCode::VerifyFailed, "exactly that file"),
        (ErrorCode::Timeout, "may still be open"),
        (ErrorCode::Unsupported, "macOS"),
        (ErrorCode::PermissionDenied, "Accessibility"),
    ] {
        let (mut b, _) = rig(Some(code), Some("/srv/up"));
        let (err, text) = call(&mut b, "file_picker_choose", json!({"app": "Chrome", "picker_id": "abc", "path": "/srv/up/a.pdf"}));
        assert!(err && text.contains(word), "{code:?}: {text}");
        assert!(!text.contains("element") && !text.contains("clipboard"), "no wording about elements or the clipboard: {text}");
    }
}

#[test]
fn it_is_listed_read_only_with_this_schema() {
    let (mut b, _) = rig(None, None);
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    let r: Value = serde_json::from_str(&handle(&mut b, &req.to_string()).unwrap()).unwrap();
    let tools = r["result"]["tools"].as_array().unwrap();
    let choose = tools.iter().find(|t| t["name"] == "file_picker_choose").expect("listed");
    assert_eq!(choose["inputSchema"]["required"], json!(["app", "picker_id"]));
    assert_eq!(choose["annotations"]["destructiveHint"], true);
    assert_eq!(choose["annotations"]["readOnlyHint"], false);
    let state = tools.iter().find(|t| t["name"] == "file_picker_state").expect("listed");
    assert_eq!(state["inputSchema"]["required"], json!(["app"]));
    assert_eq!(state["annotations"]["readOnlyHint"], true);
}

#[test]
fn no_panel_at_all_is_a_not_found_and_not_an_empty_list() {
    let (mut b, _) = rig(None, None);
    let (err, text) = call(&mut b, "file_picker_state", json!({"app": "Empty"}));
    assert!(err && text.starts_with("error: not_found:") && text.contains("no accessible native Open panel"), "{text}");
    let (err, text) = call(&mut b, "file_picker_state", json!({"app": "Chrome"}));
    assert!(!err && text.contains("picker_id=abc"), "{text}");
}

#[test]
fn choosing_a_file_with_no_upload_dirs_is_policy_blocked() {
    // the default: the platform allows no folder, so no file can be handed over, and the engine is never asked to choose
    let (mut b, seen) = rig(None, None);
    let (err, text) = call(&mut b, "file_picker_choose", json!({"app": "Chrome", "picker_id": "abc", "path": "/Users/me/cv.pdf"}));
    assert!(err && text.starts_with("error: policy_blocked:") && text.contains("--upload-dirs"), "{text}");
    assert!(seen.borrow().is_empty(), "nothing reached the platform: {:?}", seen.borrow());
    // naming no app is a bad call, not a guess at the last one
    let (err, text) = call(&mut b, "file_picker_state", json!({}));
    assert!(err && text.contains("invalid_input") && text.contains("app"), "{text}");
}

#[test]
fn compat_mode_hands_the_same_calls_to_these_tools() {
    // `--compat` (until it goes) names the app by memory and then runs the very same code: the same engine requests and refusals
    let seen = Rc::new(RefCell::new(vec![]));
    let mut b = deskhand_mcp::Compat::new(Local(Engine::new(Desk { seen: seen.clone(), fail: None, allowed: Some("/srv/up") }, Policy::deny(vec![]))));
    let (err, text) = call(&mut b, "file_picker_state", json!({"app": "Chrome", "window": 2}));
    assert!(!err && text.contains("picker_id=abc"), "{text}");
    let (err, text) = call(&mut b, "file_picker_choose", json!({"app": "Chrome", "picker_id": "abc", "path": "/srv/up/cv.pdf"}));
    assert!(!err && text.starts_with("picker_completed"), "{text}");
    let (err, text) = call(&mut b, "file_picker_choose", json!({"app": "Chrome", "picker_id": "abc", "path": "/etc/passwd"}));
    assert!(err && text.contains("policy_blocked"), "{text}");
    assert_eq!(seen.borrow()[0], Capability::FilePickerState { app: "Chrome".into(), window: Some(2) });
    assert_eq!(seen.borrow()[1], Capability::FilePickerChoose { app: "Chrome".into(), picker_id: "abc".into(), path: Some("/srv/up/cv.pdf".into()), timeout_ms: 5000 });
    assert_eq!(seen.borrow().len(), 2, "the refused file never reached the platform's panel");
}
