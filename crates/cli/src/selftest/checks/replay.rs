//! R7.2: a session that edits the scratch document is recorded by the daemon (`--record`); `deskhand replay` of its trace,
//! first `--dry-run`, then live through the same daemon, must append the same text a second time.
use super::{area, doc_text, done, Step};
use crate::selftest::desk;
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::json;
use std::time::Duration;

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

/// The dry run, then the live replay, both through the private daemon (which applies its own policy: a client may not pass one).
pub fn argvs(trace: &str, sock: &str) -> [Vec<String>; 2] {
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    [v(&["deskhand", "replay", trace, "--dry-run", "--socket", sock]), v(&["deskhand", "replay", trace, "--socket", sock])]
}

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let s = ctx.scratch()?;
    let (token, traces) = (s.token.clone(), s.traces.clone());
    let marker = format!("REPLAY-{token}");
    {
        let mut src = ctx.svc.session("selftest-replay-source").map_err(Verdict::fail)?;
        let t = ctx.tool_on(&mut *src, "replay-source", "read_tree", json!({"app": APP})).text;
        let Some(id) = desk::in_window(&desk::lines(&t), &token, "TextArea").map(|l| l.id.clone()) else { return Ok(Verdict::fail("the source session cannot find the scratch document")) };
        let a = ctx.tool_on(&mut *src, "replay-source", "append_text", json!({"app": APP, "id": id, "text": format!(" {marker}")}));
        if a.error { return Ok(Verdict::fail(format!("the source session's append was refused: {}", a.text))); }
    } // the session closes here, and its trace with it
    ctx.svc.sleep(Duration::from_millis(800));
    let trace = std::fs::read_dir(&traces).map_err(|e| Verdict::fail(format!("cannot read the trace directory: {e}")))?
        .flatten().map(|e| e.path())
        .filter(|p| std::fs::read_to_string(p).is_ok_and(|t| t.contains(&marker)))
        .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    let Some(trace) = trace else { return Ok(Verdict::fail("no trace in the --record directory holds the source session's edit")) };
    let sock = ctx.svc.socket().to_string_lossy().into_owned();
    let file = trace.to_string_lossy().into_owned();
    let [dry, live] = argvs(&file, &sock);
    let dry = ctx.svc.run(&dry, Duration::from_secs(60));
    let live = ctx.svc.run(&live, Duration::from_secs(90));
    let _ = area(ctx)?;
    let text = doc_text(ctx)?;
    let n = text.matches(&marker).count();
    Ok(Verdict::check(dry.ok() && live.ok() && n == 2, "the dry run planned it, and the live replay appended the recorded text a second time",
        format!("dry run exit {:?}, live exit {:?} (1 diverged, 2 refused, 3 error), marker {} time(s) in the document", dry.status, live.status, n))
        .with("dry_run", dry.tail(2000)).with("live", live.tail(2000)))
}
