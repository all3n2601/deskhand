//! R3.4: run_steps with `rollback`: an append, then a press of an element that is not there. The batch stops at the press and
//! puts the append back through undo history.
use super::{area, doc_text, done, Step};
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::json;

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let token = ctx.scratch()?.token.clone();
    let marker = format!(" ROLLBACK-{token}");
    let id = area(ctx)?;
    let r = ctx.tool("run_steps", json!({"app": APP, "rollback": true, "steps": [
        {"tool": "append_text", "id": id, "text": marker},
        {"tool": "press", "id": "0.99.99"}
    ]}));
    let after = doc_text(ctx)?;
    let rolled = !after.contains(marker.trim());
    Ok(Verdict::check(r.error && rolled && after.contains(&token),
        "the batch stopped at the missing element and the append was put back",
        if !r.error { "the batch did not stop (the missing element was found?)".to_string() } else { format!("the append is still in the document: {}", super::screen::first_line(&r.text)) })
        .with("run_steps_answer", r.text).with("text_after", after))
}
