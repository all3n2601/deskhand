//! S6: focus steals over the whole sitting. The private daemon (`--foreground block`) must count none this sitting (each
//! sitting's count is kept in `runs.jsonl`); the `--foreground allow` daemon, when it ran, may count at most the foreground steps
//! you said yes to. The kit's own reads of the front app before and after every check are the second witness (a check whose
//! front changed has already failed and stopped the sitting).
use crate::selftest::model::Verdict;
use crate::selftest::Ctx;
use serde_json::{json, Value};

pub fn run(ctx: &mut Ctx) -> Verdict {
    let m: Value = serde_json::from_str(&ctx.tool("metrics", json!({})).text).unwrap_or(Value::Null);
    if m.is_null() { return Verdict::fail("cannot read the private daemon's metrics"); }
    let steals = |m: &Value| m["focus_steals"].as_u64().unwrap_or(0) + m["late_focus_steals"].as_u64().unwrap_or(0);
    let main = steals(&m);
    let (fg, fg_metrics) = if ctx.svc.foreground_running() {
        match ctx.svc.foreground_session("selftest-focus") {
            Ok(mut d) => {
                let fm: Value = serde_json::from_str(&ctx.tool_on(&mut *d, "foreground", "metrics", json!({})).text).unwrap_or(Value::Null);
                (Some(steals(&fm)), fm)
            }
            Err(_) => (None, Value::Null),
        }
    } else { (None, Value::Null) };
    let approved = ctx.fg_total_before;
    let ok = main == 0 && fg.is_none_or(|n| n <= approved as u64);
    Verdict::check(ok,
        format!("no focus steals on the private daemon{}", fg.map(|n| format!("; {n} on the foreground daemon for {approved} step(s) you said yes to")).unwrap_or_default()),
        format!("focus steals: private daemon {main} (must be 0){}", fg.map(|n| format!(", foreground daemon {n} for {approved} approved step(s)")).unwrap_or_default()))
        .with("main_focus_steals", main).with("foreground_focus_steals", json!(fg)).with("foreground_steps_approved", approved)
        .with("main_metrics", m).with("foreground_metrics", fg_metrics)
}
