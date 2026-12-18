//! `deskhand eval` and `deskhand replay` (R7.2).
use crate::args::{Cli, Command};
use crate::exec::engine_for;
use deskhand_core::FakePlatform;
use deskhand_eval::{render, run_suite, tasks};
use deskhand_rpc::Client;
use deskhand_trace::{render_html_with_replay, replay_trace, ReplayOptions, Trace, ViewOptions, REPORT_FORMAT, REPORT_VERSION};
use std::path::Path;

pub fn run_eval(cli: &Cli) -> Result<(), String> {
    let report = run_suite();
    if let Some(dir) = &cli.traces {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {dir}: {e}"))?;
        for r in &report.results {
            if let Some(t) = &r.trace {
                let name = format!("{}.{}.jsonl", r.agent, r.task.replace('@', "-"));
                t.write_private(&Path::new(dir).join(name)).map_err(|e| format!("cannot write trace: {e}"))?;
            }
        }
    }
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
    } else {
        print!("{}", render(&report));
    }
    if report.summaries.iter().any(|s| !s.all_replays_identical) {
        return Err("some runs did not replay identically".into());
    }
    Ok(())
}

/// `deskhand replay <trace>`: run a recorded trace again through the engine, with every gate it has (policy,
/// the risky-action gate, budgets, the taint guard, the user stop, secret bindings), under the flags of THIS
/// command and not those of the run that recorded it. Prints a summary, or the JSON report with `--json`.
/// Returns the exit code: 0 ok, 1 diverged, 2 refused, 3 error.
pub fn run_replay(cli: &Cli) -> u8 {
    match replay_inner(cli) {
        Ok(code) => code,
        Err(e) => {
            if cli.json {
                println!("{}", serde_json::json!({"format": REPORT_FORMAT, "version": REPORT_VERSION, "verdict": "error", "exit_code": 3, "error": e}));
            }
            eprintln!("error: {e}");
            3
        }
    }
}

fn replay_inner(cli: &Cli) -> Result<u8, String> {
    let Command::Replay { file } = &cli.command else { return Err("not a replay command".into()) };
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let trace = Trace::from_jsonl(&text)?;
    let opts = ReplayOptions { dry_run: cli.dry_run, verify: cli.verify, stop_on_diverge: cli.stop_on_diverge, speed: cli.speed.map_or(1.0, |s| s.0) };
    opts.validate()?;
    let report = if cli.remote() {
        // the daemon's gates, not ours: it owns the policy, the budgets, the taint guard and the secrets
        let mut client = Client::connect_named(&crate::socket_path(cli), "replay")
            .map_err(|code| format!("{code} (is `deskhand daemon` running at {}?)", crate::socket_path(cli).display()))?;
        replay_trace(&trace, &mut client, &opts)
    } else if trace.header.backend == "fake" || cli.fake {
        // a recording of the in-memory app starts from the scenario it names; anything else gets the plain fake
        let platform = match trace.header.scenario.as_deref() {
            None | Some("default") => FakePlatform::new("TextEdit"),
            Some(id) if trace.header.backend == "fake" => tasks().into_iter().find(|t| t.id == id).ok_or_else(|| format!("unknown scenario {id:?}"))?.platform(),
            Some(_) => FakePlatform::new("TextEdit"),
        };
        replay_trace(&trace, &mut engine_for(platform, cli), &opts)
    } else {
        replay_trace(&trace, &mut engine_for(crate::desktop(), cli), &opts)
    };
    if let Some(path) = &cli.html {
        let page = render_html_with_replay(&trace, &report, ViewOptions { include_text: false });
        std::fs::write(path, page).map_err(|e| format!("cannot write {path}: {e}"))?;
        eprintln!("{path}: replay laid over the trace (open as a local file)");
    }
    if cli.json {
        println!("{}", report.to_json());
    } else {
        print!("{file}: {}", report.render());
    }
    Ok(report.exit_code)
}
