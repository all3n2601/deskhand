//! Table-driven MCP tests for R4.9 suspicious-result diagnostics (`note` and `unavailable_detail`).
use deskhand_core::{empty_tree_note, EmptyTreeCause, Engine, FakePlatform, Node, Policy, DIALOG_SCOPED_NOTE, VISIBLE_ROWS_NOTE};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};

fn call(b: &mut Local<FakePlatform>, name: &str, args: Value) -> (String, bool) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (
        r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(),
        r["result"]["isError"].as_bool().unwrap(),
    )
}

#[test]
fn mcp_read_tree_attaches_exact_notes_for_all_suspicious_causes() {
    let empty = || Node::new("", "AXApplication").with_title("App");
    let cases = [
        (EmptyTreeCause::MissingAccessibility, empty_tree_note(EmptyTreeCause::MissingAccessibility)),
        (EmptyTreeCause::ElectronOptIn, empty_tree_note(EmptyTreeCause::ElectronOptIn)),
        (EmptyTreeCause::OtherAccountOrIntegrity, empty_tree_note(EmptyTreeCause::OtherAccountOrIntegrity)),
        (EmptyTreeCause::WindowMinimized, empty_tree_note(EmptyTreeCause::WindowMinimized)),
    ];
    for (cause, want) in cases {
        let p = FakePlatform::with_tree("App", empty()).with_empty_tree_cause(cause);
        let mut b = Local(Engine::new(p, Policy::deny(vec![])));
        let (text, err) = call(&mut b, "read_tree", json!({"app": "App"}));
        assert!(!err, "{cause:?}: {text}");
        let root = text.lines().nth(1).unwrap();
        assert!(root.contains(&format!(" -- {want}")), "{cause:?}: {root}");
        let (second, err) = call(&mut b, "read_tree", json!({"app": "App"}));
        assert!(!err, "{cause:?}: {second}");
        let root2 = second.lines().nth(1).unwrap();
        assert!(root2.ends_with(&format!(" -- {want}")), "{cause:?}: {root2}");
    }
}

#[test]
fn mcp_unavailable_calls_include_platform_unavailable_detail() {
    let detail = "extension stopped answering; try again shortly or run deskhand doctor.";
    let p = FakePlatform::new("App").with_unavailable(detail);
    let mut b = Local(Engine::new(p, Policy::deny(vec![])));

    for (tool, args) in [
        ("read_tree", json!({"app": "App"})),
        ("press", json!({"app": "App", "id": "0.0"})),
        ("list_apps", json!({})),
    ] {
        let (text, err) = call(&mut b, tool, args);
        assert!(err, "{tool}: {text}");
        assert!(text.contains("error: unavailable:") && text.contains(detail), "{tool}: {text}");
    }
}

#[test]
fn mcp_visible_rows_and_dialog_scoping_say_what_happened_and_how_to_see_the_rest() {
    // Visible rows
    let mut table_tree = Node::new("", "AXApplication").with_title("App").with_children(vec![
        Node::new("0", "AXWindow").with_title("Files").with_children(vec![
            Node::new("0.0", "AXTable").with_children(
                (0..25)
                    .map(|i| Node::new("", "AXRow").with_children(vec![Node::new("", "AXStaticText").with_value(format!("Item {i}"))]))
                    .collect(),
            ),
        ]),
    ]);
    table_tree.assign_ids();
    let p = FakePlatform::with_tree("App", table_tree).with_visible_rows_limit(4);
    let mut b = Local(Engine::new(p, Policy::deny(vec![])));
    let (compact, err) = call(&mut b, "read_tree", json!({"app": "App"}));
    assert!(!err && compact.contains(&format!("(+21 hidden) -- {VISIBLE_ROWS_NOTE}")), "{compact}");
    let (full, err) = call(&mut b, "read_tree", json!({"app": "App", "include_menus": true}));
    assert!(!err && full.contains("Item 24") && !full.contains(VISIBLE_ROWS_NOTE), "{full}");

    // Dialog scoping
    let mut dlg_tree = Node::new("", "AXApplication").with_title("App").with_children(vec![
        Node::new("0", "AXWindow").with_title("Doc").with_children(vec![
            Node::new("0.0", "AXButton").with_title("Background"),
            Node::new("0.1", "AXSheet").with_title("Save").with_children(vec![Node::new("0.1.0", "AXButton").with_title("OK")]),
        ]),
    ]);
    dlg_tree.assign_ids();
    let mut b = Local(Engine::new(FakePlatform::with_tree("App", dlg_tree), Policy::deny(vec![])));
    let (scoped, err) = call(&mut b, "read_tree", json!({"app": "App"}));
    assert!(!err && scoped.contains(&format!(" -- {DIALOG_SCOPED_NOTE}")) && !scoped.contains("Background"), "{scoped}");
    let (full, err) = call(&mut b, "read_tree", json!({"app": "App", "include_menus": true}));
    assert!(!err && full.contains("Background") && !full.contains(DIALOG_SCOPED_NOTE), "{full}");
}

#[test]
fn mcp_normal_healthy_read_adds_no_note() {
    let mut b = Local(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])));
    let (text, err) = call(&mut b, "read_tree", json!({"app": "TextEdit"}));
    assert!(!err, "{text}");
    assert!(!text.contains(" -- "), "healthy read must add no note: {text}");
}
