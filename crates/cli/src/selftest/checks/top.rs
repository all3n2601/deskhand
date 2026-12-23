//! R7.8: `deskhand top --once --json` against the private daemon (a real daemon on a real desktop, with this sitting's
//! actions behind it). Your own daemon on the default socket is never touched unless you pass `--include-real-daemon`; then
//! one frame is read from it too, read-only, as extra evidence (it does not decide the verdict).
use crate::selftest::model::Verdict;
use crate::selftest::Ctx;
use serde_json::Value;
use std::time::Duration;

/// One frame from the private daemon, and (only with `--include-real-daemon`) one from yours on the default socket.
pub fn argvs(sock: &str) -> [Vec<String>; 2] {
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    [v(&["deskhand", "top", "--once", "--json", "--socket", sock]), v(&["deskhand", "top", "--once", "--json", "--daemon"])]
}

pub fn run(ctx: &mut Ctx) -> Verdict {
    let sock = ctx.svc.socket().to_string_lossy().into_owned();
    let [mine, theirs] = argvs(&sock);
    let out = ctx.svc.run(&mine, Duration::from_secs(15));
    let v: Option<Value> = out.stdout.lines().find_map(|l| serde_json::from_str(l).ok());
    let own = if ctx.include_real_daemon {
        let o = ctx.svc.run(&theirs, Duration::from_secs(10));
        if o.ok() { o.stdout.trim().to_string() } else { format!("not reachable (exit {:?})", o.status) }
    } else {
        "not read (pass --include-real-daemon to read your own daemon too)".to_string()
    };
    let Some(v) = v else { return Verdict::fail(format!("top printed no JSON (exit {:?})", out.status)).with("output", out.tail(1500)) };
    let (sessions, actions) = (v["active_sessions"].as_u64().unwrap_or(0), v["actions"].as_u64().unwrap_or(0));
    Verdict::check(out.ok() && sessions >= 1 && actions > 0 && v.get("actions_per_minute").is_some(),
        format!("one frame with {sessions} session(s), {actions} action(s) and a rate"), format!("unexpected frame: {v}"))
        .with("frame", v).with("default_daemon", own)
}
