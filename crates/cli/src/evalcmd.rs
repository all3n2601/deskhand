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

/// Where a replay runs. The trace picks the app names and the steps, so it must never pick a less safe place
/// than the person asked for: its header `backend` only selects the in-memory app of a fake scenario.
#[derive(Debug, PartialEq, Eq)]
enum Backend {
    /// A running daemon, under its own policy and gates.
    Daemon,
    /// The in-memory app (the scenario of a fake trace, or the plain fake with `--fake`).
    Fake,
    /// This machine's real desktop, under this command's policy.
    Live,
}

/// Decide where to replay, before anything is constructed or read. Pure, so it can be tested with no platform.
/// The real desktop needs `--live` and an allow-list (`--dry-run` only reads, so it may skip `--live`, but it
/// reads only apps the list names). Otherwise a downloaded or tampered trace could name any app and steps.
fn choose_backend(cli: &Cli, header_backend: &str) -> Result<Backend, String> {
    if cli.remote() { return Ok(Backend::Daemon); }
    if cli.fake || header_backend == "fake" { return Ok(Backend::Fake); }
    let how = "deskhand replay <trace> --live --allow <app>[,<app>]";
    if !cli.live && !cli.dry_run {
        return Err(format!("this trace was recorded on the {header_backend:?} backend, and replaying it would act on this machine's real desktop: pass --live and name the apps it may touch with --allow ({how}); or use --dry-run, --fake or --daemon"));
    }
    if !crate::exec::policy_for(cli).has_allow_list() {
        return Err(format!("replay on the real desktop needs an allow-list, because a trace chooses its own apps and steps: pass --allow <app>[,<app>] ({how}); a daemon replays under its own policy"));
    }
    Ok(Backend::Live)
}

fn replay_on<P: deskhand_core::Platform>(platform: P, trace: &Trace, cli: &Cli, opts: &ReplayOptions) -> deskhand_trace::ReplayReport {
    replay_trace(trace, &mut engine_for(platform, cli), opts)
}

