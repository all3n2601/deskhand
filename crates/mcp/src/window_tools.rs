//! Window tools (R3.6): `list_windows` and `manage_window`. A separate module so the engine's own tool list in
//! `tools.rs` is not touched. The window is an "app" child like any other element: `manage_window` is an
//! ordinary `Action` (lease, audit log, user stop, budgets, taint guard, risky gate for a close), and
//! `list_windows` is a read (`Capability::Windows`) whose titles count as text read from the app.
use crate::backend::Backend;
use crate::tools::{args, dry_run, explain, fail, run_action_plain, ToolResult};
use deskhand_core::{window, Action, CapResult, Capability, ErrorCode, WindowArgs, WindowOp};
use serde::Deserialize;
use serde_json::{json, Value};

/// The names of the tools here, for the dispatcher.
pub(crate) const NAMES: [&str; 2] = ["list_windows", "manage_window"];

pub(crate) fn list() -> Value {
    let app = json!({"type": "string", "description": "Exact app name, e.g. \"TextEdit\""});
    let num = |what: &str| json!({"type": "number", "description": what});
    json!([
        {
            "name": "list_windows",
            "title": "List an app's windows",
            "description": "List the app's windows: id, title, position and size in points, and main, focused, minimized, fullscreen, off-screen. Ids are positions, so list again after a window opens or closes. macOS (this Space only), Windows, Linux X11.",
            "inputSchema": {"type": "object", "properties": {"app": app}, "required": ["app"]},
            "annotations": {"readOnlyHint": true, "idempotentHint": true, "openWorldHint": false}
        },
        {
            "name": "manage_window",
            "title": "Move, resize, close or raise a window",
            "description": "Change one window by `id` from list_windows, (no keys), then read it back. raise does not activate the app (Windows and X11: the app must be in front). move needs x and y, resize w and h (50 to 20000). close presses its close button: it can lose unsaved work and deskhand does not check. Waits while the person uses the keyboard or mouse. macOS, Windows (no fullscreen), Linux X11.",
            "inputSchema": {"type": "object", "properties": {
                "app": app,
                "id": {"type": "string", "description": "Window id from list_windows"},
                "op": {"type": "string", "enum": window::OPS},
                "x": num("move: left edge"), "y": num("move: top edge"), "w": num("resize: width"), "h": num("resize: height"),
                "dry_run": {"type": "boolean"}
            }, "required": ["app", "id", "op"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false}
        }
    ])
}

#[derive(Deserialize)]
struct ListArgs { app: String }

#[derive(Deserialize)]
struct ManageArgs { app: String, id: String, op: String, x: Option<f64>, y: Option<f64>, w: Option<f64>, h: Option<f64>, dry_run: Option<bool> }

impl ManageArgs {
    fn op(&self) -> Result<WindowOp, String> {
        if self.id.is_empty() { return Err("`id` is empty: use an id from list_windows".into()); }
        WindowOp::parse(&WindowArgs { op: self.op.clone(), x: self.x, y: self.y, w: self.w, h: self.h })
    }
}

/// Whether a `run_steps` step for `manage_window` is well formed (so a bad one stops the batch before anything runs).
pub(crate) fn check_step(a: &Value) -> Result<(), String> {
    let m: ManageArgs = serde_json::from_value(a.clone()).map_err(|e| e.to_string())?;
    m.op().map(|_| ())
}

/// A window refusal in words that say what to do next.
fn explain_window(code: ErrorCode, app: Option<&str>) -> String {
    let hint = match code {
        ErrorCode::NotFound => "no such window: it closed, its title changed, or its position (id) moved. Nothing was changed; list_windows for current ids",
        ErrorCode::Conflict => "the window's state does not allow this (in full screen or minimized, a close button that is off, or several windows with one title). Nothing was changed",
        ErrorCode::Unsupported => "this platform or session has no window management for this (Wayland has none; Windows has no full screen) or the app does not allow it for this window. Nothing was changed",
        _ => return explain(code, app),
    };
    format!("error: {code}: {hint}")
}

pub(crate) fn call<B: Backend>(b: &mut B, name: &str, arguments: &Value) -> Option<ToolResult> {
    Some(match name {
        "list_windows" => {
            let a: ListArgs = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            match b.capability(&Capability::Windows { app: a.app.clone() }) {
                Ok(CapResult::Windows { windows }) => ToolResult::ok(window::render(&a.app, &windows)),
                Ok(_) => ToolResult::err("error: unsupported: unexpected answer".into()),
                Err(c) => fail(b, c, Some(&a.app)),
            }
        }
        "manage_window" => {
            let a: ManageArgs = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            if arguments.get("expect").is_some() {
                return Some(ToolResult::err("error: invalid_input: `expect` cannot be used with `manage_window`: the window is read back for you; use list_windows to look again".into()));
            }
            let op = match a.op() { Ok(op) => op, Err(m) => return Some(ToolResult::err(format!("error: invalid_input: {m}"))) };
            let action = Action::Window { id: a.id.clone(), title: None, op };
            if a.dry_run == Some(true) { return Some(dry_run(b, &a.app, &action, false)); }
            run_action_plain(b, &a.app, action, explain_window)
        }
        _ => return None,
    })
}
