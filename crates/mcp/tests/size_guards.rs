//! Regression guards on how much text a model has to read (roadmap R0.5).
//!
//! Two numbers that only ever grow by accident: the size of the tool list (paid on every session) and the
//! size of a `read_tree` answer for a fixed fake app (paid on every read). Each bound is about 10% above the
//! value measured when the guard was written, so a deliberate small change fits and a bloat does not.
//! If one fails: first ask whether the growth is worth its cost per call. If it is, raise the bound here in the
//! same PR and say why in the description. Never loosen a bound to make an unrelated change pass.
use deskhand_core::{Engine, FakePlatform, Node, Policy};
use deskhand_mcp::{handle, Backend, Local};
use serde_json::{json, Value};

/// Measured across 28 tools (with menus, undo, dry_run and pointer tools): 37,054 bytes (~10% headroom).
/// wave2/browser adds 10 browser tools (tabs, navigation, fill, select, hover, keys, a picture): +6,943 bytes
/// (measured 43,997), so the bound is raised by 7,100. Each of the ten says what it cannot do, which is the
/// point of them; the descriptions are kept under 700 bytes each by a test in tests/browser_tools.rs.
// ---- wave3/windows ----
/// `list_windows` and `manage_window` (1,707 bytes with their data notes) and `manage_window` in run_steps' list
/// (15 bytes): measured 1,722, bound raised by exactly 1,730 and no more.
const WINDOW_TOOLS_BYTES: usize = 1_730;
// ---- end wave3/windows ----
const TOOL_LIST_BYTES_MAX: usize = 40_800 + 7_100 + WINDOW_TOOLS_BYTES;
/// Measured when written: the read below is 2,245 bytes in 57 lines.
const READ_TREE_BYTES_MAX: usize = 2_470;
const READ_TREE_LINES_MAX: usize = 63;

fn fixed_app() -> Node {
    let menu = |i: usize, name: &str| {
        Node::new(format!("0.{i}"), "AXMenuBarItem").with_title(name).with_children(vec![
            Node::new(format!("0.{i}.0"), "AXMenu").with_children(
                (0..5).map(|j| Node::new(format!("0.{i}.0.{j}"), "AXMenuItem").with_title(format!("{name} item {j}"))).collect()),
        ])
    };
    let toolbar = Node::new("1.0", "AXToolbar").with_children(
        (0..8).map(|j| Node::new(format!("1.0.{j}"), "AXButton").with_title(format!("Tool {j}"))).collect());
    let rows = Node::new("1.1", "AXTable").with_children((0..40).map(|j| {
        Node::new(format!("1.1.{j}"), "AXRow").with_children(vec![
            Node::new(format!("1.1.{j}.0"), "AXStaticText").with_value(format!("File {j}.txt")),
            Node::new(format!("1.1.{j}.1"), "AXStaticText").with_value(format!("{} KB", 10 + j)),
        ])
    }).collect());
    let editor = Node::new("1.2", "AXTextArea").with_value("Dear team,\n\nThe quarterly numbers are in.\n");
    Node::new("", "AXApplication").with_title("Fixture").with_children(vec![
        Node::new("0", "AXMenuBar").with_children(vec![menu(0, "File"), menu(1, "Edit"), menu(2, "View")]),
        Node::new("1", "AXWindow").with_title("Documents").with_children(vec![toolbar, rows, editor]),
    ])
}

fn backend() -> Local<FakePlatform> {
    Local(Engine::new(FakePlatform::with_tree("Fixture", fixed_app()), Policy::deny(vec![])))
}

fn read_tree_text() -> String {
    let mut b = backend();
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "read_tree", "arguments": {"app": "Fixture"}}});
    let reply: Value = serde_json::from_str(&handle(&mut b, &req.to_string()).expect("a reply")).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    reply["result"]["content"][0]["text"].as_str().unwrap().to_string()
}

#[test]
fn the_tool_list_stays_under_its_size_bound() {
    let list = backend().tool_list();
    let bytes = serde_json::to_string(&list).unwrap().len();
    assert!(bytes <= TOOL_LIST_BYTES_MAX, "the tool list is {bytes} bytes, over the bound of {TOOL_LIST_BYTES_MAX}: every session pays for this. See the note at the top of this file.");
}

#[test]
fn a_read_of_the_fixed_tree_stays_under_its_size_bound() {
    let text = read_tree_text();
    let (bytes, lines) = (text.len(), text.lines().count());
    assert!(bytes <= READ_TREE_BYTES_MAX, "read_tree printed {bytes} bytes for the fixed tree, over the bound of {READ_TREE_BYTES_MAX}. See the note at the top of this file.");
    assert!(lines <= READ_TREE_LINES_MAX, "read_tree printed {lines} lines for the fixed tree, over the bound of {READ_TREE_LINES_MAX}.");
}

#[test]
fn the_guard_reads_something_real() {
    // a bound is only worth anything if the thing measured is not empty (e.g. an error message)
    let text = read_tree_text();
    assert!(text.contains("File 0.txt") && text.contains("Documents"), "{text}");
    assert!(text.lines().count() > 20, "{text}");
}
