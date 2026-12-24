//! `docs/tools.md` is generated from the real tool list, never written by hand.
//!
//! The page is rendered from what `tools/list` returns (the same list a model reads), and this test fails
//! when the committed file is stale. Regenerate it on purpose with
//! `UPDATE_SNAPSHOTS=1 cargo test -p deskhand-mcp --test tool_docs` and commit the diff.
//! Run it again after merging a change that adds or edits a tool.
use deskhand_core::{Engine, FakePlatform, Policy};
use deskhand_mcp::{Backend, Local};
use serde_json::Value;
use std::path::PathBuf;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..") }

fn local() -> Local<FakePlatform> { Local(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]))) }

/// A table cell: one line, no raw pipes.
fn cell(s: &str) -> String {
    s.replace('\r', "").replace('\n', " ").replace('|', "\\|")
}

fn num(v: &Value) -> String {
    v.as_i64().map(|n| n.to_string()).or_else(|| v.as_f64().map(|n| n.to_string())).unwrap_or_default()
}

/// `string`, `integer (min 1, max 100)`, `array of string (1 to 20 items)`.
fn type_text(p: &Value) -> String {
    let base = match p["type"].as_str() {
        Some("array") => format!("array of {}", p["items"]["type"].as_str().unwrap_or("any")),
        Some(t) => t.to_string(),
        // a union, such as browser_fill's `value`: `string, boolean or array of string`
        None => match p["type"].as_array() {
            Some(ts) => {
                let ts: Vec<String> = ts.iter().filter_map(Value::as_str).map(|t| if t == "array" { format!("array of {}", p["items"]["type"].as_str().unwrap_or("any")) } else { t.to_string() }).collect();
                match ts.split_last() { Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")), _ => ts.join("") }
            }
            None => "any".to_string(),
        },
    };
    let mut limits: Vec<String> = vec![];
    if !p["minimum"].is_null() { limits.push(format!("min {}", num(&p["minimum"]))); }
    if !p["maximum"].is_null() { limits.push(format!("max {}", num(&p["maximum"]))); }
    match (p["minItems"].as_u64(), p["maxItems"].as_u64()) {
        (Some(a), Some(b)) => limits.push(format!("{a} to {b} items")),
        (Some(a), None) => limits.push(format!("at least {a} items")),
        (None, Some(b)) => limits.push(format!("at most {b} items")),
        _ => {}
    }
    if limits.is_empty() { base } else { format!("{base} ({})", limits.join(", ")) }
}

fn enum_text(p: &Value) -> String {
    let e = if p["enum"].is_array() { &p["enum"] } else { &p["items"]["enum"] };
    e.as_array().map(|a| a.iter().filter_map(Value::as_str).map(|s| format!("`{s}`")).collect::<Vec<_>>().join(", ")).unwrap_or_default()
}

/// The annotations in words a person can read; the hints are about what a client may assume.
fn annotation_words(a: &Value) -> Vec<String> {
    let mut out = vec![];
    let read_only = a["readOnlyHint"].as_bool();
    match read_only {
        Some(true) => out.push("Read-only: it does not change anything.".to_string()),
        Some(false) => out.push("Changes things: it acts on the app, the clipboard or the desktop.".to_string()),
        None => out.push("Does not say whether it changes anything (clients should assume it does).".to_string()),
    }
    if read_only != Some(true) {
        match a["destructiveHint"].as_bool() {
            Some(true) => out.push("May destroy or overwrite what is there (a client may ask for confirmation).".to_string()),
            Some(false) => out.push("Additive: it adds to what is there and does not destroy it.".to_string()),
            None => out.push("Does not say whether it is destructive (clients assume it is).".to_string()),
        }
    }
    match a["idempotentHint"].as_bool() {
        Some(true) => out.push("Idempotent: repeating the same call has no further effect.".to_string()),
        Some(false) => out.push("Not idempotent: repeating the call repeats its effect.".to_string()),
        None if read_only != Some(true) => out.push("Not idempotent: repeating the call repeats its effect (the MCP default when a tool does not say).".to_string()),
        None => {}
    }
    match a["openWorldHint"].as_bool() {
        Some(false) => out.push("Closed world: it only deals with this computer, not the internet.".to_string()),
        Some(true) => out.push("Open world: it may reach outside this computer.".to_string()),
        None => {}
    }
    out
}

fn arguments(schema: &Value, out: &mut String) {
    let props = match schema["properties"].as_object() { Some(p) if !p.is_empty() => p, _ => {
        out.push_str("No arguments.\n\n");
        return;
    } };
    let required: Vec<&str> = schema["required"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    // required arguments first, then the rest; each group in the list's own (alphabetical) order
    let mut names: Vec<&String> = props.keys().collect();
    names.sort_by_key(|n| !required.contains(&n.as_str()));
    out.push_str("| Argument | Type | Required | Description | Allowed values |\n| --- | --- | --- | --- | --- |\n");
    for n in &names {
        let p = &props[n.as_str()];
        out.push_str(&format!("| `{n}` | {} | {} | {} | {} |\n",
            cell(&type_text(p)), if required.contains(&n.as_str()) { "yes" } else { "no" },
            cell(p["description"].as_str().unwrap_or("")), cell(&enum_text(p))));
    }
    out.push('\n');
    // arrays of objects (run_steps) say what each element looks like
    for n in &names {
        let item = &props[n.as_str()]["items"];
        if let Some(ip) = item["properties"].as_object() {
            let parts: Vec<String> = ip.iter().map(|(k, v)| {
                let req = item["required"].as_array().is_some_and(|r| r.iter().any(|x| x == k.as_str()));
                let e = enum_text(v);
                format!("`{k}` ({}{}{})", type_text(v), if req { ", required" } else { "" }, if e.is_empty() { String::new() } else { format!(", one of {e}") })
            }).collect();
            let extra = match item["additionalProperties"].as_bool() {
                Some(true) => "; other keys are that tool's own arguments",
                Some(false) => " and no other key",
                None => "",
            };
            out.push_str(&format!("Each element of `{n}` is an object with {}{extra}.\n\n", parts.join(", ")));
        }
    }
}

/// What the tool list leaves out to stay small (every session pays for it in tokens): the full meaning of the
/// arguments many tools share and a few facts that do not change how a tool is chosen or called. The same
/// explanation of the shared arguments is in the server instructions (`protocol.rs`), sent once per session.
const SHARED: &str = "## Arguments many tools share\n\n\
The tool list gives these a few words each; this is the whole rule. The server also sends the short form once per session in its instructions.\n\n\
| Argument | Meaning |\n| --- | --- |\n\
| `app` | The exact app name from `list_apps` (`launch_app` reports the exact name of what it started). A browser tool takes the browser's name. When an app runs more than once, `list_apps` gives each instance as `Name#pid` (the pid is in its line): pass that to reach one. The bare name is then refused as `not_found` with `ambiguous_app` and the pids, and nothing is done. The pid is only a selector: it must be a process of an app with that name, and the policy judges the app's name, so a rule for `Name` covers every instance (a rule for `Name#pid` covers that one process). |\n\
| `id` | An element name from `read_tree`, `find` or a returned state: `e12`. A position (`0.2.1`) works too. Both stand for a position in a read, not for the element: after rows are added or removed the same name can point at a different element (self-healing re-finds or refuses as usual), so read again when the UI changes. |\n\
| `return_state` | After acting, wait for the app to settle, then append a fresh read of the app (menus closed), so one call both acts and shows the result. |\n\
| `state_mode` | With `return_state`: `full` (default) is the whole read; `delta` is only what changed since your last read of this app in this session (a `read_tree` or an earlier delta), led by its `version N`, or the whole read when there is nothing to compare with or the change is bigger than the whole tree. |\n\
| `settle_ms` | With `return_state` or `expect`: milliseconds of quiet to wait for first (default 250, 0 = none, at most 3 s in all). |\n\
| `expect` | A check made once the app settles; if it is not met the call fails (a `run_steps` batch stops) and says what was found. `value_contains` is `{text}` plus `id` or `role`/`title` (default: the element acted on). `element_exists` and `element_absent` are `{role, title, text}`; `element_absent` looks everywhere, menus included. |\n\
| `dry_run` | Plan only: say what would happen and change nothing. A dry run waits for nothing and checks nothing, so `return_state`, `state_mode`, `expect` and `settle_ms` are not applied. |\n\n\
Left out of the descriptions because they do not change how a tool is chosen or called:\n\n\
- `read_tree`: a read is full instead of a delta, and says so, when `since` is not a version this session was given (or is older than the last few), when the change is bigger than the whole tree, or with `include_bounds`. A delta lists changed, added, removed and moved elements with the ids that are current now.\n\
- `read_tree` format: `eN Role \"title\" = \"value\"`, one space of indent per level, `Role` being the platform role without its `AX` prefix (`AXButton` is `Button`; `role` arguments accept either). `eN` names are made on first sight and stay the same for the same element, in every read and delta of the session, so a filtered read (`query`) uses the names the whole read would. A name is an alias of one position (of one app, matched by its exact name), so it is not an element's identity: delete a row and the same name points at the row that moved up. A name is never given to a second position; after very many elements the table starts over and an old name is refused as unknown. A `query` that is a position (`0.4.2`) selects what is at and below it. Roles come from the platform as `AX` names; a platform that sends a role without that prefix prints it as it is, and `role` arguments are only completed with `AX` when they start with a capital and not with `AX`. A row of cells is folded onto one line, its cells separated by a comma. A closed menu is shown as `(+N hidden)` on its menu bar item. Other tools (`list_windows`, dry-run text, error text) may still print positions, which are accepted everywhere a name is.\n\
- `wait_for`: it wakes on the app's change events and looks again at least every half second (every 0.2 s where the backend cannot report events); a timeout says the size of what the app shows now.\n\
- `click_at`, `hover`, `drag`, `scroll`: delivered as mouse events addressed to the app's process, not by moving the real pointer. `scroll` reads the scroll bars before and after, when there are any, and says whether the position moved.\n\
- `launch_app`: starting an app that is already running just reports it.\n\
- `type_text`: the accessibility route keeps undo and is read back exactly; the key-event route is the fallback.\n\
- `type_secret`: the value is never in the result. `return_state` and `expect` on that call show lengths instead of values.\n\
- `screenshot` and `ocr`: on macOS the picture is taken of the window on its own, so what is in front of it or behind it is not in it. On Linux X11 it is read from the screen where the window is: windows over it and anything outside its own region are painted black, a compositing manager makes it `unsupported`, and pixels the window has not painted yet (just after it opened, or after a window over it went away) can be whatever was on the screen there before, so take it once the window has settled.\n\
- `set_value`: not every platform can do it; an unsupported platform says so.\n\n";

/// The whole page, from a `tools/list` array.
fn render(list: &Value) -> String {
    let tools = list.as_array().expect("tools list is an array");
    let mut s = String::new();
    s.push_str("# Tool reference\n\n");
    s.push_str("<!-- GENERATED by `UPDATE_SNAPSHOTS=1 cargo test -p deskhand-mcp --test tool_docs` from the tool list the MCP server returns. Do not edit by hand: change the tool, then regenerate. -->\n\n");
    s.push_str(&format!("These are the {} tools `deskhand mcp` offers a model, exactly as it reads them. This page is generated from `tools/list`, and a test fails when it is out of date. ", tools.len()));
    s.push_str("What each call may touch is decided by the policy flags (`--allow`, `--deny`) and the clipboard switch (`--clipboard`), not by the model; see the [quick start](quickstart.md).\n\n");
    s.push_str(SHARED);
    s.push_str("| Tool | What it does | Changes things |\n| --- | --- | --- |\n");
    for t in tools {
        let name = t["name"].as_str().unwrap_or("");
        let ro = t["annotations"]["readOnlyHint"].as_bool().unwrap_or(false);
        s.push_str(&format!("| [`{name}`](#{name}) | {} | {} |\n", cell(t["title"].as_str().unwrap_or("")), if ro { "no" } else { "yes" }));
    }
    s.push('\n');
    for t in tools {
        let name = t["name"].as_str().unwrap_or("");
        s.push_str(&format!("## {name}\n\n**{}**\n\n{}\n\n", t["title"].as_str().unwrap_or(""), t["description"].as_str().unwrap_or("")));
        arguments(&t["inputSchema"], &mut s);
        s.push_str("Annotations, in plain words:\n\n");
        for w in annotation_words(&t["annotations"]) { s.push_str(&format!("- {w}\n")); }
        s.push('\n');
    }
    // one trailing newline
    while s.ends_with("\n\n") { s.pop(); }
    s
}

#[test]
fn docs_tools_md_is_up_to_date() {
    let now = render(&local().tool_list());
    let path = root().join("docs/tools.md");
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, &now).unwrap();
        return;
    }
    // git on Windows may check the file out with CRLF line endings; the content is what counts
    let was = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("missing docs/tools.md: run `UPDATE_SNAPSHOTS=1 cargo test -p deskhand-mcp --test tool_docs`")).replace("\r\n", "\n");
    assert!(was == now, "docs/tools.md is out of date with the tool list. Regenerate it with `UPDATE_SNAPSHOTS=1 cargo test -p deskhand-mcp --test tool_docs` and commit the diff.");
}

