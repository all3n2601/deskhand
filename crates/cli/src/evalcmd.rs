//! `deskhand eval` and `deskhand replay` (R7.2).
use crate::args::{Cli, Command};
use crate::exec::engine_for;
use deskhand_core::FakePlatform;
use deskhand_eval::{render, run_suite, tasks};
use deskhand_rpc::Client;
use deskhand_trace::{render_html_with_replay, replay_trace, ReplayOptions, Trace, ViewOptions, MAX_STEPS, MAX_TRACE_BYTES, REPORT_FORMAT, REPORT_VERSION};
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
        for r in &report.browser.results {
            if let Some(t) = &r.trace {
                t.write_private(&Path::new(dir).join(format!("{}.{}.jsonl", r.agent, r.task))).map_err(|e| format!("cannot write trace: {e}"))?;
            }
        }
    }
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
    } else {
        print!("{}", render(&report));
    }
    if report.summaries.iter().any(|s| !s.all_replays_identical) || report.browser.summaries.iter().any(|s| !s.all_replays_identical) {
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
            eprintln!("error: {}", deskhand_core::one_line(&e));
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

/// `--html` must not overwrite the trace being replayed, and must be somewhere a file can go.
fn check_html_target(html: &str, trace_file: &str) -> Result<(), String> {
    let html_path = std::path::Path::new(html);
    let trace_path = std::fs::canonicalize(trace_file).map_err(|e| format!("cannot read {trace_file}: {e}"))?;
    let dir = match html_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    };
    let dir_real = std::fs::canonicalize(&dir).map_err(|e| format!("--html {html}: cannot use the directory {}: {e}", dir.display()))?;
    let same = match html_path.file_name() {
        Some(name) => dir_real.join(name) == trace_path || std::fs::canonicalize(html_path).is_ok_and(|p| p == trace_path),
        None => return Err(format!("--html {html} is not a file path")),
    };
    if same {
        return Err(format!("--html {html} is the trace being replayed: it would overwrite it"));
    }
    if html_path.is_dir() {
        return Err(format!("--html {html} is a directory"));
    }
    let meta = if html_path.exists() { std::fs::metadata(html_path) } else { std::fs::metadata(&dir_real) }.map_err(|e| format!("--html {html}: {e}"))?;
    if meta.permissions().readonly() {
        return Err(format!("--html {html} cannot be written (read-only)"));
    }
    Ok(())
}

fn replay_on<P: deskhand_core::Platform>(platform: P, trace: &Trace, cli: &Cli, opts: &ReplayOptions) -> deskhand_trace::ReplayReport {
    replay_trace(trace, &mut engine_for(platform, cli), opts)
}

