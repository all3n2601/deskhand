//! R1.6: the menu tools on TextEdit in the background: the menu bar, the File menu, and File > New, which opens a second
//! (untitled, empty) window. `menu_action` cannot read back what a menu choice did, so the check does: a window that was not
//! listed before is listed after. It then closes that window (it is empty: no question to save) and makes sure the scratch
//! document is listed again, so the checks after this one find TextEdit as setup left it.
use super::{done, Step};
use crate::selftest::desk::{windows, Win};
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::json;
use std::time::Duration;

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

/// The window in `after` that `before` did not have, with the id it has in `after`: one whose title was not listed before and is
/// listed once now. Windows are told apart by title because ids are positions, which a new window renumbers; a new window whose
/// title another window already had cannot be told from it, so none is named (and so none is closed).
pub fn new_window(before: &[Win], after: &[Win]) -> Option<Win> {
    let n = |ws: &[Win], t: &str| ws.iter().filter(|w| w.title == t).count();
    after.iter().find(|w| n(before, &w.title) == 0 && n(after, &w.title) == 1).cloned()
}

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
    let before = windows(&ctx.tool("list_windows", json!({"app": APP})).text);
    let act = ctx.tool("menu_action", json!({"app": APP, "path": ["File", "New"]}));
    let mut after = before.clone();
    let mut made = None;
    for _ in 0..10 {
        after = windows(&ctx.tool("list_windows", json!({"app": APP})).text);
        made = new_window(&before, &after);
        if made.is_some() { break; }
        ctx.svc.sleep(Duration::from_millis(500));
    }
    // put TextEdit back as it was: the new window closed, the scratch document listed
    let closed = made.as_ref().map(|w| ctx.tool("manage_window", json!({"app": APP, "id": w.id, "title": w.title, "op": "close"})));
    let doc_back = ctx.ensure_doc();
    let titles = |ws: &[Win]| ws.iter().map(|w| format!("{:?}", w.title)).collect::<Vec<_>>().join(", ");
    let mut put_back = vec![];
    match closed.as_ref() {
        Some(c) if c.error => put_back.push(format!("closing the new window failed: {}", super::screen::first_line(&c.text))),
        Some(_) => put_back.push("the new window was closed".to_string()),
        None => {}
    }
    put_back.push(if doc_back { "the scratch document is listed".into() } else { "the scratch document is NOT listed afterwards".to_string() });
    let put_back = put_back.join(", ");
    let ok = !act.error && made.is_some();
    Ok(Verdict::check(ok,
        format!("listed the menu bar and File; File > New opened {:?} in the background, read back by list_windows; {put_back}", made.as_ref().map(|w| w.title.as_str()).unwrap_or_default()),
        format!("File > New: {}; no new window was listed (windows before: [{}], after: [{}]; some apps act on a menu only in front); {put_back}",
            super::screen::first_line(&act.text), titles(&before), titles(&after)))
        .with("menu_bar", bar.text).with("file_menu", file.text).with("windows_before", before.len()).with("windows_after", after.len())
        .with("new_window", made.map(|w| w.title).unwrap_or_default()).with("menu_answer", act.text))
}
