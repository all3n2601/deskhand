//! `list_displays`: it reaches the engine as a read of the machine (no app), whatever the app policy, and each way the
//! platform can fail is said in its own words.
use deskhand_core::{Action, CapResult, Capability, Engine, ErrorCode, Node, Outcome, Platform, Policy};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

struct Desk { seen: Rc<RefCell<Vec<Capability>>>, fail: Option<ErrorCode> }
impl Platform for Desk {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { Ok(Node::new("", "AXApplication").with_title(app)) }
    fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { Err(ErrorCode::Unsupported) }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        self.seen.borrow_mut().push(req.clone());
        if let Some(c) = self.fail { return Err(c); }
        Ok(CapResult::Text { text: "1 display:\n[0] 1512x982  at (0, 0)  MAIN".into() })
    }
}

fn rig(fail: Option<ErrorCode>, policy: Policy) -> (Local<Desk>, Rc<RefCell<Vec<Capability>>>) {
    let seen = Rc::new(RefCell::new(vec![]));
    (Local(Engine::new(Desk { seen: seen.clone(), fail }, policy)), seen)
}
fn call(b: &mut impl deskhand_mcp::Backend, name: &str, args: Value) -> (bool, String) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["isError"].as_bool().unwrap_or(false), r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string())
}

#[test]
fn the_list_goes_through_as_a_read_of_the_machine_and_no_app_policy_is_asked() {
    // a policy that allows no app at all still lets the screens be listed: no app's content is in the answer
    let (mut b, seen) = rig(None, Policy::allow_only(vec!["Nothing".into()]));
    let (err, text) = call(&mut b, "list_displays", json!({}));
    assert!(!err && text.contains("[0] 1512x982") && text.contains("MAIN"), "{text}");
    assert_eq!(seen.borrow().as_slice(), [Capability::ListDisplays]);
}

#[test]
fn each_way_the_platform_can_fail_is_said_plainly() {
    for (code, word) in [(ErrorCode::Unsupported, "macOS"), (ErrorCode::Unavailable, "did not list")] {
        let (mut b, _) = rig(Some(code), Policy::deny(vec![]));
        let (err, text) = call(&mut b, "list_displays", json!({}));
        assert!(err && text.contains(word), "{code:?}: {text}");
    }
}

#[test]
fn it_is_listed_read_only_with_this_schema() {
    let (mut b, _) = rig(None, Policy::deny(vec![]));
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    let r: Value = serde_json::from_str(&handle(&mut b, &req.to_string()).unwrap()).unwrap();
    let t = r["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "list_displays").expect("listed");
    assert_eq!(t["inputSchema"]["properties"], json!({}));
    assert_eq!(t["annotations"]["readOnlyHint"], true);
    assert_eq!(t["annotations"]["openWorldHint"], false);
    assert!(t["description"].as_str().unwrap().contains("screenshot"), "it says a screenshot is of one app's window, not a display");
}
