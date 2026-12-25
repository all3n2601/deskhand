//! The checks, one small module each, in the order a sitting runs them: reads first, then edits of the scratch document,
//! then a second window and what needs it, then the subcommands, then the ones that need the person, then the foreground
//! steps, then the browser, and last the run-wide focus-steal count.
use super::model::{Check, Needs, Verdict};
use super::{Ctx, APP};
use serde_json::json;

mod browser;
mod file_picker;
mod focus;
mod leases;
mod menus;
mod pointer;
mod record;
mod replay;
mod rollback;
mod screen;
mod secret;
mod top;
mod undo;
mod user_stop;
mod yield_human;

pub const FOCUS_ID: &str = "s6-focus-steals";
/// The Escape-twice check: your own daemon, if it runs, sees the Escapes too.
pub const USER_STOP_ID: &str = "r4.3-user-stop";

#[cfg(test)]
pub use file_picker::picker_id;
#[cfg(test)]
pub use menus::new_window;
#[cfg(test)]
pub use yield_human::tally;
#[cfg(test)]
pub use pointer::{probe_args, step_args, STEPS as POINTER_STEPS};
#[cfg(test)]
pub use rollback::judge as rollback_judge;
#[cfg(test)]
pub use focus::steals as focus_steals;
#[cfg(test)]
pub use leases::{judge as leases_judge, lease_args};
#[cfg(all(test, target_os = "macos"))]
pub use secret::FIELD_SCRIPT;

/// Every `deskhand` command line a check runs, so a test can hold each to the real argument parser.
#[cfg(test)]
pub fn subcommand_argvs(sock: &str, file: &str) -> Vec<Vec<String>> {
    let mut v = vec![record::argv(file, sock), record::validate_argv(file), leases::list_argv(sock)];
    v.extend(replay::argvs(file, sock));
    v.extend(top::argvs(sock));
    v
}

/// Every script the browser checks run, in the order a sitting runs them.
#[cfg(test)]
pub fn browser_scripts() -> &'static [&'static str] { &browser::SCRIPTS }

const DESK: Needs = Needs { foreground: false, person: false, tool: None, browser: false, desktop: true, always: false };
const BROWSER: Needs = Needs { foreground: false, person: false, tool: None, browser: true, desktop: false, always: false };

pub fn registry() -> Vec<Check> {
    vec![
        Check { id: "r2.5-r2.6-screen", rows: &["R2.5", "R2.6"], title: "screenshot, zoom and ocr of the scratch window", needs: Needs { tool: Some("zoom"), ..DESK }, run: screen::run },
        Check { id: "r3.8-undo", rows: &["R3.8"], title: "undo puts back an edit of the scratch document", needs: Needs { tool: Some("undo"), ..DESK }, run: undo::run },
        Check { id: "r3.4-rollback", rows: &["R3.4"], title: "run_steps with rollback puts back its edit when a later step fails", needs: Needs { tool: Some("run_steps"), ..DESK }, run: rollback::run },
        Check { id: "r4.5-type-secret", rows: &["R4.5"], title: "type_secret into the kit's own scratch secure field (osascript, never activated)", needs: Needs { tool: Some("type_secret"), ..DESK }, run: secret::run },
        Check { id: "r1.6-menus", rows: &["R1.6"], title: "menu_list and menu_action (File > New) in the background", needs: Needs { tool: Some("menu_action"), ..DESK }, run: menus::run },
        Check { id: "r7.6-window-leases", rows: &["R7.6"], title: "two sessions hold two TextEdit windows, and each is kept out of the other's", needs: DESK, run: leases::run },
        Check { id: "r3.10-file-picker", rows: &["R3.10"], title: "file_picker_state and file_picker_choose on TextEdit's Open panel, a file from the scratch folder", needs: Needs { tool: Some("file_picker_choose"), ..DESK }, run: file_picker::run },
        Check { id: "r7.9-record", rows: &["R7.9"], title: "deskhand record writes a draft recipe of edits to the scratch document, and it validates", needs: DESK, run: record::run },
        Check { id: "r7.2-replay", rows: &["R7.2"], title: "deskhand replay of a recorded scratch session (dry run, then live through the daemon)", needs: DESK, run: replay::run },
        Check { id: "r7.8-top", rows: &["R7.8"], title: "deskhand top --once against the running daemon", needs: DESK, run: top::run },
        Check { id: "r1.2-yield", rows: &["R1.2"], title: "typing is held back while you type, and goes on after", needs: Needs { person: true, tool: Some("type_text"), ..DESK }, run: yield_human::run },
        Check { id: USER_STOP_ID, rows: &["R4.3"], title: "Escape twice stops the session; resume lets it act again", needs: Needs { person: true, ..DESK }, run: user_stop::run },
        Check { id: "r1.3-pointer", rows: &["R1.3"], title: "click_at, hover, drag and scroll: refused behind, and with --foreground allow done in front then handed back", needs: Needs { foreground: true, tool: Some("click_at"), ..DESK }, run: pointer::run },
        Check { id: "r6.8-keys", rows: &["R6.8"], title: "real keys, masked and date inputs: extension/test/run.mjs and background.mjs (headless Chromium)", needs: BROWSER, run: browser::keys },
        Check { id: "r6.11-captcha", rows: &["R6.11"], title: "CAPTCHA and bot-wall fixtures: extension/test/captcha.mjs (headless Chromium)", needs: BROWSER, run: browser::captcha },
        Check { id: "r6.10-stable-ids", rows: &["R6.10"], title: "stable ids on a multi-step form: extension/test/stable-ids.mjs (Chrome for Testing, throwaway profile)", needs: BROWSER, run: browser::stable_ids },
        Check { id: "r4.4-r4.5-browser-gates", rows: &["R4.4", "R4.5"], title: "risky gate on a Send button, and type_secret refused in a page: extension/test/gates-live.mjs", needs: BROWSER, run: browser::gates },
        Check { id: FOCUS_ID, rows: &["S6"], title: "focus steals over the whole sitting: none but the foreground steps you said yes to", needs: Needs { always: true, ..DESK }, run: focus::run },
    ]
}

/// `Ok` carries on, `Err` is the verdict to answer with now: lets a check use `?`.
type Step<T> = Result<T, Verdict>;

fn done(r: Step<Verdict>) -> Verdict { r.unwrap_or_else(|v| v) }

/// The scratch document's text area id, or the verdict that there is none.
fn area(ctx: &mut Ctx) -> Step<String> {
    ctx.doc_area().map(|l| l.id).ok_or_else(|| Verdict::fail("cannot find the scratch document's text area in a read of TextEdit"))
}

fn doc_text(ctx: &mut Ctx) -> Step<String> {
    ctx.doc_text().ok_or_else(|| Verdict::fail("cannot read the scratch document's text"))
}

/// Append to the scratch document by its text area's id.
fn append(ctx: &mut Ctx, id: &str, text: &str) -> super::desk::Reply {
    ctx.tool("append_text", json!({"app": APP, "id": id, "text": text}))
}
