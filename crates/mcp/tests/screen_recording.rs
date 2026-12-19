//! A refused picture says so in the right words: the picture tools need Screen Recording, and sending the person to
//! Accessibility would be the wrong pane.
use deskhand_core::{Action, CapResult, Capability, Engine, ErrorCode, Node, Outcome, Platform, Policy};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};

/// An app the engine can read and act on, whose pictures the OS refuses.
struct NoPictures;

impl Platform for NoPictures {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        Ok(Node::new("", "AXApplication").with_title(app).with_children(vec![Node::new("0", "AXWindow").with_title("w")]))
    }
    fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { Err(ErrorCode::Unsupported) }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        match req {
            Capability::Screenshot { .. } | Capability::Zoom { .. } | Capability::Ocr { .. } => Err(ErrorCode::PermissionDenied),
            _ => Err(ErrorCode::Unsupported),
        }
    }
}

fn call(name: &str, args: Value) -> (String, bool) {
    let mut b = Local(Engine::new(NoPictures, Policy::deny(vec![])));
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(&mut b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["result"]["isError"].as_bool().unwrap())
}

#[test]
fn a_refused_screenshot_or_zoom_names_screen_recording_not_accessibility() {
    for (tool, args) in [("screenshot", json!({"app": "Notes"})), ("zoom", json!({"app": "Notes", "x": 0, "y": 0, "w": 50, "h": 50}))] {
        let (text, is_error) = call(tool, args);
        assert!(is_error, "{tool}: {text}");
        assert!(text.contains("permission_denied") && text.contains("Screen Recording"), "{tool}: {text}");
        assert!(text.contains("Privacy & Security > Screen Recording") && text.contains("doctor --fix"), "{tool}: {text}");
        assert!(text.contains("Accessibility is not the problem"), "{tool}: {text}");
        assert!(!text.contains("has not granted Accessibility"), "{tool}: {text}");
    }
}
