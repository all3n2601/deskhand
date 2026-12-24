//! R3.8: an edit of the scratch document, then `undo`, and a read that shows it gone.
use super::{append, area, doc_text, done, Step};
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::json;

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let token = ctx.scratch()?.token.clone();
    let marker = format!(" UNDO-{token}");
    let id = area(ctx)?;
    let a = append(ctx, &id, &marker);
    if a.error { return Ok(Verdict::fail(format!("append_text was refused: {}", a.text))); }
    let before = doc_text(ctx)?;
    if !before.contains(marker.trim()) { return Ok(Verdict::fail("the appended text is not in the document").with("text", before)); }
    let u = ctx.tool("undo", json!({"app": APP}));
    let after = doc_text(ctx)?;
    Ok(Verdict::check(!u.error && !after.contains(marker.trim()) && after.contains(&token),
        "undo took the appended text out and left the rest", format!("undo: {}", u.text))
        .with("text_before_undo", before).with("text_after_undo", after))
}
