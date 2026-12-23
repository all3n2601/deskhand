//! R7.8: `deskhand top --once --json` against the private daemon (a real daemon on a real desktop, with this sitting's
//! actions behind it). If your own daemon runs on the default socket it is read too, read-only, as extra evidence.
use crate::selftest::model::Verdict;
use crate::selftest::Ctx;
use serde_json::Value;
use std::time::Duration;

pub fn run(ctx: &mut Ctx) -> Verdict {
    let sock = ctx.svc.socket().to_string_lossy().into_owned();
    let out = ctx.svc.run(&["deskhand".into(), "top".into(), "--once".into(), "--json".into(), "--socket".into(), sock], Duration::from_secs(15));
    let v: Option<Value> = out.stdout.lines().find_map(|l| serde_json::from_str(l).ok());
    let own = ctx.svc.run(&["deskhand".into(), "top".into(), "--once".into(), "--json".into(), "--daemon".into()], Duration::from_secs(10));
    let Some(v) = v else { return Verdict::fail(format!("top printed no JSON (exit {:?})", out.status)).with("output", out.tail(1500)) };
    let (sessions, actions) = (v["active_sessions"].as_u64().unwrap_or(0), v["actions"].as_u64().unwrap_or(0));
    Verdict::check(out.ok() && sessions >= 1 && actions > 0 && v.get("actions_per_minute").is_some(),
        format!("one frame with {sessions} session(s), {actions} action(s) and a rate"), format!("unexpected frame: {v}"))
        .with("frame", v).with("default_daemon", if own.ok() { own.stdout.trim().to_string() } else { format!("not reachable (exit {:?})", own.status) })
}
