//! `zoom` (R2.5) and `quit_app` (R3.5). A separate module so the engine's own tool list in `tools.rs` is touched
//! as little as possible. `zoom` is a read (`Capability::Zoom`), exactly like `screenshot` for the policy, the
//! read budget and the taint guard; `quit_app` is an ordinary `Action`, so every gate an action has applies,
//! through the tool, a dry run and `run_steps` alike.
use crate::backend::Backend;
use crate::tools::{args, dry_run, explain, fail, run_action_plain, ToolResult};
use deskhand_core::{quote_title, shown, Action, CapResult, Capability, ErrorCode};
use serde::Deserialize;
use serde_json::{json, Value};

/// The names of the tools here, for the dispatcher.
pub(crate) const NAMES: [&str; 2] = ["zoom", "quit_app"];

pub(crate) fn list() -> Value {
    let pts = |what: &str| json!({"type": "number", "minimum": 0, "description": what});
    json!([
        {
            "name": "zoom",
            "title": "Zoom into the app window",
            "description": "A close-up of one rectangle of the app's main window at its own resolution, for small text a screenshot shrinks. `x`, `y`, `w`, `h` are window points from its top-left corner (screenshot pixel / scale). It must lie inside the window: refused, never clamped. Shows everything in the window; needs Screen Recording; refused for blocked apps.",
            "inputSchema": {"type": "object", "properties": {
                "app": {"type": "string"},
                "x": pts("Left edge"), "y": pts("Top edge"), "w": pts("Width (4 to 4096)"), "h": pts("Height (4 to 4096)"),
                "max_side": {"type": "integer", "minimum": 64, "maximum": 4096, "description": "Longest side in pixels (default 1568)"}
            }, "required": ["app", "x", "y", "w", "h"]},
            "annotations": {"readOnlyHint": true, "openWorldHint": false}
        },
        {
            "name": "quit_app",
            "title": "Quit an app",
            "description": "Ask an app to quit, as cmd+q would, and wait up to 5 s to see if it exited. Never a force: with unsaved documents it may stay open (`still_running`). Refuses deskhand itself and the app running the agent. macOS.",
            "inputSchema": {"type": "object", "properties": {"app": {"type": "string"}, "dry_run": {"type": "boolean"}}, "required": ["app"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false}
        }
    ])
}

#[derive(Deserialize)]
struct ZoomArgs {
    app: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    max_side: Option<u32>,
}

#[derive(Deserialize)]
struct QuitArgs {
    app: String,
    dry_run: Option<bool>,
}

/// Whether a `run_steps` step for `quit_app` is well formed.
pub(crate) fn check_step(a: &Value) -> Result<(), String> {
    serde_json::from_value::<QuitArgs>(a.clone())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// A quit refusal in words that say what to do next.
fn explain_quit(code: ErrorCode, app: Option<&str>) -> String {
    let hint = match code {
        // the engine's detail follows ("the app was asked to quit and is still running after 5 s ...")
        ErrorCode::VerifyFailed => return "error: still_running: the app did not exit".to_string(),
        ErrorCode::Unsupported => "this platform cannot ask an app to quit (macOS only), or that is not an ordinary app with a menu bar. Nothing was done",
        ErrorCode::UserActive => "the person is using the app that was to be quit, so nothing was done. Try again in a moment, or ask them",
        _ => return explain(code, app),
    };
    format!("error: {code}: {hint}")
}

pub(crate) fn call<B: Backend>(b: &mut B, name: &str, arguments: &Value) -> Option<ToolResult> {
    Some(match name {
        "zoom" => {
            let a: ZoomArgs = match args(arguments) {
                Ok(a) => a,
                Err(e) => return Some(e),
            };
            match b.capability(&Capability::Zoom {
                app: a.app.clone(),
                x: a.x,
                y: a.y,
                w: a.w,
                h: a.h,
                max_side: a.max_side,
            }) {
                Ok(CapResult::Image(i)) => {
                    let mut r = ToolResult::ok(format!(
                        "zoom of window {} of {}: rectangle ({}, {}) {}x{} points of the window; {}x{} pixels; the part is at ({:.0}, {:.0}) and {:.0}x{:.0} points; {:.3} pixels per point (a pixel (px, py) is the screen point ({:.0} + px/{:.3}, {:.0} + py/{:.3}))",
                        quote_title(&i.title), shown(&a.app), a.x, a.y, a.w, a.h, i.width_px, i.height_px, i.origin_x, i.origin_y, i.width_pt, i.height_pt, i.scale, i.origin_x, i.scale, i.origin_y, i.scale));
                    r.images.push(("image/png".into(), i.png_b64));
                    r
                }
                Ok(_) => ToolResult::err("error: unsupported: unexpected answer".into()),
                Err(ErrorCode::PermissionDenied) => crate::tools::screen_recording_needed(),
                Err(c) => fail(b, c, Some(&a.app)),
            }
        }
        "quit_app" => {
            let a: QuitArgs = match args(arguments) {
                Ok(a) => a,
                Err(e) => return Some(e),
            };
            if arguments.get("expect").is_some() {
                return Some(ToolResult::err("error: invalid_input: `expect` cannot be used with `quit_app`: the result says whether it exited; list_apps shows what is running".into()));
            }
            if a.dry_run == Some(true) {
                return Some(dry_run(b, &a.app, &Action::Quit, false));
            }
            run_action_plain(b, &a.app, Action::Quit, explain_quit)
        }
        _ => return None,
    })
}
