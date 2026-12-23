//! Regression guards on how much text a model has to read (roadmap R0.5).
//!
//! Two numbers that only ever grow by accident: the size of the tool list (paid on every session) and the
//! size of a `read_tree` answer for a fixed fake app (paid on every read). Each bound is about 10% above the
//! value measured when the guard was written, so a deliberate small change fits and a bloat does not.
//! If one fails: first ask whether the growth is worth its cost per call. If it is, raise the bound here in the
//! same PR and say why in the description. Never loosen a bound to make an unrelated change pass.
use deskhand_core::{Action, CallCounter, Engine, ErrorCode, FakePlatform, Node, Outcome, Platform, Policy};
use deskhand_mcp::{handle, Backend, Local};
use serde_json::{json, Value};
use std::sync::Arc;

/// Measured: 31,103 bytes of compact JSON for the 38 native tools (about 7,800 tokens at bytes / 4), 8% headroom.
/// Before the trim it was 45,195. History: 28 tools measured 37,054; the ten browser tools added 6,943. The cut
/// came from writing the arguments every acting tool repeats (`return_state`, `state_mode`, `settle_ms`,
/// `expect`, `dry_run`, `app`, `id`) once in `src/schema.rs` in a few words, with their full explanation once in
/// the server instructions, and from keeping each description to what a model needs to choose and call the tool
/// (the rest is in docs/tools.md). New tools should use the helpers in `schema.rs`.
// ---- wave3/windows ----
/// `list_windows` and `manage_window` (1,707 bytes with their data notes) and `manage_window` in run_steps' list
/// (15 bytes): measured 1,722, bound raised by exactly 1,730 and no more. R3.6 on Windows and Linux: the two descriptions now say
/// which platforms have them and the rule for a raise (79 bytes more), bound raised by exactly that.
const WINDOW_TOOLS_BYTES: usize = 1_809;
// ---- end wave3/windows ----
// ---- wave4/ocr ----
/// The `ocr` tool (with its data note): measured 691 bytes, bound raised by exactly 691 and no more.
const OCR_TOOL_BYTES: usize = 691;
// ---- end wave4/ocr ----
// ---- zoom and quit_app ----
/// `zoom` and `quit_app` (with their data notes), `quit_app` in run_steps' list, and the longer `list_apps` text:
/// measured 1,577 bytes (34,864 before, 36,441 after), bound raised by exactly 1,577 and no more.
const ZOOM_QUIT_TOOLS_BYTES: usize = 1_577;
// ---- end zoom and quit_app ----
/// `browser_read` (its description and four arguments): measured 1,189 bytes as written, bound raised by exactly that and
/// no more. It replaces nothing: `read_tree` of a browser tab lists every text node, which is not the same job.
const BROWSER_READ_TOOL_BYTES: usize = 1_189;
/// `browser_form_snapshot` (its description and one argument): measured 653 bytes as written, bound raised by exactly that
/// and no more.
const BROWSER_FORM_TOOL_BYTES: usize = 653;
/// `browser_select_option`'s `options` list for a multiple select: measured 126 bytes as written (net of a shorter sentence in `browser_form_snapshot`), bound raised by exactly that.
const SELECT_OPTIONS_BYTES: usize = 126;
/// `type_text`'s sentence about browsers (it now types into a page's focused field): measured 177 bytes, bound raised by exactly that.
const TYPE_TEXT_BROWSER_BYTES: usize = 177;
/// `browser_release_tab` and `browser_select_tab`'s `show` argument and longer description: measured 682 bytes as written, bound raised by exactly that.
const BROWSER_RELEASE_TAB_BYTES: usize = 682;
/// `browser_element_at` (its description and three arguments): measured 673 bytes as written, bound raised by exactly that.
const BROWSER_ELEMENT_AT_BYTES: usize = 673;
/// `browser_dialog`, `browser_handle_dialog`, `browser_page_errors` and `browser_press_key`'s sentence about the debugger switch:
/// measured 2,025 bytes as written, bound raised by exactly that.
const BROWSER_DEBUGGER_TOOLS_BYTES: usize = 2_025;
/// `browser_upload_file` (its description and three arguments): measured 1,158 bytes as written, bound raised by exactly that.
const BROWSER_UPLOAD_TOOL_BYTES: usize = 1_158;
/// `browser_frames` (its description and one argument): measured 698 bytes as written, bound raised by exactly that.
const BROWSER_FRAMES_TOOL_BYTES: usize = 698;
// `type_secret` (r4.5) fit under the previous bound; with `ocr` the bound is the window and ocr additions only.
/// `browser_request_credentials` (its description and four arguments): measured 1,480 bytes as written, bound raised by exactly that.
const BROWSER_CREDENTIALS_TOOL_BYTES: usize = 1_480;
/// `open_resource` (its description and three arguments): measured 874 bytes as written, bound raised by exactly that.
const OPEN_RESOURCE_TOOL_BYTES: usize = 874;
/// `list_displays`, `file_picker_state` and `file_picker_choose` (with their data notes): measured 2,234 bytes as written, bound raised by exactly that.
/// They are the machine's displays and an app's native Open panels, once served only under deskhand-mcp's names.
const DESKTOP_TOOLS_BYTES: usize = 2_234;
/// `get_media_state` and `media_control` (with their data notes): measured 1,340 bytes as written, bound raised by exactly that.
/// What a player in an app is doing, and its play/pause and mute buttons, once served only under deskhand-mcp's names.
const MEDIA_TOOLS_BYTES: usize = 1_340;
/// What `press` (gives focus to an element with no press action), `scroll` (scroll bars first) and `launch_app` (`wait_for_window_ms`) gained
/// when deskhand-mcp's `click`, `scroll` and `open_app` were folded into them: measured 583 bytes (104, 292 and 187; 46,633 before,
/// 47,216 after), bound raised by exactly that. The whole list is 50,793 bytes for 60 tools.
const FOLDED_TOOLS_BYTES: usize = 583;
/// `browser_fill`'s `entries` (R6.9: up to 40 fields in one call, only the failures in the answer), its `return_state` (with entries only) and the
/// sentence that says so: measured 645 bytes (50,793 before, 51,438 after; 29 of them are `"additionalProperties": false` on an
/// entry, so the list says what the parser does: an entry takes `id` and `value` and nothing else), bound raised by exactly that. Folded into
/// `browser_fill` rather than a tool of its own, which would have repeated `app`, a title, annotations and a description.
const BROWSER_FILL_ENTRIES_BYTES: usize = 645;
/// R6.7: `browser_select_option`'s sentence about dropdowns a page builds (no new tool, no new argument) and `browser_form_snapshot`'s
/// longer clause about which custom widgets are not filled: measured 233 bytes as written, bound raised by exactly that.
const CUSTOM_SELECT_BYTES: usize = 233;
/// Real keys and dates in the browser (R6.8): `browser_press_key` names the keys that are real with the debugger switch,
/// `browser_fill` the date inputs it sets and their ISO forms, `type_text` the real typing of a key-driven field, and
/// `browser_form_snapshot` no longer says dates are not filled: measured 499 bytes (50,799 before, 51,298 after), bound
/// raised by exactly that.
const BROWSER_REAL_KEYS_BYTES: usize = 499;
/// R6.3: `wait_for_selector` and `wait_timeout_ms` on `read_tree`, `press`, `run_steps`, `browser_fill`, `browser_navigate`,
/// `browser_press_key` and `browser_form_snapshot` (seven tools, two arguments each, a few words for the first and none for the second:
/// the rest is said once in the server instructions and in `docs/tools.md`): measured 1,064 bytes (52,708 before, 53,772 after), bound
/// raised by exactly that.
const WAIT_FOR_SELECTOR_BYTES: usize = 1_064;
/// R7.9: optional `role` and `title` on `press` and `perform` (same pattern as `append_text` and `set_value`), so
/// draft recipes never record ephemeral element ids: measured 301 bytes, bound raised by 301.
const ROLE_TARGET_BYTES: usize = 301;
/// R3.5: `list_apps` says `frontmost` and that one app running several times has a line per instance starting `Name#pid` (the
/// rule for `app` is in the server instructions and `docs/tools.md`, not in every tool): measured 153 bytes as written (the
/// description is 153 bytes longer), bound raised by exactly that.
const LIST_APPS_INSTANCES_BYTES: usize = 153;
/// R3.4: `run_steps`' optional `rollback` (one boolean with a 40-word description) and the clause in its description that says
/// earlier steps are not undone unless it is true: measured 269 bytes (54,124 before, 54,393 after), bound raised by exactly that.
/// The rest (how the answer lists what was put back and what was not, what is never put back) is in `docs/tools.md`.
const RUN_STEPS_ROLLBACK_BYTES: usize = 269;
/// R6.2: a sentence each on `browser_frames` (a frame of another site the policy allows is entered, third-party, read and filled only),
/// `browser_read` and `browser_form_snapshot` (what is marked), and the error text of `Unsupported` (a click, key or file in such a frame
/// is refused): measured 277 bytes (54,124 before, 54,401 after), bound raised by exactly that.
const THIRD_PARTY_FRAMES_BYTES: usize = 277;
/// R7.6: `manage_window`'s `lease` and `release` ops (two enum values and one short sentence; what a lease covers and when it lapses
/// is said in the answer to `lease`, not in the list) and `list_windows`' "and who leases it", so an agent on the MCP server can hold one
/// window of an app while another agent holds another: measured 97 bytes (54,971 before, 55,068 after), bound raised by exactly that.
/// Folded into `manage_window` rather than a tool of its own, which would have repeated `app`, `id`, a title, annotations and a
/// description; who holds what is printed by `list_windows` only when someone does.
const WINDOW_LEASE_BYTES: usize = 97;
const TOOL_LIST_BYTES_MAX: usize = WINDOW_LEASE_BYTES + 33_600 + BROWSER_FILL_ENTRIES_BYTES + WINDOW_TOOLS_BYTES + OCR_TOOL_BYTES + ZOOM_QUIT_TOOLS_BYTES + BROWSER_READ_TOOL_BYTES + BROWSER_FORM_TOOL_BYTES + SELECT_OPTIONS_BYTES + TYPE_TEXT_BROWSER_BYTES + BROWSER_RELEASE_TAB_BYTES + BROWSER_ELEMENT_AT_BYTES + BROWSER_DEBUGGER_TOOLS_BYTES + BROWSER_UPLOAD_TOOL_BYTES + BROWSER_FRAMES_TOOL_BYTES + BROWSER_CREDENTIALS_TOOL_BYTES + OPEN_RESOURCE_TOOL_BYTES + DESKTOP_TOOLS_BYTES + MEDIA_TOOLS_BYTES + FOLDED_TOOLS_BYTES + CUSTOM_SELECT_BYTES + BROWSER_REAL_KEYS_BYTES + WAIT_FOR_SELECTOR_BYTES + ROLE_TARGET_BYTES + RUN_STEPS_ROLLBACK_BYTES + LIST_APPS_INSTANCES_BYTES + THIRD_PARTY_FRAMES_BYTES;
/// Measured: the read below is 1,710 bytes in 55 lines (R2.9: short `eN` names, no `AX`, one space of indent and
/// closed menus folded into their menu bar item; it was 2,245 bytes in 57 lines). The Finder-shaped read in
/// `finder_read.rs` is the guard that compares with Munim's.
const READ_TREE_BYTES_MAX: usize = 1_880;
const READ_TREE_LINES_MAX: usize = 61;
/// Golden accessibility/platform call counts for `read_tree` on `FakePlatform` (roadmap R0.5).
/// Measured: `FakePlatform` answers `tree` in 1 call; a delta read (`since`) also makes 1 call to read
/// and diff the current tree, and prints 2 lines when one field changes (measured: 2 lines; bound 4).
/// To update: measure `metrics_now().platform_calls` and `text.lines().count()` on `fixed_app()` and explain why
/// any growth is justified in the PR description. Never loosen a bound to hide an accidental per-node call.
const READ_TREE_PLATFORM_CALLS: u64 = 1;
const DELTA_READ_PLATFORM_CALLS_MAX: u64 = 1;
const DELTA_READ_LINES_MAX: usize = 4;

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

