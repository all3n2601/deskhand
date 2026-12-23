//! R1.3: the pointer tools. Nothing real is sent before you say yes:
//!
//! 1. a dry run of a click on the scratch document, on the private daemon (`--foreground block`): it must say it would be
//!    refused `foreground_required`;
//! 2. only if you say yes, that one click for real: it must be refused the same way, and nothing comes forward;
//! 3. then click_at, hover, drag and scroll, one at a time and each only after you say yes, on a second private daemon
//!    started with `--foreground allow` at your first yes (not before): each brings TextEdit forward for that one action and
//!    hands the front back.
//!
//! Every step aims at the scratch text area by its id and a spot inside it (`rx`/`ry`, a drag's end by `to_id`/`to_rx`/`to_ry`),
//! read again just before the step, so a window you moved in between is still hit where it is now.
use super::{area, done, Step};
use crate::selftest::desk;
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::{json, Map, Value};

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

/// Inside the text area, clear of its edges (and of the window's title bar and scroll bar).
const MARGIN: i32 = 8;

/// The probe: one click on the scratch text area, anchored to it.
pub fn probe_args(id: &str, dry: bool) -> Value {
    let mut a = json!({"app": APP, "id": id, "rx": 0.3, "ry": 0.5, "margin": MARGIN});
    if dry { a["dry_run"] = json!(true); }
    a
}

/// The foreground steps, each aimed at the text area `id` as read just before it.
pub fn step_args(tool: &str, id: &str) -> Value {
    match tool {
        "click_at" => json!({"app": APP, "id": id, "rx": 0.3, "ry": 0.5, "margin": MARGIN}),
        "hover" => json!({"app": APP, "id": id, "rx": 0.5, "ry": 0.5, "margin": MARGIN}),
        "drag" => json!({"app": APP, "id": id, "rx": 0.1, "ry": 0.1, "margin": MARGIN, "to_id": id, "to_rx": 0.5, "to_ry": 0.1, "to_margin": MARGIN}),
        // an anchored spot makes it a pointer scroll (a bare id would move the scroll bars, with no pointer)
        _ => json!({"app": APP, "id": id, "rx": 0.5, "ry": 0.5, "margin": MARGIN, "dy": 3}),
    }
}

pub const STEPS: [(&str, &str); 4] = [
    ("click_at", "click once in the scratch document"),
    ("hover", "hover over the scratch document"),
    ("drag", "drag across the start of the scratch text (selects it)"),
    ("scroll", "scroll the scratch document by three lines with the pointer"),
];

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let token = ctx.scratch()?.token.clone();
    let id = area(ctx)?;
    // 1. a dry run: sends nothing
    let dry = ctx.tool("click_at", probe_args(&id, true));
    if !dry.says("foreground_required") {
        return Ok(Verdict::fail(format!("with --foreground block, a dry run of a click behind the terminal did not say foreground_required: {}", super::screen::first_line(&dry.text)))
            .with("dry_run", dry.text));
    }
    // 2. the real probe, only after a yes
    let probe = if ctx.svc.ask(&format!(
        "PROBE (R1.3): one real click on the scratch document, sent to the private daemon that runs with --foreground block.\n  \
         It MUST be refused (foreground_required): nothing comes forward and the pointer does not move. Send it? [y/N] ")) {
        let id = area(ctx)?;
        let r = ctx.tool("click_at", probe_args(&id, false));
        if !r.says("foreground_required") {
            return Ok(Verdict::fail(format!("with --foreground block, a real click behind the terminal was not refused foreground_required: {}", super::screen::first_line(&r.text)))
                .with("dry_run", dry.text).with("probe", r.text));
        }
        Some(r.text)
    } else {
        None
    };
    let refused = if probe.is_some() { "a real click was refused behind the terminal" } else { "a dry run said a click would be refused behind the terminal (you declined the real probe)" };

    // 3. the foreground steps; the --foreground allow daemon starts at the first yes
    let mut fg: Option<Box<dyn desk::Desk>> = None;
    let mut done_steps = Map::new();
    let mut bad = vec![];
    for (tool, what) in STEPS {
        if !ctx.ask_foreground(&format!("{tool}: {what}")) {
            done_steps.insert(tool.into(), json!("skipped by you"));
            continue;
        }
        if fg.is_none() { fg = Some(ctx.svc.foreground_session("selftest-pointer").map_err(Verdict::fail)?); }
        let Some(d) = fg.as_deref_mut() else { continue };
        // ids belong to the session that read them, and the window may have moved since the last step: read again, here
        let t = ctx.tool_on(d, "foreground", "read_tree", json!({"app": APP})).text;
        let Some(fid) = desk::in_window(&desk::lines(&t), &token, "TextArea").map(|l| l.id.clone()) else {
            bad.push(format!("{tool}: the foreground session cannot find the scratch text area"));
            continue;
        };
        let before = ctx.svc.front_app();
        let r = ctx.tool_on(d, "foreground", tool, step_args(tool, &fid));
        ctx.svc.sleep(std::time::Duration::from_millis(800));
        let after = ctx.svc.front_app();
        if r.error { bad.push(format!("{tool}: {}", super::screen::first_line(&r.text))); }
        if before != after { bad.push(format!("{tool}: the front was not handed back ({before:?} then {after:?})")); }
        done_steps.insert(tool.into(), json!({"error": r.error, "front_before": before, "front_after": after, "answer": super::screen::first_line(&r.text)}));
    }
    let ran = done_steps.values().filter(|v| v.is_object()).count();
    let v = if ran == 0 {
        Verdict::skip(format!("you skipped every foreground step ({refused})"))
    } else {
        Verdict::check(bad.is_empty(), format!("{refused}; {ran} step(s) done in front with --foreground allow, each handing the front back"), bad.join("; "))
    };
    Ok(v.with("dry_run", dry.text).with("probe", probe.map(Value::String).unwrap_or(Value::Null)).with("steps", Value::Object(done_steps)))
}
