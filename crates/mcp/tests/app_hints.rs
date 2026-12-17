//! The app hint on a session's first `read_tree` of an app: where it shows, what it costs, what it never says.
use deskhand_core::{Action, Engine, ErrorCode, FakePlatform, Node, Outcome, Platform, Policy};
use deskhand_mcp::{handle, Backend, Local};
use serde_json::{json, Value};

fn tool<B: Backend>(b: &mut B, name: &str, args: Value) -> (String, bool) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["result"]["isError"].as_bool().unwrap())
}

fn textedit() -> Local<FakePlatform> {
    let mut p = FakePlatform::new("TextEdit");
    p.shipped_app_hints = true; // as the macOS backend says, where the table was measured
    Local(Engine::new(p, Policy::deny(vec![])))
}

#[test]
fn the_first_read_of_a_known_app_carries_one_short_hint_line_and_later_reads_do_not() {
    let mut b = textedit();
    let (first, e) = tool(&mut b, "read_tree", json!({"app": "TextEdit"}));
    assert!(!e, "{first}");
    let root = first.lines().nth(1).unwrap();
    assert!(root.starts_with("[] AXApplication") && root.contains(" -- hint: cmd shortcuts need it in front"), "{root}");
    let hint = root.split(" -- hint: ").nth(1).unwrap();
    assert!(hint.chars().count() <= 120, "{} chars: {hint}", hint.chars().count());
    let (second, _) = tool(&mut b, "read_tree", json!({"app": "TextEdit"}));
    assert!(!second.contains("hint:"), "{second}");
    assert_eq!(first.replace(&format!(" -- hint: {hint}"), ""), second, "the hint is the only difference, and it is on the root line");
    // what it cost, for the record (run with --nocapture)
    println!("hint added {} bytes to a read of {} bytes", first.len() - second.len(), first.len());
    assert!(first.len() - second.len() < 160);
}

#[test]
fn the_hint_survives_the_options_that_cut_a_read_down_and_an_unknown_app_gets_none() {
    for args in [json!({"app": "TextEdit", "max_depth": 0}), json!({"app": "TextEdit", "query": "zzz-no-match"}), json!({"app": "TextEdit", "include_bounds": true}), json!({"app": "TextEdit", "include_menus": true})] {
        let mut b = textedit();
        let (t, e) = tool(&mut b, "read_tree", args.clone());
        assert!(!e && t.contains("-- hint: "), "{args}: {t}");
    }
    let mut b = Local(Engine::new(FakePlatform::new("Finder"), Policy::deny(vec![])));
    let (t, _) = tool(&mut b, "read_tree", json!({"app": "Finder"}));
    assert!(!t.contains("hint"), "an app nothing is known about costs nothing: {t}");
}

#[test]
fn the_tool_list_does_not_grow_for_hints() {
    // the hint rides on the read, not on a new tool or a new argument: no tool says anything about it
    let list = serde_json::to_string(&textedit().tool_list()).unwrap();
    assert!(!list.contains("hint"), "{list}");
}

/// Types into the app while another is in front, and answers as scripted.
struct Notes { verified: bool }
impl Platform for Notes {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        let mut t = Node::new("", "AXApplication").with_title(app).with_children(vec![Node::new("", "AXTextArea").with_title("private title").with_value("private body")]);
        t.assign_ids();
        Ok(t)
    }
    fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { Ok(Outcome::new("typed", self.verified)) }
    fn frontmost(&self) -> Option<String> { Some("Terminal".into()) }
}

#[test]
fn a_backend_that_did_not_measure_the_table_shows_no_default_hints() {
    let mut b = Local(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])));
    let (t, e) = tool(&mut b, "read_tree", json!({"app": "TextEdit"}));
    assert!(!e && !t.contains("hint"), "{t}");
}

#[test]
fn what_happened_shows_up_on_the_next_session_first_read_without_any_of_the_text() {
    let mut b = Local(Engine::new(Notes { verified: true }, Policy::deny(vec![])));
    tool(&mut b, "type_text", json!({"app": "Notes", "text": "hunter2 and the rest of my private words"}));
    let (t, _) = tool(&mut b, "read_tree", json!({"app": "Notes"}));
    assert!(t.contains(" -- hint: background typing verified"), "{t}");
    let root = t.lines().nth(1).unwrap();
    assert!(!root.contains("hunter2") && !root.contains("private"), "{root}");
}
