//! `list_displays`, `file_picker_state` and `file_picker_choose`: the machine's displays, and the native Open panels an app shows.
//! `list_displays` is a read of the machine (no app, nothing captured), so the app policy is not asked. The picker tools are recovery
//! tools for the rare Open panel a browser upload cannot reach (`browser_upload_file` comes first). Every rule is the engine's: which app
//! (the app policy), which file (`--upload-dirs`, none by default, never a key or a credential), the stop, the taint guard, the action
//! budget and the `ask` rules. Its tool list is joined onto the engine's in `tools::list`, and `tools::call` hands its names to this module.
use crate::backend::Backend;
use crate::tools::{args, bad, explain_with, ToolResult};
use deskhand_core::{CapResult, Capability, ErrorCode};
use serde::Deserialize;
use serde_json::{json, Value};

/// The names of the tools here, for the dispatcher.
pub(crate) const NAMES: [&str; 3] = ["list_displays", "file_picker_state", "file_picker_choose"];

pub(crate) fn list() -> Value {
    let app = json!({"type": "string"});
    json!([
        {
            "name": "list_displays",
            "title": "List displays",
            "description": "List every attached display: index, size and position in points, and which is the main one, for reading screen coordinates on several monitors. Reads the machine: no app, nothing captured (a screenshot is of one app's window, not a display). macOS.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true, "idempotentHint": true, "openWorldHint": false}
        },
        {
            "name": "file_picker_state",
            "title": "Find an app's Open panels",
            "description": "Find the native Open panels the app shows, through its own accessibility tree, and give each a picker_id (good for 120 seconds) for file_picker_choose. For a web page's file field use browser_upload_file first. `window` limits it to one window. macOS.",
            "inputSchema": {"type": "object", "properties": {"app": app, "window": {"type": "integer", "minimum": 0}}, "required": ["app"]},
            "annotations": {"readOnlyHint": true, "idempotentHint": true, "openWorldHint": true}
        },
        {
            "name": "file_picker_choose",
            "title": "Choose a file in an Open panel",
            "description": "Choose a file in, or cancel, an Open panel found with file_picker_state. The file must come from the folders the person allowed when starting the daemon (--upload-dirs; none by default: policy_blocked), never a key or a credential, and the panel must show exactly it selected before Open is pressed. The result says the panel closed, not that the app took the file: check that yourself. Never presses a page's own submit control or brings anything forward. Asked about like any change (`--ask-actions file_picker_choose`). macOS.",
            "inputSchema": {"type": "object", "properties": {
                "app": app,
                "picker_id": {"type": "string", "description": "From file_picker_state"},
                "action": {"type": "string", "enum": ["choose", "cancel"], "description": "Default choose"},
                "path": {"type": "string", "description": "Absolute path; required to choose"},
                "timeout_seconds": {"type": "number", "minimum": 1, "maximum": 15, "description": "Default 5"}
            }, "required": ["app", "picker_id"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true}
        }
    ])
}

/// `file_picker_state`'s arguments. `window` is read by hand so that a wrong one is said in words.
#[derive(Deserialize)]
struct StateArgs { app: String, window: Option<Value> }

/// `file_picker_choose`'s arguments. The rest are read by hand so that each wrong one is said in words, before the engine is asked.
#[derive(Deserialize)]
struct ChooseArgs { app: String, picker_id: Option<String>, action: Option<String>, path: Option<String>, timeout_seconds: Option<Value> }

/// What a refused picker call says: what happened and what to do, in the picker's own terms (the generic wording is about elements).
fn refusal<B: Backend>(b: &mut B, c: ErrorCode, app: &str) -> ToolResult {
    let detail = b.error_detail();
    let hint = match c {
        ErrorCode::NotFound => "error: not_found: no Open panel is linked to that app, or the picker_id has lapsed (they last 120 seconds): call file_picker_state again".to_string(),
        ErrorCode::Conflict => "error: conflict: more than one Open panel is open for that app: give `window` to file_picker_state to scope to one".to_string(),
        ErrorCode::ForegroundRequired => "error: foreground_required: the file is not shown selected and the panel has no path field open; typing a path needs the panel focused, and deskhand will not bring it forward. Let the person focus it, or use browser_upload_file".to_string(),
        ErrorCode::VerifyFailed => "error: verify_failed: the panel did not show exactly that file selected, or a control did not respond, so nothing was confirmed and the panel was left open: look at it before trying again".to_string(),
        ErrorCode::Timeout => "error: timeout: the panel did not close in time; it may still be open, or the action may have been delivered: call file_picker_state before trying again".to_string(),
        ErrorCode::Unsupported => "error: unsupported: native Open panels are only handled on macOS".to_string(),
        ErrorCode::PolicyBlocked => "error: policy_blocked: not allowed by the policy (the app, the page the panel belongs to, or the file: files may only come from the folders the person lists with --upload-dirs, and never a key or a credential); do not retry".to_string(),
        _ => explain_with(c, Some(app), None),
    };
    ToolResult::err(match detail { Some(d) => format!("{hint}. Detail: {d}"), None => hint })
}

fn displays<B: Backend>(b: &mut B) -> ToolResult {
    match b.capability(&Capability::ListDisplays) {
        Ok(CapResult::Text { text }) => ToolResult::ok(text),
        Ok(_) => ToolResult::err("error: unsupported: unexpected answer".into()),
        Err(ErrorCode::Unsupported) => ToolResult::err("error: unsupported: listing displays is only done on macOS so far".into()),
        Err(ErrorCode::Unavailable) => {
            let base = "error: unavailable: the system did not list the displays";
            ToolResult::err(match b.error_detail() {
                Some(d) => format!("{base}. Detail: {d}"),
                None => base.into(),
            })
        }
        Err(c) => ToolResult::err(explain_with(c, None, None)),
    }
}

fn state<B: Backend>(b: &mut B, arguments: &Value) -> ToolResult {
    let a: StateArgs = match args(arguments) { Ok(a) => a, Err(e) => return e };
    let window = match a.window {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_u64().filter(|w| *w < 10_000) { Some(w) => Some(w as u32), None => return bad("window must be a nonnegative integer") },
    };
    match b.capability(&Capability::FilePickerState { app: a.app.clone(), window }) {
        // no panel is a not_found, not an empty list
        Ok(CapResult::Text { text }) if text.lines().next().is_some_and(|l| l.ends_with(": 0")) => ToolResult::err(
            "error: not_found: no accessible native Open panel is linked to the requested app or window. Only panels reached through the app's own accessibility tree are listed; a panel run by another process cannot be attributed and is not guessed".into()),
        Ok(CapResult::Text { text }) => ToolResult::ok(text),
        Ok(_) => ToolResult::err("error: unsupported: unexpected answer".into()),
        Err(c) => refusal(b, c, &a.app),
    }
}

fn choose<B: Backend>(b: &mut B, arguments: &Value) -> ToolResult {
    let a: ChooseArgs = match args(arguments) { Ok(a) => a, Err(e) => return e };
    let Some(picker_id) = a.picker_id.filter(|s| !s.is_empty()) else { return bad("give the picker_id from file_picker_state") };
    let action = a.action.as_deref().unwrap_or("choose");
    if !matches!(action, "choose" | "cancel") { return bad("action must be choose or cancel"); }
    let path = match (action, a.path.filter(|s| !s.is_empty())) {
        ("cancel", _) => None,
        ("choose", Some(p)) => Some(p),
        _ => return bad("path is required to choose a file"),
    };
    let timeout_ms = match a.timeout_seconds {
        None | Some(Value::Null) => 5_000,
        Some(v) => match v.as_f64().filter(|s| s.is_finite() && (1.0..=15.0).contains(s)) { Some(s) => (s * 1000.0) as u64, None => return bad("timeout_seconds must be a number from 1 to 15") },
    };
    match b.capability(&Capability::FilePickerChoose { app: a.app.clone(), picker_id, path, timeout_ms }) {
        Ok(CapResult::Done { summary, .. }) => ToolResult::ok(summary),
        Ok(_) => ToolResult::err("error: unsupported: unexpected answer".into()),
        Err(c) => refusal(b, c, &a.app),
    }
}

pub(crate) fn call<B: Backend>(b: &mut B, name: &str, arguments: &Value) -> Option<ToolResult> {
    Some(match name {
        "list_displays" => displays(b),
        "file_picker_state" => state(b, arguments),
        "file_picker_choose" => choose(b, arguments),
        _ => return None,
    })
}
