//! R1.2: the yield-to-human rule against a real typist. The person types in this terminal for a few seconds while the check
//! tries to type into the scratch document every 300 ms: those tries must come back `user_active` (nothing sent). Once the
//! person stops, typing goes through again.
use super::{area, doc_text, done, Step};
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::json;
use std::time::{Duration, Instant};

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

/// What the tries came to: `H` held back (user_active), `T` typed, `E` another error.
pub fn tally(marks: &str) -> (usize, usize, usize) {
    (marks.matches('H').count(), marks.matches('T').count(), marks.matches('E').count())
}

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let token = ctx.scratch()?.token.clone();
    let id = area(ctx)?;
    let f = ctx.tool("perform", json!({"app": APP, "id": id, "verb": "focus"}));
    if f.error { return Ok(Verdict::fail(format!("cannot focus the scratch document: {}", f.text))); }
    ctx.svc.tell("\nR1.2 yield to a person: after you answer y, TYPE LETTERS CONTINUOUSLY in this terminal for about 6 seconds, until it says STOP.\n\
                  Meanwhile the kit tries to type `y` into its scratch document every 300 ms; each try must be held back.");
    if !ctx.svc.ask("Ready to type? [y/N] ") { return Ok(Verdict::skip("you chose not to run it")); }
    let mut marks = String::new();
    let t = Instant::now();
    // a second to start typing
    ctx.svc.sleep(Duration::from_millis(1000));
    while t.elapsed() < Duration::from_secs(7) {
        let r = ctx.tool("type_text", json!({"app": APP, "text": "y"}));
        marks.push(if r.says("user_active") { 'H' } else if r.error { 'E' } else { 'T' });
        ctx.svc.sleep(Duration::from_millis(300));
    }
    ctx.svc.tell("STOP typing now.");
    let _ = ctx.svc.ask("Press Enter once you have stopped (what you typed is thrown away). ");
    ctx.svc.sleep(Duration::from_millis(2000));
    let after_marker = format!("AFTER-{token}");
    let after = ctx.tool("type_text", json!({"app": APP, "text": format!(" {after_marker}")}));
    let text = doc_text(ctx)?;
    let (held, typed, errs) = tally(&marks);
    let ok = held >= 3 && !after.error && text.contains(&after_marker);
    Ok(Verdict::check(ok, format!("{held} tries held back while you typed ({typed} went through before or after you typed), and typing went on after"),
        format!("held {held}, typed {typed}, other errors {errs}; after you stopped: {}", super::screen::first_line(&after.text)))
        .with("tries", marks).with("after", after.text))
}
