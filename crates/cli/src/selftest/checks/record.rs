//! R7.9: `deskhand record` on TextEdit, through the private daemon, while the check edits the scratch document; the draft it
//! writes must exist, name TextEdit, not hold the typed text, and pass `deskhand recipe validate`. Whether the edits became a
//! `set_value` step, and how many dropped-event lines the header has, are kept as evidence only.
use super::{append, area, done, Step};
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::json;
use std::time::Duration;

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

pub fn argv(out: &str, sock: &str) -> Vec<String> {
    ["deskhand", "record", "--app", APP, "--out", out, "--duration", "8", "--socket", sock].iter().map(|s| s.to_string()).collect()
}

pub fn validate_argv(out: &str) -> Vec<String> { vec!["deskhand".into(), "recipe".into(), "validate".into(), out.into()] }

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let s = ctx.scratch()?;
    let token = s.token.clone();
    let out = s.dir.join(format!("draft-{token}.toml")).to_string_lossy().into_owned();
    let sock = ctx.svc.socket().to_string_lossy().into_owned();
    let argv = argv(&out, &sock);
    let h = ctx.svc.spawn(&argv).map_err(Verdict::fail)?;
    ctx.svc.sleep(Duration::from_millis(2000));
    let id = area(ctx)?;
    let secret_ish = format!(" RECORDED-{token}");
    let a = append(ctx, &id, &secret_ish);
    let b = ctx.tool("set_value", json!({"app": APP, "id": id, "text": format!("{}\nset by the record check {token}\n", crate::selftest::services::doc_seed(&token).trim_end())}));
    let done_rec = ctx.svc.wait(h, Duration::from_secs(30));
    let draft = std::fs::read_to_string(&out).unwrap_or_default();
    if !done_rec.ok() || draft.is_empty() {
        return Ok(Verdict::fail(format!("record did not write a draft (exit {:?})", done_rec.status)).with("record_output", done_rec.tail(2000)));
    }
    let val = ctx.svc.run(&validate_argv(&out), Duration::from_secs(20));
    let ok = val.ok() && draft.contains(APP) && !draft.contains(secret_ish.trim());
    Ok(Verdict::check(ok, "the draft was written, names TextEdit, holds none of the typed text, and validates",
        format!("validate exit {:?}; names TextEdit {}; typed text kept out {}", val.status, draft.contains(APP), !draft.contains(secret_ish.trim())))
        .with("draft", draft.chars().take(3000).collect::<String>()).with("edits_ok", !a.error && !b.error)
        .with("record_output", done_rec.tail(1500)).with("validate_output", val.tail(1500))
        // evidence for how a real app's events map (never a pass condition: nobody has seen TextEdit's stream yet)
        .with("set_value_step", draft.contains("tool = \"set_value\"")).with("dropped_lines", draft.lines().filter(|l| l.starts_with("# - ")).count()))
}
