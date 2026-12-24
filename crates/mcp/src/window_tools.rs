//! Window tools (R3.6): `list_windows` and `manage_window`. A separate module so the engine's own tool list in
//! `tools.rs` is not touched. The window is an "app" child like any other element: `manage_window` is an
//! ordinary `Action` (lease, audit log, user stop, budgets, taint guard, risky gate for a close), and
//! `list_windows` is a read (`Capability::Windows`) whose titles count as text read from the app.
use crate::backend::Backend;
use crate::tools::{args, dry_run, explain, explain_with, fail, run_action_plain, taken_back, ToolResult, TAKEN_BACK_HINT};
use deskhand_core::{quote_title, shown, token, window, Action, CapResult, Capability, ErrorCode, LeaseView, WindowArgs, WindowOp, PERSON, TAKEN_BACK};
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
            "description": "List the app's windows: id, title, position and size in points, and main, focused, minimized, fullscreen, off-screen, and who leases it. Ids are positions, so list again after a window opens or closes. macOS (this Space only), Windows, Linux X11.",
            "inputSchema": {"type": "object", "properties": {"app": app}, "required": ["app"]},
            "annotations": {"readOnlyHint": true, "idempotentHint": true, "openWorldHint": false}
        },
        {
            "name": "manage_window",
            "title": "Move, resize, close or raise a window",
            "description": "Change one window by `id` from list_windows (no keys), then read it back. raise does not activate the app (Windows and X11: the app must be in front). move needs x and y, resize w and h (50 to 20000). close presses its close button: it can lose unsaved work and deskhand does not check. lease/release: hold it for this session alone (daemon only). Waits while the person uses the keyboard or mouse. macOS, Windows (no fullscreen), Linux X11.",
            "inputSchema": {"type": "object", "properties": {
                "app": app,
                "id": {"type": "string", "description": "Window id from list_windows"},
                "op": {"type": "string", "enum": ops()},
                "x": num("move: left edge"), "y": num("move: top edge"), "w": num("resize: width"), "h": num("resize: height"),
                "dry_run": {"type": "boolean"}
            }, "required": ["app", "id", "op"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false}
        }
    ])
}

/// The window operations, and the two that are not the window's but this session's hold on it (R7.6).
fn ops() -> Vec<&'static str> { window::OPS.iter().copied().chain(LEASE_OPS).collect() }
const LEASE_OPS: [&str; 2] = ["lease", "release"];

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
    if LEASE_OPS.contains(&m.op.as_str()) { return Err(format!("`{}` is not a step: call manage_window with it on its own", m.op)); }
    m.op().map(|_| ())
}

/// R7.6: who leases what in `app`, as lines after the window list. Nothing when nobody does (the listing is then what it always was).
/// The daemon lists a window lease under the id its last check resolved (listing leases reads no windows: it must not wait on the app),
/// so each is shown against `windows`, the listing just made: under the id the window has now, found by id and title, else by its one
/// title; a lease whose window is in neither way is said to be checked on the holder's next action.
fn lease_lines(own: Option<&str>, leases: &[LeaseView], windows: &[deskhand_core::WindowInfo]) -> String {
    if leases.is_empty() { return String::new(); }
    let mut out = String::from("leases (only the holder may act there):\n");
    for l in leases {
        let who = if Some(l.holder.as_str()) == own { format!("you, {} s left unless you act", l.expires_in_ms.div_ceil(1000)) }
            else if l.holder == PERSON && l.widened { format!("{TAKEN_BACK}, widened to every window with this title (two windows came to share it)") }
            else if l.holder == PERSON { TAKEN_BACK.to_string() }
            else { format!("session {}", token(&l.holder)) };
        match &l.window {
            Some(w) => {
                let same = windows.iter().find(|n| n.id == w.id && n.title == w.title).or_else(|| {
                    let mut t = windows.iter().filter(|n| n.title == w.title);
                    match (t.next(), t.next()) { (Some(n), None) => Some(n), _ => None }
                });
                match same {
                    Some(n) => out.push_str(&format!("[{}] {}: {who}\n", token(&n.id), quote_title(&n.title))),
                    None => out.push_str(&format!("(was [{}] {}, not in this list: checked on the holder's next action): {who}\n", token(&w.id), quote_title(&w.title))),
                }
            }
            None => out.push_str(&format!("the whole app: {who}\n")),
        }
    }
    out
}

