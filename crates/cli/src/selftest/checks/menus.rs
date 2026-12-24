//! R1.6: the menu tools on TextEdit in the background: the menu bar, the File menu, and File > New, which opens a second
//! (untitled, empty) window. That window stays for the window-lease check and goes when TextEdit quits at the end.
use super::{done, Step};
use crate::selftest::desk::windows;
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::json;
use std::time::Duration;

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    ctx.scratch()?;
    let bar = ctx.tool("menu_list", json!({"app": APP}));
    let file = ctx.tool("menu_list", json!({"app": APP, "path": ["File"]}));
    if bar.error || !bar.text.contains("File") || !bar.text.contains("Edit") {
        return Ok(Verdict::fail(format!("menu_list of the menu bar: {}", super::screen::first_line(&bar.text))).with("menu_bar", bar.text));
    }
    if file.error || !file.text.contains("New") {
        return Ok(Verdict::fail(format!("menu_list of File has no New: {}", super::screen::first_line(&file.text))).with("file_menu", file.text));
    }
    let n0 = windows(&ctx.tool("list_windows", json!({"app": APP})).text).len();
    let act = ctx.tool("menu_action", json!({"app": APP, "path": ["File", "New"]}));
    let mut n1 = n0;
    for _ in 0..10 {
        n1 = windows(&ctx.tool("list_windows", json!({"app": APP})).text).len();
        if n1 > n0 { break; }
        ctx.svc.sleep(Duration::from_millis(500));
    }
    Ok(Verdict::check(!act.error && n1 > n0, "listed the menu bar and File, and File > New opened a window in the background",
        format!("File > New: {} ({} window(s) before, {} after; some apps act on a menu only in front)", super::screen::first_line(&act.text), n0, n1))
        .with("menu_bar", bar.text).with("file_menu", file.text).with("windows_before", n0).with("windows_after", n1))
}