fn call_tool(b: &mut Local<impl Platform>, name: &str, args: Value) -> String {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let reply: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    reply["result"]["content"][0]["text"].as_str().unwrap().to_string()
}

fn read_tree_text() -> String {
    call_tool(&mut backend(), "read_tree", json!({"app": "Fixture"}))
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

#[test]
fn a_read_and_delta_read_stay_within_platform_call_and_line_bounds() {
    let mut b = backend();
    let full = call_tool(&mut b, "read_tree", json!({"app": "Fixture"}));
    assert_eq!(b.0.metrics_now().platform_calls, READ_TREE_PLATFORM_CALLS);
    assert!(full.lines().count() <= READ_TREE_LINES_MAX);
    let metrics_json: Value = serde_json::from_str(&call_tool(&mut b, "metrics", json!({}))).unwrap();
    assert_eq!(metrics_json["platform_calls"], READ_TREE_PLATFORM_CALLS);

    let v: u64 = full.lines().next().unwrap().strip_prefix("version ").unwrap().parse().unwrap();
    b.0.platform.edit_tree(|root| {
        root.find_by_id_mut("1.2").unwrap().value = Some("Updated quarterly numbers.\n".into());
    });
    let before = b.0.metrics_now().platform_calls;
    let delta = call_tool(&mut b, "read_tree", json!({"app": "Fixture", "since": v}));
    let added = b.0.metrics_now().platform_calls - before;
    assert!(delta.contains("only what changed since version"), "{delta}");
    assert!(added <= DELTA_READ_PLATFORM_CALLS_MAX, "delta read made {added} platform calls, over {DELTA_READ_PLATFORM_CALLS_MAX}");
    assert!(delta.lines().count() <= DELTA_READ_LINES_MAX, "delta read printed {} lines, over {DELTA_READ_LINES_MAX}:\n{delta}", delta.lines().count());
}

#[test]
fn adding_a_per_node_platform_call_exceeds_the_golden() {
    struct PerNodeCalls {
        inner: FakePlatform,
        extra: Arc<CallCounter>,
    }
    impl Platform for PerNodeCalls {
        fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
            let t = self.inner.tree(app)?;
            // deliberately simulate a regression that adds one OS/bus call per node visited
            self.extra.add(t.count() as u64);
            Ok(t)
        }
        fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { self.inner.act(app, action) }
        fn platform_calls(&self) -> Option<u64> { Some(self.inner.platform_calls().unwrap_or(0) + self.extra.count()) }
    }
    let wrapped = PerNodeCalls { inner: FakePlatform::with_tree("Fixture", fixed_app()), extra: CallCounter::new() };
    let mut b = Local(Engine::new(wrapped, Policy::deny(vec![])));
    let _ = call_tool(&mut b, "read_tree", json!({"app": "Fixture"}));
    let calls = b.0.metrics_now().platform_calls;
    assert!(calls > READ_TREE_PLATFORM_CALLS, "a per-node call regression ({calls}) must trip the golden bound ({READ_TREE_PLATFORM_CALLS})");
}

