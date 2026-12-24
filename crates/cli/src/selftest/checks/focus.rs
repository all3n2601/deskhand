//! S6: focus steals over the whole sitting. The private daemon (`--foreground block`) must count none this sitting (each
//! sitting's count is kept in `runs.jsonl`); the `--foreground allow` daemon, when it ran, may count at most the foreground steps
//! you said yes to. The kit's own reads of the front app before and after every check are the second witness (a check whose
//! front changed has already failed and stopped the sitting). Metrics that cannot be read, or that have no `focus_steals`, fail:
//! a count nobody could read is not a count of zero.
use crate::selftest::model::Verdict;
use crate::selftest::Ctx;
use serde_json::{json, Value};

/// The focus steals in a `metrics` answer: `focus_steals` plus `late_focus_steals` (0 when that one is absent), or why not.
pub fn steals(answer: &str, error: bool, which: &str) -> Result<u64, String> {
    if error { return Err(format!("the {which} daemon's metrics call failed: {}", answer.lines().next().unwrap_or(""))); }
    let m: Value = serde_json::from_str(answer).map_err(|_| format!("the {which} daemon's metrics are not JSON"))?;
    let n = m["focus_steals"].as_u64().ok_or(format!("the {which} daemon's metrics have no focus_steals count"))?;
    Ok(n + m["late_focus_steals"].as_u64().unwrap_or(0))
}

pub fn run(ctx: &mut Ctx) -> Verdict {
    let r = ctx.tool("metrics", json!({}));
    let main = match steals(&r.text, r.error, "private") {
        Ok(n) => n,
        Err(e) => return Verdict::fail(e).with("main_metrics", r.text),
    };
    let mut fg_answer = Value::Null;
    let fg = if ctx.svc.foreground_running() {
        let fr = match ctx.svc.foreground_session("selftest-focus") {
            Ok(mut d) => ctx.tool_on(&mut *d, "foreground", "metrics", json!({})),
            Err(e) => return Verdict::fail(format!("cannot reach the foreground daemon for its metrics: {e}")).with("main_focus_steals", main),
        };
        fg_answer = Value::String(fr.text.clone());
        match steals(&fr.text, fr.error, "foreground") {
            Ok(n) => Some(n),
            Err(e) => return Verdict::fail(e).with("main_focus_steals", main).with("foreground_metrics", fr.text),
        }
    } else { None };
    let approved = ctx.fg_total_before;
    let ok = main == 0 && fg.is_none_or(|n| n <= approved as u64);
    Verdict::check(ok,
        format!("no focus steals on the private daemon{}", fg.map(|n| format!("; {n} on the foreground daemon for {approved} step(s) you said yes to")).unwrap_or_default()),
        format!("focus steals: private daemon {main} (must be 0){}", fg.map(|n| format!(", foreground daemon {n} for {approved} approved step(s)")).unwrap_or_default()))
        .with("main_focus_steals", main).with("foreground_focus_steals", json!(fg)).with("foreground_steps_approved", approved)
        .with("main_metrics", serde_json::from_str::<Value>(&r.text).unwrap_or(Value::Null)).with("foreground_metrics", fg_answer)
}
