//! The browser checks: each runs a named script under `extension/test`, which starts its own private daemon and a throwaway,
//! headless Chrome for Testing (or Chromium) with its own profile, serves its fixture on 127.0.0.1, and cleans up after
//! itself. Exit 0 pass, 1 fail, 77 skipped. Never `firefox.mjs` (it starts the installed Zen), and never a glob of tests.
use crate::selftest::model::Verdict;
use crate::selftest::Ctx;
use std::time::Duration;

/// The scripts the kit may run, and nothing else.
pub const SCRIPTS: [&str; 5] = ["extension/test/run.mjs", "extension/test/background.mjs", "extension/test/captcha.mjs", "extension/test/stable-ids.mjs", "extension/test/gates-live.mjs"];

/// Run the named scripts in order; the verdict is the worst of them.
pub fn scripts(ctx: &mut Ctx, names: &[&str]) -> Verdict {
    let Some(repo) = ctx.svc.repo() else { return Verdict::skip("no repository to run extension/test from") };
    let mut ev = serde_json::Map::new();
    let (mut fail, mut skip) = (vec![], vec![]);
    for n in names {
        assert!(SCRIPTS.contains(n) && !n.contains("firefox"), "only the listed scripts may run");
        if !repo.join(n).is_file() { skip.push(format!("{n} is not in this checkout")); continue; }
        let out = ctx.svc.run(&["node".into(), n.to_string()], Duration::from_secs(300));
        ev.insert(n.to_string(), serde_json::json!({"exit": out.status, "timed_out": out.timed_out, "output": out.tail(3000)}));
        match out.status {
            Some(0) => {}
            Some(77) => skip.push(format!("{n} skipped itself: {}", out.stdout.lines().last().unwrap_or_default())),
            s => fail.push(format!("{n} exit {s:?}{}", if out.timed_out { " (timed out)" } else { "" })),
        }
    }
    let v = if !fail.is_empty() {
        Verdict::fail(fail.join("; "))
    } else if !skip.is_empty() {
        Verdict::skip(skip.join("; "))
    } else {
        Verdict::pass(format!("{} passed", names.join(", ")))
    };
    let mut v = v;
    v.evidence = ev;
    v
}

pub fn keys(ctx: &mut Ctx) -> Verdict { scripts(ctx, &["extension/test/run.mjs", "extension/test/background.mjs"]) }
pub fn captcha(ctx: &mut Ctx) -> Verdict { scripts(ctx, &["extension/test/captcha.mjs"]) }
pub fn stable_ids(ctx: &mut Ctx) -> Verdict { scripts(ctx, &["extension/test/stable-ids.mjs"]) }
pub fn gates(ctx: &mut Ctx) -> Verdict { scripts(ctx, &["extension/test/gates-live.mjs"]) }