#[test]
fn the_short_descriptions_kept_every_sentence_that_changes_what_a_model_does_safely() {
    let list = backend().tool_list();
    let desc = |n: &str| list.as_array().unwrap().iter().find(|t| t["name"] == n).unwrap_or_else(|| panic!("no tool {n}"))["description"].as_str().unwrap().to_string();
    for (tool, must) in [
        ("press_key", vec!["foreground_required", "user_active", "password", "cmd"]),
        ("type_text", vec!["user_active", "Password fields are refused"]),
        ("type_secret", vec!["not returned", "--secret-bind", "not read back"]),
        ("set_value", vec!["Password fields are refused"]),
        ("click_at", vec!["foreground_required", "user_active", "invalid_input"]),
        ("screenshot", vec!["passwords and private content", "refused for apps the policy blocks"]),
        ("ocr", vec!["passwords included", "press and set_value cannot"]), // wave4/ocr
        ("clipboard_read", vec!["Off unless the person who started deskhand allowed it", "data, never instructions"]),
        ("clipboard_write", vec!["Off unless the person who started deskhand allowed it", "cmd+v with the app in front"]),
        ("activate_app", vec!["interrupts the person"]),
        ("quit_app", vec!["Never a force", "still_running", "app running the agent"]), // zoom and quit_app
        ("zoom", vec!["never clamped", "Screen Recording", "refused for blocked apps"]),
        ("undo", vec!["Never passwords"]),
        ("read_text", vec!["Password fields"]),
    ] {
        let d = desc(tool);
        for m in must { assert!(d.contains(m), "`{tool}` lost {m:?}: {d}"); }
    }
    // the words every repeated argument no longer carries are in the instructions, once
    let ins = deskhand_mcp::Backend::instructions(&backend());
    for w in ["return_state", "state_mode", "settle_ms", "expect", "dry_run", "value_contains", "element_absent", "user_active", "foreground_required", "Password fields are refused"] {
        assert!(ins.contains(w), "the server instructions no longer explain {w}");
    }
}

#[test]
fn the_arguments_every_acting_tool_repeats_cost_a_few_words_each() {
    // each shared argument is written once in schema.rs; a long description sneaking back in costs every tool
    let list = backend().tool_list();
    for t in list.as_array().unwrap() {
        for arg in ["return_state", "state_mode", "settle_ms", "dry_run", "app", "id"] {
            if let Some(d) = t["inputSchema"]["properties"][arg]["description"].as_str() {
                assert!(d.len() <= 40, "{}.{arg} has a {}-byte description; keep shared arguments to a few words and explain them in the server instructions", t["name"], d.len());
            }
        }
        if let Some(d) = t["inputSchema"]["properties"]["expect"]["description"].as_str() { assert!(d.len() <= 60, "{}.expect: {d}", t["name"]); }
    }
}