#[test]
fn every_tool_has_a_section_a_description_and_an_annotation_summary() {
    let list = local().tool_list();
    let page = render(&list);
    for t in list.as_array().unwrap() {
        let name = t["name"].as_str().unwrap();
        assert!(page.contains(&format!("\n## {name}\n")), "no section for {name}");
        assert!(page.contains(t["description"].as_str().unwrap()), "description of {name} missing");
    }
    assert_eq!(page.matches("Annotations, in plain words:").count(), list.as_array().unwrap().len());
}

fn sample() -> Value {
    serde_json::json!([{
        "name": "demo", "title": "A demo | tool",
        "description": "Does a thing.",
        "inputSchema": {"type": "object", "properties": {
            "zed": {"type": "boolean", "description": "optional flag"},
            "n": {"type": "integer", "minimum": 1, "maximum": 5, "description": "a count"},
            "mode": {"type": "string", "enum": ["a", "b"], "description": "how"},
            "kinds": {"type": "array", "items": {"type": "string", "enum": ["x", "y"]}},
            "steps": {"type": "array", "minItems": 1, "maxItems": 3, "items": {"type": "object", "additionalProperties": true,
                "properties": {"tool": {"type": "string", "enum": ["press"]}}, "required": ["tool"]}},
            "app": {"type": "string", "description": "multi\nline | pipe"}
        }, "required": ["app", "steps"]},
        "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false}
    }, {
        "name": "quiet", "title": "Quiet", "description": "Reads.",
        "inputSchema": {"type": "object", "properties": {}},
        "annotations": {"readOnlyHint": true, "idempotentHint": true, "openWorldHint": false}
    }])
}