fn replay_inner(cli: &Cli) -> Result<u8, String> {
    let Command::Replay { file } = &cli.command else { return Err("not a replay command".into()) };
    // a trace is data from somewhere else: not too big, and checked before anything is read from an app
    let size = std::fs::metadata(file).map_err(|e| format!("cannot read {file}: {e}"))?.len();
    if size > MAX_TRACE_BYTES {
        return Err(format!("{file} is {size} bytes; a replay reads at most {MAX_TRACE_BYTES} (16 MiB)"));
    }
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let trace = Trace::from_jsonl(&text)?;
    if trace.steps.len() > MAX_STEPS {
        return Err(format!("{file} has {} steps; a replay takes at most {MAX_STEPS}", trace.steps.len()));
    }
    // a browser run of `deskhand eval` replays against the eval's own fake browser, which `replay` has no way to build
    if trace.header.backend == "fake-browser" {
        // it never touches a real browser, and asked to, it says no rather than quietly running somewhere else
        if cli.live || cli.remote() {
            return Err("this is a browser run of `deskhand eval`: it replays only on the eval's in-memory fake browser (drop --live and --daemon)".into());
        }
        // it always runs every step and compares every result; it writes no page
        if cli.dry_run || cli.html.is_some() {
            return Err("this is a browser run of `deskhand eval`: it replays every step on the eval's fake browser and compares every result; --dry-run and --html do not apply".into());
        }
        if deskhand_trace::trace_looks_redacted(&trace) {
            return Err("this trace is redacted (typed text, values and addresses were removed), so it cannot be replayed: replay the original".into());
        }
        let id = trace.header.scenario.clone().unwrap_or_default();
        let r = deskhand_eval::replay_web(&trace)?;
        let identical = r.identical();
        if cli.json {
            println!("{}", serde_json::json!({"format": REPORT_FORMAT, "version": REPORT_VERSION, "verdict": if identical { "ok" } else { "diverged" }, "exit_code": if identical { 0 } else { 1 }, "steps": r.steps, "mismatches": r.mismatches.iter().map(|m| m.step).collect::<Vec<_>>()}));
        } else if identical {
            println!("{}: browser eval run {}: {} steps replayed on the eval's fake browser, every result identical", deskhand_core::one_line(file), deskhand_core::one_line(&id), r.steps);
        } else {
            println!("{}: browser eval run {}: {} of {} steps differ (first: step {})", deskhand_core::one_line(file), deskhand_core::one_line(&id), r.mismatches.len(), r.steps, r.mismatches[0].step);
        }
        return Ok(if identical { 0 } else { 1 });
    }
    // the gates the secrets need, checked now like `daemon` and `mcp` do, not at the first `type_secret`
    if !cli.remote() {
        if let Some(p) = &cli.secrets_file { deskhand_core::check_secrets_file(std::path::Path::new(p))?; }
    }
    // the page is the last thing written, so fail now, not after a replay that acted
    if let Some(path) = &cli.html { check_html_target(path, file)?; }
    let opts = ReplayOptions {
        dry_run: cli.dry_run,
        verify: cli.verify,
        stop_on_diverge: cli.stop_on_diverge,
        speed: cli.speed.map_or(1.0, |s| s.0),
        // the risky gate cannot see keys; with it on (the in-process default) replay holds back Return and Delete
        // itself, and through a daemon, whose setting this cannot know, it always does
        refuse_commit_keys: cli.risky != deskhand_core::RiskyMode::Allow || cli.remote(),
        allow_coordinates: cli.allow_coordinates,
    };
    opts.validate()?;
    let backend = match choose_backend(cli, &trace.header.backend) {
        Ok(b) => b,
        Err(why) => {
            // a refusal, not an error: nothing was read, nothing was done
            if cli.json {
                println!("{}", serde_json::json!({"format": REPORT_FORMAT, "version": REPORT_VERSION, "verdict": "refused", "exit_code": 2, "error": why}));
            }
            eprintln!("refused: {}", deskhand_core::one_line(&why));
            return Ok(2);
        }
    };
    let report = match backend {
        // the daemon's gates, not ours: it owns the policy, the budgets, the taint guard and the secrets
        Backend::Daemon => {
            let mut client = Client::connect_named(&crate::socket_path(cli), "replay")
                .map(Client::without_reconnect) // a replay never carries on in a session it did not build up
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
    // the verdict is what matters: say it first, and a page that cannot be written changes neither it nor the exit code
    if cli.json {
        println!("{}", report.to_json());
    } else {
        print!("{}: {}", deskhand_core::one_line(file), report.render());
    }
    if let Some(path) = &cli.html {
        let page = render_html_with_replay(&trace, &report, ViewOptions { include_text: false });
        match std::fs::write(path, page) {
            Ok(()) => eprintln!("{}: replay laid over the trace (open as a local file)", deskhand_core::one_line(path)),
            Err(e) => eprintln!("error: cannot write {}: {e} (the replay ran; its result is above)", deskhand_core::one_line(path)),
        }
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
    fn a_browser_eval_trace_replays_on_the_fake_browser_and_nowhere_else() {
        let task = deskhand_eval::web_tasks().into_iter().find(|t| t.id == "web-form-fill").unwrap();
        let trace = deskhand_eval::run_web_task(&task, &mut deskhand_eval::RoleAgent).trace.unwrap();
        let path = std::env::temp_dir().join(format!("dh-web-replay-{}.jsonl", std::process::id()));
        trace.write_private(&path).unwrap();
        let p = path.to_str().unwrap();
        assert_eq!(run_replay(&cli(&format!("replay {p}"))), 0);
        assert_eq!(run_replay(&cli(&format!("replay {p} --json"))), 0);
        // asked to go to a real browser, it refuses rather than run somewhere else
        assert_eq!(run_replay(&cli(&format!("replay {p} --live --allow Chrome"))), 3);
        assert_eq!(run_replay(&cli(&format!("replay {p} --dry-run"))), 3);
        // a redacted copy is for reading, not for replay
        std::fs::write(&path, trace.redacted().to_jsonl()).unwrap();
        assert_eq!(run_replay(&cli(&format!("replay {p}"))), 3);
        // a recording that is not what the fake browser does now diverges
        let edited = trace.to_jsonl().replace("\"title\":\"Newsletter\"", "\"title\":\"Updates\"");
        std::fs::write(&path, edited).unwrap();
        assert_eq!(run_replay(&cli(&format!("replay {p}"))), 1);
        let _ = std::fs::remove_file(&path);
    }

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
            Step { i: 1, t_ms: 0, op: Op::Act { app: "Mail".into(), action: TraceAction::Key { key: "Tab".into() } }, result: ok },
        ];
        let trace = Trace { header: Header::new("macos", None, 0), steps };
        let c = cli("replay t.jsonl --dry-run --allow Notes");
        let (calls, acts) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let opts = ReplayOptions { dry_run: true, speed: deskhand_trace::MAX_SPEED, ..ReplayOptions::default() };
        let r = replay_on(Counting { calls: calls.clone(), acts: acts.clone() }, &trace, &c, &opts);
        assert_eq!(r.verdict, Verdict::Refused, "{r:?}");
        assert_eq!(calls.get(), 0, "the platform was never touched for an app the policy denies");
        // and for an app it names, the dry run reads but acts on nothing
        let trace = Trace { steps: trace.steps.iter().cloned().map(|mut s| { match &mut s.op { Op::Tree { app } | Op::Act { app, .. } | Op::Browser { app, .. } => *app = "Notes".into() } s }).collect(), ..trace };
        let r = replay_on(Counting { calls: calls.clone(), acts: acts.clone() }, &trace, &c, &opts);
        assert_eq!(r.verdict, Verdict::Ok, "{r:?}");
        assert!(calls.get() > 0 && acts.get() == 0, "it reads the allowed app and acts on nothing: {} calls, {} acts", calls.get(), acts.get());
    }
}
