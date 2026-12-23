//! R3.4: run_steps with `rollback`: an append, then a press of an element that is not there. Step 1 must run, the batch must
//! stop at step 2, the answer must say `rolled back: step 1 append_text`, and the append must be gone from the document.
use super::{area, doc_text, done, Step};
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::json;

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

/// What is wrong with the batch's answer and the document after it, or nothing.
pub fn judge(errored: bool, answer: &str, after: &str, marker: &str, token: &str) -> Vec<String> {
    let mut bad = vec![];
    if !errored { bad.push("the batch did not stop (the missing element was found?)".to_string()); }
    let step1 = answer.lines().any(|l| l.starts_with("1. append_text:") && !l.contains("FAILED"));
    if !step1 { bad.push("step 1 (the append) did not run, so there was nothing to roll back".into()); }
    if !answer.lines().any(|l| l.starts_with("2. press:") && l.contains("FAILED")) { bad.push("the batch did not stop at step 2 (the press)".into()); }
    if !answer.lines().any(|l| l.starts_with("rolled back:") && l.contains("step 1 append_text")) { bad.push("the answer does not say `rolled back: step 1 append_text`".into()); }
    if after.contains(marker.trim()) { bad.push("the append is still in the document".into()); }
    if !after.contains(token) { bad.push("the document lost its seed text".into()); }
    bad
}

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let token = ctx.scratch()?.token.clone();
    let marker = format!(" ROLLBACK-{token}");
    let id = area(ctx)?;
    let r = ctx.tool("run_steps", json!({"app": APP, "rollback": true, "steps": [
        {"tool": "append_text", "id": id, "text": marker},
        {"tool": "press", "id": "0.99.99"}
    ]}));
    let after = doc_text(ctx)?;
    let bad = judge(r.error, &r.text, &after, &marker, &token);
    Ok(Verdict::check(bad.is_empty(), "step 1 appended, the batch stopped at the missing element, and the answer and the document show the append rolled back", bad.join("; "))
        .with("run_steps_answer", r.text).with("text_after", after))
}
