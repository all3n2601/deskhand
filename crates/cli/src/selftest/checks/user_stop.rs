//! R4.3: the person presses Escape twice; the next action is refused as `stopped`, `metrics` counts the stop, the person's
//! `resume` lets actions through again. Every deskhand daemon watches the Escape key itself: if yours runs too (default socket),
//! it stops as well, and the kit says so before you press anything and reminds you at the end (`deskhand resume --daemon`).
use super::{append, area, done, Step};
use crate::selftest::model::Verdict;
use crate::selftest::Ctx;
use serde_json::{json, Value};

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let token = ctx.scratch()?.token.clone();
    let id = area(ctx)?;
    if let Some(real) = ctx.svc.real_daemon() {
        ctx.svc.tell(&format!("\nNOTE: your own daemon runs at {}. It watches Escape too, so the two Escapes stop it as well, until you run \
            `deskhand resume --daemon` (the kit reminds you at the end). Say no below to leave it alone.", real.display()));
    }
    ctx.svc.tell("\nR4.3 user stop: press Escape TWICE, quickly (both within half a second), then press Enter.");
    if !ctx.svc.ask("Type y and Enter to start, then do the two Escapes and Enter: [y/N] ") { return Ok(Verdict::skip("you chose not to run it")); }
    let _ = ctx.svc.ask("Now: Escape, Escape, then Enter. ");
    let stopped = append(ctx, &id, &format!(" SHOULD-NOT-LAND-{token}"));
    let m: Value = serde_json::from_str(&ctx.tool("metrics", json!({})).text).unwrap_or(Value::Null);
    let stops = m["user_stops"].as_u64().unwrap_or(0);
    let resumed = ctx.svc.resume();
    let again = append(ctx, &id, &format!(" RESUMED-{token}"));
    let text = ctx.doc_text().unwrap_or_default();
    let ok = stopped.says("stopped") && stops >= 1 && resumed.is_ok() && !again.error && !text.contains("SHOULD-NOT-LAND") && text.contains("RESUMED");
    Ok(Verdict::check(ok, "the action after Escape twice was refused as stopped, metrics counted it, and after resume the next one went through",
        format!("after the Escapes: {}; user_stops {stops}; resume {:?}; next action error {}", super::screen::first_line(&stopped.text), resumed, again.error))
        .with("user_stops", stops))
}