/// `manage_window` `lease` and `release` (R7.6): the daemon's window lease for this session.
fn lease<B: Backend>(b: &mut B, a: &ManageArgs) -> ToolResult {
    let take = a.op == "lease";
    if a.id.is_empty() { return ToolResult::err("error: invalid_input: `id` is empty: use an id from list_windows".into()); }
    if a.dry_run == Some(true) { return ToolResult::ok(format!("dry run: would {} window [{}] of {}; nothing was changed", a.op, token(&a.id), shown(&a.app))); }
    match b.window_lease(&a.app, &a.id, take) {
        None => ToolResult::err("error: unsupported: window leases are the daemon's (`deskhand mcp --daemon`); in-process this server is the only agent and acts without one".into()),
        Some(Ok(Some(w))) => ToolResult::ok(format!(
            "leased window [{}] {} of {}: only this session may act in it now. Other windows, and what is the app's (a menu, quit, keys with no window of yours focused), are refused while you hold it; release it to act on the whole app. It lapses 30 s after your last action in the app, ends when you disconnect, and is dropped if the window's title changes (list_windows and lease it again)\n",
            token(&w.id), quote_title(&w.title), shown(&a.app))),
        // a grant that names no window is not a window lease (the client refuses one from an older daemon): never say it is
        Some(Ok(None)) if take => ToolResult::err(format!("error: unsupported: the daemon did not lease window [{}] of {}: it has no window leases; update it, or let your first action take the app's lease", token(&a.id), shown(&a.app))),
        Some(Ok(None)) => ToolResult::ok(format!("released window [{}] of {}\n", token(&a.id), shown(&a.app))),
        // nothing to let go of is not a failure: the lease lapsed, was taken back, or went with its window, and is gone either way
        Some(Err(ErrorCode::NoLease)) if !take => { let _ = b.error_detail(); ToolResult::ok(format!("nothing to release: this session holds no lease on window [{}] of {} (it lapsed, was taken back, or its window closed). Nothing changed\n", token(&a.id), shown(&a.app))) }
        Some(Err(c)) => {
            let detail = b.error_detail();
            if taken_back(b, c) {
                return ToolResult::err(format!("error: {c}: {TAKEN_BACK_HINT}. Detail: {}", detail.unwrap_or_default()));
            }
            ToolResult::err(match c {
                ErrorCode::Unsupported => format!("error: unsupported: this window cannot be leased{}", detail.map(|d| format!(". Detail: {d}")).unwrap_or_default()),
                ErrorCode::NotFound => format!("{}{}", explain_window(c, Some(&a.app)), detail.map(|d| format!(". Detail: {d}")).unwrap_or_default()),
                _ => explain_with(c, Some(&a.app), detail),
            })
        }
    }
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
                Ok(CapResult::Windows { windows }) => {
                    let mut text = window::render(&a.app, &windows);
                    if let Some((own, leases)) = b.lease_views(&a.app) { text.push_str(&lease_lines(own.as_deref(), &leases, &windows)); }
                    ToolResult::ok(text)
                }
                Ok(_) => ToolResult::err("error: unsupported: unexpected answer".into()),
                Err(c) => fail(b, c, Some(&a.app)),
            }
        }
        "manage_window" => {
            let a: ManageArgs = match args(arguments) { Ok(a) => a, Err(e) => return Some(e) };
            if LEASE_OPS.contains(&a.op.as_str()) { return Some(lease(b, &a)); }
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

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::{LeasedWindow, WindowInfo};

    /// Audit (B): a person's hold widened to every window of a shared title says so where the agent reads the leases.
    #[test]
    fn a_widened_take_back_says_so_in_the_lease_lines() {
        let hold = |id: &str, widened: bool| LeaseView { app: "TextEdit".into(), scope: "window".into(), window: Some(LeasedWindow { id: id.into(), title: "Untitled".into() }), holder: PERSON.into(), name: String::new(), expires_in_ms: 1_000, widened };
        let ws = [WindowInfo::new("0", "Untitled"), WindowInfo::new("1", "Untitled")];
        let t = lease_lines(Some("s-1"), &[hold("0", true), hold("1", true)], &ws);
        assert_eq!(t.matches("widened to every window with this title").count(), 2, "{t}");
        assert!(t.contains("[0] \"Untitled\"") && t.contains("[1] \"Untitled\""), "{t}");
        assert!(!lease_lines(None, &[hold("0", false)], &ws[..1]).contains("widened"));
    }
}