fn replay_inner(cli: &Cli) -> Result<u8, String> {
    let Command::Replay { file } = &cli.command else { return Err("not a replay command".into()) };
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let trace = Trace::from_jsonl(&text)?;
    let opts = ReplayOptions { dry_run: cli.dry_run, verify: cli.verify, stop_on_diverge: cli.stop_on_diverge, speed: cli.speed.map_or(1.0, |s| s.0) };
    opts.validate()?;
    let backend = match choose_backend(cli, &trace.header.backend) {
        Ok(b) => b,
        Err(why) => {
            // a refusal, not an error: nothing was read, nothing was done
            if cli.json {
                println!("{}", serde_json::json!({"format": REPORT_FORMAT, "version": REPORT_VERSION, "verdict": "refused", "exit_code": 2, "error": why}));
            }
            eprintln!("refused: {why}");
            return Ok(2);
        }
    };
    let report = match backend {
        // the daemon's gates, not ours: it owns the policy, the budgets, the taint guard and the secrets
        Backend::Daemon => {
            let mut client = Client::connect_named(&crate::socket_path(cli), "replay")
                .map_err(|code| format!("{code} (is `deskhand daemon` running at {}?)", crate::socket_path(cli).display()))?;
            replay_trace(&trace, &mut client, &opts)
        }
        // a recording of the in-memory app starts from the scenario it names; anything else gets the plain fake
        Backend::Fake => {
            let platform = match trace.header.scenario.as_deref() {
                None | Some("default") => FakePlatform::new("TextEdit"),
                Some(id) if trace.header.backend == "fake" => tasks().into_iter().find(|t| t.id == id).ok_or_else(|| format!("unknown scenario {id:?}"))?.platform(),
                Some(_) => FakePlatform::new("TextEdit"),
            };
            replay_on(platform, &trace, cli, &opts)
        }
        Backend::Live => replay_on(crate::desktop(), &trace, cli, &opts),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::parse;
    use deskhand_core::{Action, ErrorCode, Node, Outcome, Platform};
    use deskhand_trace::{Header, Op, Res, Step, TraceAction, Verdict};
    use std::cell::Cell;
    use std::rc::Rc;

    fn cli(line: &str) -> Cli { parse(&line.split_whitespace().map(String::from).collect::<Vec<_>>()).unwrap() }

    #[test]
    fn a_trace_cannot_choose_the_real_desktop_for_itself() {
        // header says macos, no flags: refused before anything is constructed
        let e = choose_backend(&cli("replay t.jsonl"), "macos").unwrap_err();
        assert!(e.contains("--live") && e.contains("--allow"), "{e}");
        // an allow-list alone is not enough either: acting on the real desktop is asked for by name
        let e = choose_backend(&cli("replay t.jsonl --allow Notes"), "macos").unwrap_err();
        assert!(e.contains("--live"), "{e}");
        // --live alone is not enough: no allow-list
        let e = choose_backend(&cli("replay t.jsonl --live"), "macos").unwrap_err();
        assert!(e.contains("--allow"), "{e}");
        // a deny list names what is forbidden, not what is allowed
        assert!(choose_backend(&cli("replay t.jsonl --live --deny Mail"), "macos").is_err());
        // with both it goes ahead
        assert_eq!(choose_backend(&cli("replay t.jsonl --live --allow Notes"), "macos"), Ok(Backend::Live));
        // whatever the header says, it is the command line that decides
        assert_eq!(choose_backend(&cli("replay t.jsonl --live --allow Notes"), "anything"), Ok(Backend::Live));
        assert!(choose_backend(&cli("replay t.jsonl"), "anything").is_err());
    }

    #[test]
    fn a_dry_run_needs_the_allow_list_but_not_live() {
        assert!(choose_backend(&cli("replay t.jsonl --dry-run"), "macos").unwrap_err().contains("--allow"));
        assert_eq!(choose_backend(&cli("replay t.jsonl --dry-run --allow Notes"), "macos"), Ok(Backend::Live));
    }

    #[test]
    fn the_safe_places_need_no_live_flag() {
        assert_eq!(choose_backend(&cli("replay t.jsonl"), "fake"), Ok(Backend::Fake));
        assert_eq!(choose_backend(&cli("replay t.jsonl --fake"), "macos"), Ok(Backend::Fake));
        assert_eq!(choose_backend(&cli("replay t.jsonl --daemon"), "macos"), Ok(Backend::Daemon));
        assert_eq!(choose_backend(&cli("replay t.jsonl --socket /tmp/s.sock"), "linux"), Ok(Backend::Daemon));
    }

    /// A platform that counts every call that reaches it.
    struct Counting { calls: Rc<Cell<usize>>, acts: Rc<Cell<usize>> }
    impl Platform for Counting {
        fn tree(&self, _: &str) -> Result<Node, ErrorCode> { self.calls.set(self.calls.get() + 1); Ok(Node::new("", "AXApplication")) }
        fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { self.calls.set(self.calls.get() + 1); self.acts.set(self.acts.get() + 1); Ok(Outcome::new("x", true)) }
    }

    #[test]
    fn a_dry_run_on_the_real_desktop_never_reads_an_app_the_allow_list_leaves_out() {
        let ok = Res::Ok(serde_json::to_value(Outcome::new("done", true)).unwrap());
        let steps = vec![
            Step { i: 0, t_ms: 0, op: Op::Tree { app: "Mail".into() }, result: Res::Ok(serde_json::to_value(Node::new("", "AXApplication")).unwrap()) },
            Step { i: 1, t_ms: 0, op: Op::Act { app: "Mail".into(), action: TraceAction::Key { key: "Return".into() } }, result: ok },
        ];
        let trace = Trace { header: Header::new("macos", None, 0), steps };
        let c = cli("replay t.jsonl --dry-run --allow Notes");
        let (calls, acts) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let opts = ReplayOptions { dry_run: true, speed: deskhand_trace::MAX_SPEED, ..ReplayOptions::default() };
        let r = replay_on(Counting { calls: calls.clone(), acts: acts.clone() }, &trace, &c, &opts);
        assert_eq!(r.verdict, Verdict::Refused, "{r:?}");
        assert_eq!(calls.get(), 0, "the platform was never touched for an app the policy denies");
        // and for an app it names, the dry run reads but acts on nothing
        let trace = Trace { steps: trace.steps.iter().cloned().map(|mut s| { match &mut s.op { Op::Tree { app } | Op::Act { app, .. } => *app = "Notes".into() } s }).collect(), ..trace };
        let r = replay_on(Counting { calls: calls.clone(), acts: acts.clone() }, &trace, &c, &opts);
        assert_eq!(r.verdict, Verdict::Ok, "{r:?}");
        assert!(calls.get() > 0 && acts.get() == 0, "it reads the allowed app and acts on nothing: {} calls, {} acts", calls.get(), acts.get());
    }
}
