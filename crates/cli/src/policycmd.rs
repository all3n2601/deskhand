//! `deskhand policy explain <app|-> <capability|all>` and `deskhand policy check` (R4.1): how the policy that the same flags and
//! `--policy-file` would give `mcp` or `daemon` decides, offline. The decision is the engine's own (`Engine::explain`, the same
//! functions every call is judged with), on a platform that knows no app: an app's other names, which the desktop knows, are not
//! resolved here, and the note says so.
use crate::args::{Cli, PolicyOp};
use deskhand_core::{Action, Cap, Decision, ErrorCode, Node, Outcome, Platform, CAPS};
use std::io::Write;

/// A platform that answers nothing: no app's other names or own name are known, nothing can be read or done. The engine built on
/// it decides exactly as the running engine does for an app that goes by the one name given.
struct NoNames;

impl Platform for NoNames {
    fn tree(&self, _: &str) -> Result<Node, ErrorCode> { Err(ErrorCode::Unsupported) }
    fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { Err(ErrorCode::Unsupported) }
}

/// One capability's explanation, from the engine `mcp` or `daemon` would build from these flags.
fn explain_one(engine: &deskhand_core::Engine<NoNames>, app: Option<&str>, cap: Cap) -> (Decision, Vec<String>) {
    let e = engine.explain(app, cap);
    (e.decision, e.steps)
}

fn risky_word(r: deskhand_core::RiskyMode) -> &'static str {
    match r { deskhand_core::RiskyMode::Allow => "allow", deskhand_core::RiskyMode::Ask => "ask", deskhand_core::RiskyMode::Deny => "deny" }
}

fn source(cli: &Cli) -> String {
    match &cli.policy_file {
        Some(p) => format!("the flags and the policy file {} {} (version {})", deskhand_core::shown(p), cli.policy_hash.as_deref().unwrap_or("?"), cli.policy_version),
        None => "the flags alone (no --policy-file)".into(),
    }
}