#[test]
fn the_renderer_writes_types_required_and_allowed_values() {
    let page = render(&sample());
    // required arguments come first
    let app = page.find("| `app` |").unwrap();
    let steps = page.find("| `steps` |").unwrap();
    let mode = page.find("| `mode` |").unwrap();
    assert!(app < mode && steps < mode, "{page}");
    assert!(page.contains("| `app` | string | yes | multi line \\| pipe |  |"), "{page}");
    assert!(page.contains("| `n` | integer (min 1, max 5) | no | a count |  |"), "{page}");
    assert!(page.contains("| `mode` | string | no | how | `a`, `b` |"), "{page}");
    assert!(page.contains("| `kinds` | array of string | no |  | `x`, `y` |"), "{page}");
    assert!(page.contains("| `steps` | array of object (1 to 3 items) | yes |"), "{page}");
    assert!(page.contains("Each element of `steps` is an object with `tool` (string, required, one of `press`); other keys are that tool's own arguments."), "{page}");
    assert!(page.contains("| [`demo`](#demo) | A demo \\| tool | yes |"), "{page}");
}

#[test]
fn annotations_become_plain_sentences() {
    let page = render(&sample());
    assert!(page.contains("- Changes things:"), "{page}");
    assert!(page.contains("- May destroy or overwrite"), "{page}");
    assert!(page.contains("- Not idempotent"), "{page}");
    assert!(page.contains("- Closed world"), "{page}");
    assert!(page.contains("- Read-only: it does not change anything."), "{page}");
    assert!(page.contains("- Idempotent: repeating the same call has no further effect."), "{page}");
    assert!(page.contains("No arguments."), "{page}");
    let words = annotation_words(&serde_json::json!({}));
    assert!(words[0].starts_with("Does not say"), "{words:?}");
}
