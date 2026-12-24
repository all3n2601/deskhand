use crate::args::{Cli, Command, Target};
use deskhand_core::{Action, Api, ElementId, Engine, ErrorCode, Policy};
use std::io::Write;

/// The engine every in-process command and the daemon use, with the flags applied.
pub fn engine_for<P: deskhand_core::Platform>(platform: P, cli: &Cli) -> Engine<P> {
    let engine = engine_without_sign(platform, cli);
    #[cfg(target_os = "macos")]
    if cli.shows_indicator() {
        // the pill and the agent's pointer: a helper process draws them, and is started at the first call about an app
        let sign = deskhand_platform_macos::indicator::Indicator::new();
        return engine.with_activity(Box::new(move |a| sign.report(a)));
    }
    engine
}

fn engine_without_sign<P: deskhand_core::Platform>(platform: P, cli: &Cli) -> Engine<P> {
    Engine::new(platform, policy_for(cli)).with_self_heal(cli.heals())
        .with_focus_settle(std::time::Duration::from_millis(cli.focus_settle_ms))
        .with_focus_restore(cli.restores())
        .with_clipboard(cli.clipboard)
        .with_risky(cli.risky)
        .with_foreground(cli.foreground)
        .with_approval_ttl(cli.approval_ttl_ms.unwrap_or(deskhand_core::DEFAULT_APPROVAL_TTL_MS))
        .with_budgets(cli.budgets)
        // taint guard and shadow policy (wave 2)
        .with_taint(cli.taint.clone())
        .with_shadow(cli.shadow.clone())
        // ---- r4.5 secrets: the keychain is the source only when no file was given, and only on macOS
        .with_secrets(deskhand_core::Secrets::configured(cli.secrets_file.as_deref(), cli.secret_binds.clone(), cfg!(target_os = "macos")))
        .with_policy_note(cli.policy_note()) // R4.1: what `doctor` says about the policy file
        .with_protected_files(cli.policy_file.as_deref()) // R4.1: the agent may not open the file its rules come from
        // nor deskhand's other own files: the secrets file, the audit log (its rotated files and lock too) and the recording folder
        .with_protected(deskhand_core::ProtectedKind::SecretsFile, cli.secrets_file.as_deref())
        .with_protected(deskhand_core::ProtectedKind::AuditLog, audit_log_for(cli).as_deref())
        .with_protected(deskhand_core::ProtectedKind::RecordDir, cli.record.as_deref())
}

/// The audit log the daemon writes: `--audit`, else the default place (what `main::audit_path` opens).
fn audit_log_for(cli: &Cli) -> Option<String> {
    cli.audit.clone().or_else(|| deskhand_rpc::default_audit_path().map(|p| p.display().to_string()))
}

/// The engine `deskhand policy explain` asks: the same policy, clipboard, risky and foreground settings as `mcp` and `daemon`.
pub fn engine_for_explain<P: deskhand_core::Platform>(platform: P, cli: &Cli) -> Engine<P> {
    Engine::new(platform, policy_for(cli)).with_clipboard(cli.clipboard).with_risky(cli.risky).with_foreground(cli.foreground)
}

pub fn policy_for(cli: &Cli) -> Policy {
    Policy::new(cli.allow.clone(), cli.deny.clone()).with_ask(cli.ask.clone()).with_capabilities(cli.capabilities.clone())
}

/// A failed write (e.g. closed pipe) has no better code than "cannot do that".
fn io_err(_: std::io::Error) -> ErrorCode { ErrorCode::Unsupported }

