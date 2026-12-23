//! R1.3: the pointer tools. First on the private daemon (`--foreground block`): a click on the scratch window behind your
//! terminal is refused `foreground_required` and nothing comes forward. Then, one step at a time and only after you say yes,
//! on a second private daemon started with `--foreground allow`: click_at, hover, drag and scroll on the scratch window,
//! each bringing TextEdit forward for that one action and handing the front back.
use super::{area, done, Step};
use crate::selftest::desk::{self, windows};
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::{json, Map, Value};

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let token = ctx.scratch()?.token.clone();
    let _ = area(ctx)?;
    let ws = windows(&ctx.tool("list_windows", json!({"app": APP})).text);
    let Some((x, y, w, h)) = ws.iter().find(|w| w.title.contains(&token)).and_then(|w| w.bounds) else {
        return Ok(Verdict::fail("the scratch window has no position to aim at"));
    };
    // a point well inside the text, clear of the title bar and the scroll bar
    let (px, py) = (x + w / 3, y + (h / 2).max(60));
    let blocked = ctx.tool("click_at", json!({"app": APP, "x": px, "y": py}));
    if !blocked.says("foreground_required") {
        return Ok(Verdict::fail(format!("with --foreground block, a click behind the terminal was not refused foreground_required: {}", super::screen::first_line(&blocked.text))));
    }
    let mut fg = ctx.svc.foreground_session("selftest-pointer").map_err(Verdict::fail)?;
    let t = ctx.tool_on(&mut *fg, "foreground", "read_tree", json!({"app": APP})).text;
    let area_id = desk::in_window(&desk::lines(&t), &token, "TextArea").map(|l| l.id.clone());
    let steps: Vec<(&str, &str, Value)> = vec![
        ("click_at", "click once in the scratch document", json!({"app": APP, "x": px, "y": py})),
        ("hover", "hover over the scratch document", json!({"app": APP, "x": px + 20, "y": py})),
        ("drag", "drag across a few characters of the scratch text (selects them)", json!({"app": APP, "x": px, "y": py, "to_x": px + 60, "to_y": py})),
        ("scroll", "scroll the scratch document by three lines", match &area_id { Some(id) => json!({"app": APP, "id": id, "dy": 3}), None => json!({"app": APP, "x": px, "y": py, "dy": 3}) }),
    ];
    let mut done_steps = Map::new();
    let mut bad = vec![];
    for (tool, what, args) in steps {
        if !ctx.ask_foreground(&format!("{tool}: {what}")) {
            done_steps.insert(tool.into(), json!("skipped by you"));
            continue;
        }
        let before = ctx.svc.front_app();
        let r = ctx.tool_on(&mut *fg, "foreground", tool, args);
        ctx.svc.sleep(std::time::Duration::from_millis(800));
        let after = ctx.svc.front_app();
        if r.error { bad.push(format!("{tool}: {}", super::screen::first_line(&r.text))); }
        if before != after { bad.push(format!("{tool}: the front was not handed back ({before:?} then {after:?})")); }
        done_steps.insert(tool.into(), json!({"error": r.error, "front_before": before, "front_after": after, "answer": super::screen::first_line(&r.text)}));
    }
    let ran = done_steps.values().filter(|v| v.is_object()).count();
    if ran == 0 { return Ok(Verdict::skip("you skipped every foreground step (the foreground_required refusal behind the terminal passed)").with("steps", Value::Object(done_steps))); }
    Ok(Verdict::check(bad.is_empty(), format!("refused behind the terminal with --foreground block; {ran} step(s) done in front with --foreground allow, each handing the front back"), bad.join("; "))
        .with("blocked", blocked.text).with("steps", Value::Object(done_steps)).with("point", json!([px, py])))
}
