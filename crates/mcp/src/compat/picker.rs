//! `file_picker_state` and `file_picker_choose` under their old names: find the native Open panels an app shows, and choose a file in one
//! (or cancel it). They are recovery tools for the rare Open panel a browser upload cannot reach (`browser_upload_file` comes first), so
//! they are offered under `--compat` only. Every rule is the engine's: which app (the app policy), which file (`--upload-dirs`, none
//! by default, never a key or a credential), the stop, the taint guard, the action budget and the `ask` rules.
use super::{app_of, bad, str_arg, CompatState};
use crate::backend::Backend;
use crate::tools::{explain_with, ToolResult};
use deskhand_core::{CapResult, Capability, ErrorCode};
use serde_json::Value;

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

pub(super) fn state<B: Backend>(b: &mut B, st: &CompatState, a: &Value) -> ToolResult {
    let app = match app_of(st, a) { Ok(x) => x, Err(e) => return e };
    let window = match a.get("window") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_u64().filter(|w| *w < 10_000) { Some(w) => Some(w as u32), None => return bad("window must be a nonnegative integer") },
    };
    match b.capability(&Capability::FilePickerState { app: app.clone(), window }) {
        // as the old server answered it: no panel is a not_found, not an empty list
        Ok(CapResult::Text { text }) if text.lines().next().is_some_and(|l| l.ends_with(": 0")) => ToolResult::err(
            "error: not_found: no accessible native Open panel is linked to the requested app or window. Only panels reached through the app's own accessibility tree are listed; a panel run by another process cannot be attributed and is not guessed".into()),
        Ok(CapResult::Text { text }) => ToolResult::ok(text),
        Ok(_) => ToolResult::err("error: unsupported: unexpected answer".into()),
        Err(c) => refusal(b, c, &app),
    }
}

pub(super) fn choose<B: Backend>(b: &mut B, st: &CompatState, a: &Value) -> ToolResult {
    let app = match app_of(st, a) { Ok(x) => x, Err(e) => return e };
    let Some(picker_id) = str_arg(a, "picker_id") else { return bad("give the picker_id from file_picker_state") };
    let action = str_arg(a, "action").unwrap_or("choose");
    if !matches!(action, "choose" | "cancel") { return bad("action must be choose or cancel"); }
    let path = match (action, str_arg(a, "path")) {
        ("cancel", _) => None,
        ("choose", Some(p)) => Some(p.to_string()),
        _ => return bad("path is required to choose a file"),
    };
    let timeout_ms = match a.get("timeout_seconds") {
        None | Some(Value::Null) => 5_000,
        Some(v) => match v.as_f64().filter(|s| s.is_finite() && (1.0..=15.0).contains(s)) { Some(s) => (s * 1000.0) as u64, None => return bad("timeout_seconds must be a number from 1 to 15") },
    };
    match b.capability(&Capability::FilePickerChoose { app: app.clone(), picker_id: picker_id.to_string(), path, timeout_ms }) {
        Ok(CapResult::Done { summary, .. }) => ToolResult::ok(summary),
        Ok(_) => ToolResult::err("error: unsupported: unexpected answer".into()),
        Err(c) => refusal(b, c, &app),
    }
}