/// Runs one command, writing results to `out` and counters to `err`.
pub fn run<A: Api>(
    api: &mut A,
    cli: &Cli,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), ErrorCode> {
    match &cli.command {
        Command::Daemon | Command::Audit | Command::AuditExport | Command::Top | Command::Eval | Command::Leaderboard(_) | Command::Mcp | Command::Plugin { .. } | Command::Browser { .. } | Command::Replay { .. } | Command::Recipe(_) | Command::Schedule(_) | Command::Trigger(_) | Command::Scheduler | Command::Record | Command::View { .. } | Command::Watch { .. } | Command::Approvals { .. } | Command::Leases { .. } | Command::Policy { .. } => return Err(ErrorCode::InvalidInput), // handled in main
        Command::Help => {
            writeln!(out, "{}", crate::args::USAGE).map_err(io_err)?;
        }
        Command::Resume => {
            api.resume()?;
            writeln!(out, "resumed: actions are accepted again").map_err(io_err)?;
        }
        Command::Doctor { fix } => {
            let checks = api.diagnostics()?;
            let mut all_ok = true;
            for c in &checks {
                all_ok &= c.ok;
                writeln!(out, "{}", c.line()).map_err(io_err)?;
            }
            if *fix {
                crate::fix::run_fix(&checks, out, &mut crate::fix::open_url);
            }
            if !all_ok {
                return Err(ErrorCode::PermissionDenied);
            }
        }
        Command::Tree { app } => {
            // closed menus and lines that say nothing are most of a typical tree; `--full` keeps them all.
            // Ids are the same either way.
            let tree = api.tree_view(app, cli.full)?;
            let text = if cli.full { tree.render() } else { tree.render_view() };
            let json = serde_json::to_string(&tree).unwrap_or_default();
            if cli.json {
                writeln!(out, "{json}").map_err(io_err)?;
            } else {
                write!(out, "{text}").map_err(io_err)?;
            }
            if cli.metrics {
                // Feeds the wire-format decision in PLAN.md (text vs JSON bytes per read).
                writeln!(err, "tree: {} nodes, text {} bytes, json {} bytes", tree.count(), text.len(), json.len())
                    .map_err(io_err)?;
            }
        }
        Command::Press { app, id } => {
            let o = api.act(app, &Action::Click(ElementId(id.clone())))?;
            writeln!(out, "{}", render_outcome(&o, cli.json)).map_err(io_err)?;
        }
        Command::Append { app, target, text } => {
            let id = match target {
                Target::Id(id) => id.clone(),
                Target::Role(role) => {
                    let tree = api.tree_view(app, false)?; // a role is never a menu item here, so closed menus need not be read
                    tree.find_first_role(role).ok_or(ErrorCode::NotFound)?.id.clone()
                }
            };
            let o = api.act(app, &Action::AppendText(ElementId(id), text.clone()))?;
            writeln!(out, "{}", render_outcome(&o, cli.json)).map_err(io_err)?;
        }
    }
    if cli.metrics {
        let m = serde_json::to_string(&api.metrics()?).unwrap_or_default();
        writeln!(err, "metrics: {m}").map_err(io_err)?;
    }
    Ok(())
}

fn render_outcome(o: &deskhand_core::Outcome, json: bool) -> String {
    if json {
        return serde_json::to_string(o).unwrap_or_default();
    }
    let mut s = format!("{} ({} ms", o.summary, o.elapsed_ms);
    s.push_str(if o.verified { ", verified" } else { ", NOT verified" });
    if o.focus_stolen {
        s.push_str(", FOCUS STOLEN");
    }
    s.push(')');
    if let (Some(b), Some(a)) = (&o.before, &o.after) {
        s.push_str(&format!("\n  before: {}\n  after:  {}", deskhand_core::quote(b), deskhand_core::quote(a)));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::parse;
    use deskhand_core::FakePlatform;

    fn run_cmd(line: &str) -> (Result<(), ErrorCode>, String, String) {
        let cli = parse(&line.split_whitespace().map(String::from).collect::<Vec<_>>()).unwrap();
        let mut e = Engine::new(FakePlatform::new("TextEdit"), policy_for(&cli));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let r = run(&mut e, &cli, &mut out, &mut err);
        (r, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn tree_prints_nodes_and_stats() {
        let (r, out, err) = run_cmd("tree TextEdit --metrics");
        assert!(r.is_ok());
        assert!(out.contains("[0.1] AXTextArea"));
        assert!(err.contains("4 nodes") && err.contains("json"));
    }

    #[test]
    fn tree_json_is_valid_json() {
        let (_, out, _) = run_cmd("tree TextEdit --json");
        let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(v["role"], "AXApplication");
    }

    #[test]
    fn append_by_role_finds_the_text_area() {
        let (r, out, _) = run_cmd("append TextEdit --role AXTextArea hello");
        assert!(r.is_ok());
        assert!(out.contains("verified") && out.contains("\"hello\""));
    }

    #[test]
    fn missing_role_is_not_found() {
        let (r, _, _) = run_cmd("append TextEdit --role AXSlider hi");
        assert_eq!(r.unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn deny_flag_blocks() {
        let (r, _, _) = run_cmd("tree TextEdit --deny TextEdit");
        assert_eq!(r.unwrap_err(), ErrorCode::PolicyBlocked);
    }

    #[test]
    fn press_reports_not_verified() {
        let (r, out, _) = run_cmd("press TextEdit 0.0");
        assert!(r.is_ok());
        assert!(out.contains("NOT verified"));
    }

    #[test]
    fn doctor_runs() {
        let (r, out, _) = run_cmd("doctor");
        assert!(r.is_ok());
        assert!(out.contains("[ok]"));
    }

    #[test]
    fn doctor_fix_on_a_healthy_backend_opens_nothing() {
        // the fake backend passes every check, so `--fix` has nothing to open (and so spawns nothing here)
        let (r, out, _) = run_cmd("doctor --fix");
        assert!(r.is_ok());
        assert!(out.contains("nothing to fix"), "{out}");
    }
}