pub fn run(cli: &Cli, op: &PolicyOp, out: &mut dyn Write) -> Result<(), String> {
    let w = |e: std::io::Error| e.to_string();
    match op {
        PolicyOp::Check => {
            if cli.json {
                let v = serde_json::json!({ "ok": true, "path": cli.policy_file, "hash": cli.policy_hash, "version": cli.policy_version,
                    "allow": cli.allow, "deny": cli.deny, "ask": { "apps": cli.ask.apps, "sites": cli.ask.sites, "actions": cli.ask.actions },
                    "risky": risky_word(cli.risky), "foreground": cli.foreground.as_str(), "capabilities": cli.capabilities.summary() });
                writeln!(out, "{v}").map_err(w)?;
            } else {
                writeln!(out, "ok: {} loads", source(cli)).map_err(w)?;
                writeln!(out, "  allow: {}", cli.allow.as_ref().map_or("(no allow-list: every app not denied)".to_string(), |a| a.join(", "))).map_err(w)?;
                writeln!(out, "  deny: {}", if cli.deny.is_empty() { "(none)".to_string() } else { cli.deny.join(", ") }).map_err(w)?;
                writeln!(out, "  ask: apps [{}] sites [{}] actions [{}]; risky {}; foreground {}", cli.ask.apps.join(", "), cli.ask.sites.join(", "), cli.ask.actions.join(", "), risky_word(cli.risky), cli.foreground).map_err(w)?;
                writeln!(out, "  capabilities: {}", cli.capabilities.summary()).map_err(w)?;
            }
            Ok(())
        }
        PolicyOp::Explain { app, cap } => {
            let caps: Vec<Cap> = cap.map_or_else(|| CAPS.to_vec(), |c| vec![c]);
            let engine = crate::exec::engine_for_explain(NoNames, cli);
            let who = app.as_deref().map_or("(no app)".to_string(), deskhand_core::shown);
            let note = "offline, the app's other names are not resolved: on the desktop a deny or ask entry also matches every other name the app goes by (stricter than this), and an allow entry also matches the app's own bundle name (it can allow what this denies). A running engine's refusal names the rule it used";
            if cli.json {
                let list: Vec<_> = caps.iter().map(|c| { let (d, steps) = explain_one(&engine, app.as_deref(), *c); serde_json::json!({ "app": app, "capability": c, "decision": d, "steps": steps }) }).collect();
                writeln!(out, "{}", serde_json::json!({ "source": source(cli), "explanations": list, "note": note })).map_err(w)?;
                return Ok(());
            }
            writeln!(out, "policy: {}", source(cli)).map_err(w)?;
            for c in caps {
                let (d, steps) = explain_one(&engine, app.as_deref(), c);
                writeln!(out, "{who} / {c}: {d}").map_err(w)?;
                for (i, s) in steps.iter().enumerate() { writeln!(out, "  {}. {s}", i + 1).map_err(w)?; }
            }
            writeln!(out, "note: {note}").map_err(w)?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, body: &str) -> String {
        let p = std::env::temp_dir().join(format!("deskhand-policycmd-{}-{name}.json", std::process::id()));
        std::fs::write(&p, body).unwrap();
        p.display().to_string()
    }

    fn run_str(args: &str) -> String {
        let argv: Vec<String> = args.split_whitespace().map(String::from).collect();
        let cli = crate::args::parse(&argv).unwrap();
        let crate::args::Command::Policy { op } = &cli.command else { panic!("not a policy command") };
        let mut out = vec![];
        run(&cli, op, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn explain_names_every_step_and_the_result() {
        let f = file("explain", r#"{"version":2,"deny":["Terminal"],"capabilities":{"input":"ask","apps":{"Mail":{"input":"deny"}}}}"#);
        let o = run_str(&format!("policy explain Mail input --policy-file {f}"));
        assert!(o.contains("Mail / input: deny") && o.contains("capabilities.apps[Mail].input = deny") && o.contains("sha256:") && o.contains("(version 2)"), "{o}");
        let o = run_str(&format!("policy explain Notes input --policy-file {f}"));
        assert!(o.contains("Notes / input: ask") && o.contains("capabilities.input = ask"), "{o}");
        assert!(o.contains("other names are not resolved"), "offline explain says it cannot resolve names: {o}");
        // an ask.actions entry of that capability asks, as the engine would (the engine's own code path)
        let g = file("explain-actions", r#"{"ask":{"actions":["type_text"]}}"#);
        let o = run_str(&format!("policy explain Notes input --policy-file {g}"));
        assert!(o.contains("Notes / input: ask") && o.contains("type_text"), "{o}");
        let o = run_str(&format!("policy explain Notes read --policy-file {g}"));
        assert!(o.contains("Notes / read: allow"), "{o}");
        let o = run_str(&format!("policy explain Terminal all --policy-file {f}"));
        assert_eq!(o.lines().filter(|l| l.starts_with("Terminal / ") && l.ends_with(": deny")).count(), 7, "a denied app is denied for every capability: {o}");
        // the clipboard: --clipboard off makes it deny whatever the policy says
        let o = run_str("policy explain - clipboard");
        assert!(o.contains("(no app) / clipboard: deny") && o.contains("--clipboard off"), "{o}");
        let o = run_str("policy explain - clipboard --clipboard both");
        assert!(o.contains("(no app) / clipboard: allow"), "{o}");
        let j: serde_json::Value = serde_json::from_str(&run_str(&format!("policy explain Mail input --policy-file {f} --json"))).unwrap();
        assert_eq!(j["explanations"][0]["decision"], "deny");
        assert_eq!(j["explanations"][0]["capability"], "input");
    }

    #[test]
    fn check_prints_the_rules_and_a_bad_file_stops_the_command() {
        let f = file("check", r#"{"version":2,"capabilities":{"screenshot":"ask"}}"#);
        let o = run_str(&format!("policy check --policy-file {f}"));
        assert!(o.starts_with("ok: ") && o.contains("screenshot=ask"), "{o}");
        let bad = file("check-bad", r#"{"capabilities":{"screenshot":"ask"}}"#);
        let argv: Vec<String> = format!("policy check --policy-file {bad}").split_whitespace().map(String::from).collect();
        assert!(crate::args::parse(&argv).unwrap_err().contains("version"));
        let argv: Vec<String> = "policy check".split_whitespace().map(String::from).collect();
        assert!(crate::args::parse(&argv).is_err(), "check needs a file");
        for bad in ["policy", "policy explain Mail", "policy explain Mail typing", "policy nope"] {
            let argv: Vec<String> = bad.split_whitespace().map(String::from).collect();
            assert!(crate::args::parse(&argv).is_err(), "{bad}");
        }
    }
}
