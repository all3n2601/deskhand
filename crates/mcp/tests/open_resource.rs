//! `open_resource`, native and under its old name: what reaches the engine, what the model is told about a refusal, and that nothing
//! about the engine's checks (the stop, the app policy, programs) is a thing the tool can talk its way around.
use deskhand_core::{Action, CapResult, Capability, Engine, ErrorCode, Node, Outcome, Platform, Policy};
use deskhand_mcp::{handle, Compat, Local};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

struct Desk { seen: Rc<RefCell<Vec<Capability>>>, opener: Option<&'static str>, fail: Option<ErrorCode> }
impl Platform for Desk {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { Ok(Node::new("", "AXApplication").with_title(app)) }
    fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { Err(ErrorCode::Unsupported) }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        self.seen.borrow_mut().push(req.clone());
        if let Some(c) = self.fail { return Err(c); }
        Ok(CapResult::Done { summary: "opened a mail link with the default app in the background".into(), verified: false })
    }
    fn default_opener(&self, _: &str) -> Option<String> { self.opener.map(String::from) }
}

fn rig(policy: Policy, opener: Option<&'static str>, fail: Option<ErrorCode>) -> (Local<Desk>, Rc<RefCell<Vec<Capability>>>) {
    let seen = Rc::new(RefCell::new(vec![]));
    (Local(Engine::new(Desk { seen: seen.clone(), opener, fail }, policy)), seen)
}
fn call(b: &mut impl deskhand_mcp::Backend, name: &str, args: Value) -> (bool, String) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["isError"].as_bool().unwrap_or(false), r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string())
}

#[test]
fn the_native_tool_hands_the_request_to_the_engine_and_says_what_was_done() {
    let (mut b, seen) = rig(Policy::deny(vec![]), Some("Mail"), None);
    let (err, text) = call(&mut b, "open_resource", json!({"resource": "mailto:a@b.test", "activate": true}));
    assert!(!err && text.contains("mail link"), "{text}");
    assert_eq!(seen.borrow()[0], Capability::OpenResource { resource: "mailto:a@b.test".into(), app: None, activate: true });
    let (err, text) = call(&mut b, "open_resource", json!({"resource": "https://a.test/", "app": "Safari"}));
    assert!(!err, "{text}");
    assert_eq!(seen.borrow()[1], Capability::OpenResource { resource: "https://a.test/".into(), app: Some("Safari".into()), activate: false });
}

#[test]
fn what_is_refused_never_reaches_the_system_and_the_model_is_told_what_to_do() {
    let (mut b, seen) = rig(Policy::allow_only(vec!["Safari".into()]), None, None);
    for (args, word) in [
        (json!({"resource": "javascript:alert(1)"}), "invalid_input"),
        (json!({"resource": "relative/path"}), "absolute"),
        (json!({"resource": "/no/such/file/at/all"}), "not_found"),
        (json!({"resource": "https://a.test/"}), "name the app"), // the policy lists apps and the default one cannot be named
        (json!({"resource": "https://a.test/", "app": "Mail"}), "policy_blocked"),
        (json!({}), "invalid_input"),
        (json!({"resource": 5}), "invalid_input"),
    ] {
        let (err, text) = call(&mut b, "open_resource", args.clone());
        assert!(err && text.contains(word), "{args}: {text}");
    }
    assert!(seen.borrow().is_empty(), "{:?}", seen.borrow());
}

#[test]
fn a_platform_that_cannot_open_things_says_so() {
    let (mut b, _) = rig(Policy::deny(vec![]), None, Some(ErrorCode::Unsupported));
    let (err, text) = call(&mut b, "open_resource", json!({"resource": "https://a.test/"}));
    assert!(err && text.contains("unsupported") && text.contains("macOS"), "{text}");
}

#[test]
fn the_old_name_takes_the_old_arguments() {
    let seen = Rc::new(RefCell::new(vec![]));
    let mut b = Compat::new(Local(Engine::new(Desk { seen: seen.clone(), opener: Some("Mail"), fail: None }, Policy::deny(vec![]))));
    let (err, text) = call(&mut b, "open_resource", json!({"resource": "mailto:a@b.test", "app": "Mail", "activate": false}));
    assert!(!err && text.contains("opened"), "{text}");
    assert_eq!(seen.borrow()[0], Capability::OpenResource { resource: "mailto:a@b.test".into(), app: Some("Mail".into()), activate: false });
    let (err, text) = call(&mut b, "open_resource", json!({}));
    assert!(err && text.contains("give a resource"), "{text}");
    let (err, text) = call(&mut b, "open_resource", json!({"resource": "ftp://a.test/"}));
    assert!(err && text.contains("invalid_input"), "{text}");
    // the name is not offered under the engine's own mode, and the old list has it
    let r: Value = serde_json::from_str(&handle(&mut b, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}).to_string()).unwrap()).unwrap();
    let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"open_resource"));
    let t = r["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "open_resource").unwrap();
    assert_eq!(t["inputSchema"]["required"], json!(["resource"]));
    assert!(t["description"].as_str().unwrap().len() > 60, "{t}");
}
