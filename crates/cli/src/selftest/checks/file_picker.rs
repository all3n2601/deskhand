//! R3.10: TextEdit's Open panel (File > Open…), found with file_picker_state, and a file from the scratch folder chosen with
//! file_picker_choose (the daemon allows uploads from the scratch folder only). The Finder window on the scratch folder is
//! read first, as the place the file comes from. A panel left open is cancelled. Skipped when the panel, or choosing a file it
//! does not already show (Go to Folder takes the keyboard), needs TextEdit in front,
//! or when TextEdit's windows are on another Space than the app in front (accessibility does not show the panel there).
use super::{done, Step};
use crate::selftest::desk::windows;
use crate::selftest::model::Verdict;
use crate::selftest::services::CleanupStep;
use crate::selftest::{Ctx, APP};
use serde_json::json;
use std::time::Duration;

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

pub fn picker_id(text: &str) -> Option<String> {
    let at = text.find("picker_id=")? + "picker_id=".len();
    let id: String = text[at..].chars().take_while(|c| !c.is_whitespace() && *c != ',').collect();
    (!id.is_empty()).then_some(id)
}

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let s = ctx.scratch()?;
    let (token, pick) = (s.token.clone(), s.pick.to_string_lossy().into_owned());
    let pick_name = s.pick.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let finder = ctx.tool("read_tree", json!({"app": "Finder", "query": pick_name}));
    let menu = ctx.tool("menu_action", json!({"app": APP, "path": ["File", "Open…"]}));
    if menu.error {
        return Ok(Verdict::fail(format!("File > Open… was refused: {}", super::screen::first_line(&menu.text))));
    }
    let mut state = ctx.tool("file_picker_state", json!({"app": APP}));
    for _ in 0..10 {
        if !state.error { break; }
        ctx.svc.sleep(Duration::from_millis(500));
        state = ctx.tool("file_picker_state", json!({"app": APP}));
    }
    if state.says("foreground_required") {
        return Ok(Verdict::skip("the Open panel needs TextEdit in front on this machine (foreground_required)").with("state", state.text));
    }
    let Some(id) = picker_id(&state.text) else {
        if ctx.off_space() {
            return Ok(Verdict::skip(format!("no Open panel was seen after File > Open…: {}", crate::selftest::OFF_SPACE)).with("state", state.text));
        }
        return Ok(Verdict::fail(format!("no Open panel was found after File > Open…: {}", super::screen::first_line(&state.text))).with("state", state.text));
    };
    ctx.svc.on_cleanup(CleanupStep::CloseWindow { app: APP.into(), title_has: format!("pick-me-{token}") });
    let chose = ctx.tool("file_picker_choose", json!({"app": APP, "picker_id": id, "path": pick, "timeout_seconds": 10}));
    if chose.error {
        let again = ctx.tool("file_picker_state", json!({"app": APP}));
        if let Some(id) = picker_id(&again.text) { ctx.tool("file_picker_choose", json!({"app": APP, "picker_id": id, "action": "cancel"})); }
        if chose.says("foreground_required") {
            // the panel did not show the file and has no path field open: Go to Folder needs the keyboard, so the panel in front
            return Ok(Verdict::skip(format!("the panel was found, but choosing a file it does not show needs it in front: {}", super::screen::first_line(&chose.text)))
                .with("state", state.text).with("choose", chose.text));
        }
        return Ok(Verdict::fail(format!("file_picker_choose: {}", super::screen::first_line(&chose.text))).with("state", state.text));
    }
    let mut opened = false;
    for _ in 0..10 {
        opened = windows(&ctx.tool("list_windows", json!({"app": APP})).text).iter().any(|w| w.title.contains(&pick_name));
        if opened { break; }
        ctx.svc.sleep(Duration::from_millis(500));
    }
    Ok(Verdict::check(opened, "the panel was found, the scratch file chosen, and TextEdit opened it", "the panel closed but TextEdit shows no window for the chosen file")
        .with("finder_sees_file", !finder.error && finder.text.contains(&pick_name)).with("state", state.text).with("choose", chose.text))
}
