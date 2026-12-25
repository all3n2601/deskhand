//! `deskhand eval` and `deskhand replay` (R7.2).
use crate::args::{Cli, Command, LeaderboardCmd};
use crate::exec::engine_for;
use deskhand_core::FakePlatform;
use deskhand_eval::llm::{ApiKey, LlmAgent, LlmConfig, DEFAULT_BASE_URL};
use deskhand_eval::realapps::{run_real_apps, select_real_tasks};
use deskhand_eval::results::{now_timestamp, records_from_suite, records_from_web, render_summary, ResultsFile, RunRecord, TaskRecord, RESULTS_SCHEMA, SUITE_BROWSER, SUITE_DESKTOP, SUITE_REAL_APPS};
use deskhand_eval::{render, run_llm_suite, run_llm_web, run_suite, tasks, web_tasks};
use deskhand_rpc::Client;
use deskhand_trace::{render_html_with_replay, replay_trace, ReplayOptions, Trace, ViewOptions, MAX_STEPS, MAX_TRACE_BYTES, REPORT_FORMAT, REPORT_VERSION};
use std::path::Path;

/// `deskhand leaderboard add|render` (R7.4).
pub fn run_leaderboard(cli: &Cli, op: &LeaderboardCmd) -> Result<(), String> {
    use deskhand_eval::leaderboard::{append_run, read_history, render_html, render_markdown};
    let history = std::path::PathBuf::from(cli.evalopts.history.as_deref().unwrap_or("docs/leaderboard-history.jsonl"));
    match op {
        LeaderboardCmd::Add(file) => {
            let size = std::fs::metadata(file).map_err(|e| format!("cannot read {file}: {e}"))?.len();
            if size as usize > deskhand_eval::results::MAX_RESULTS_BYTES { return Err(format!("{file} is {size} bytes; a results file is read up to {}", deskhand_eval::results::MAX_RESULTS_BYTES)); }
            let results = ResultsFile::from_json(&std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?)?;
            // all or nothing: a repeat anywhere refuses the whole file before a line is written
            let have = read_history(&history)?;
            for r in &results.runs {
                if have.iter().any(|h| h.run_id == r.run_id && h.agent == r.agent && h.model == r.model && h.suite == r.suite) {
                    return Err(format!("run {} of {} is already in {}", r.run_id, r.label(), history.display()));
                }
            }
            for r in &results.runs { append_run(&history, r)?; }
            println!("added {} run{} to {}", results.runs.len(), if results.runs.len() == 1 { "" } else { "s" }, history.display());
            Ok(())
        }
        LeaderboardCmd::Render => {
            let runs = read_history(&history)?;
            let md = std::path::PathBuf::from(cli.out.as_deref().unwrap_or("docs/leaderboard.md"));
            std::fs::write(&md, render_markdown(&runs)).map_err(|e| format!("cannot write {}: {e}", md.display()))?;
            println!("wrote {} ({} runs)", md.display(), runs.len());
            if let Some(h) = &cli.html {
                std::fs::write(h, render_html(&runs)).map_err(|e| format!("cannot write {h}: {e}"))?;
                println!("wrote {h}");
            }
            Ok(())
        }
    }
}

/// Write `results.json` and `results.md` into `--out-dir`, and print the summary (or the JSON with `--json`).
fn emit_results(cli: &Cli, runs: Vec<RunRecord>) -> Result<(), String> {
    let file = ResultsFile::new(runs);
    for r in &file.runs { r.validate()?; }
    if let Some(dir) = &cli.evalopts.out_dir {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {dir}: {e}"))?;
        let d = Path::new(dir);
        std::fs::write(d.join("results.json"), file.to_json()).map_err(|e| format!("cannot write results.json: {e}"))?;
        std::fs::write(d.join("results.md"), render_summary(&file.runs)).map_err(|e| format!("cannot write results.md: {e}"))?;
    }
    if cli.json { print!("{}", file.to_json()); } else { print!("{}", render_summary(&file.runs)); }
    Ok(())
}

fn run_id_of(cli: &Cli, stamp: &str) -> String {
    cli.evalopts.run_id.clone().unwrap_or_else(|| stamp.chars().filter(|c| c.is_ascii_alphanumeric()).collect())
}

fn llm_config(cli: &Cli) -> LlmConfig {
    let mut cfg = LlmConfig::new(cli.evalopts.base_url.as_deref().unwrap_or(DEFAULT_BASE_URL));
    if let Some(m) = &cli.evalopts.model { cfg.model = m.clone(); }
    if let Some(n) = cli.evalopts.max_turns { cfg.max_turns = n.max(1); }
    cfg
}

/// Every task failed before a model could answer: a bad key or address, not a score.
fn all_errored(tasks: &[TaskRecord]) -> Result<(), String> {
    if !tasks.is_empty() && tasks.iter().all(|t| t.error.is_some() && t.steps == 0) {
        return Err(format!("no task got a model answer; the first error: {}", tasks[0].error.as_deref().unwrap_or("")));
    }
    Ok(())
}

/// The tasks `--tasks` names, from the desktop suite (`notes-append@normal`) and the browser tasks (`web-form-fill`); with no
/// `--tasks`, all of both.
fn choose_llm_tasks(ids: &[String]) -> Result<(Vec<deskhand_eval::Task>, Vec<deskhand_eval::WebTask>), String> {
    let (desk, web) = (tasks(), web_tasks());
    if ids.is_empty() { return Ok((desk, web)); }
    for id in ids {
        if !desk.iter().any(|t| &t.id == id) && !web.iter().any(|t| t.id == id.as_str()) {
            return Err(format!("no task {id:?}; ids look like notes-append@normal (desktop, see `deskhand eval --json`) or web-form-fill (browser, see docs/eval.md)"));
        }
    }
    // in suite order, each task once however often it was named
    Ok((desk.into_iter().filter(|t| ids.contains(&t.id)).collect(), web.into_iter().filter(|t| ids.iter().any(|i| i == t.id)).collect()))
}

fn run_llm(cli: &Cli) -> Result<(), String> {
    let key = ApiKey::from_env()?;
    let cfg = llm_config(cli);
    deskhand_eval::llm::check_base_url(&cfg.base_url)?;
    let (desk, web) = choose_llm_tasks(&cli.evalopts.tasks)?;
    let n = desk.len() + web.len();
    eprintln!("eval --llm: {n} task{} ({} desktop, {} browser) with {} at {} (this calls the API and costs money)", if n == 1 { "" } else { "s" }, desk.len(), web.len(), cfg.model, cfg.base_url);
    let model = cfg.model.clone();
    let mut agent = LlmAgent::new(key, cfg);
    let stamp = now_timestamp();
    let run_id = run_id_of(cli, &stamp);
    let record = |suite: &str, tasks: Vec<TaskRecord>| RunRecord { schema: RESULTS_SCHEMA, run_id: run_id.clone(), timestamp: stamp.clone(), commit: cli.evalopts.commit.clone(), suite: suite.into(), agent: "llm".into(), model: Some(model.clone()), tasks };
    let mut recs = vec![];
    if !desk.is_empty() { recs.push(record(SUITE_DESKTOP, run_llm_suite(&mut agent, &desk).into_iter().map(|r| r.record).collect())); }
    if !web.is_empty() { recs.push(record(SUITE_BROWSER, run_llm_web(&mut agent, &web).into_iter().map(|r| r.record).collect())); }
    let all: Vec<TaskRecord> = recs.iter().flat_map(|r| r.tasks.iter().cloned()).collect();
    let verdict = all_errored(&all);
    emit_results(cli, recs)?;
    verdict
}

fn run_real(cli: &Cli) -> Result<(), String> {
    deskhand_eval::realapps::refuse_in_ci(|n| std::env::var(n).ok())?;
    if !cli.remote() {
        return Err("--real-apps drives a real desktop through a daemon, which holds the policy and the stop key: start `deskhand daemon` and pass --daemon (or --socket <path>)".into());
    }
    let chosen = select_real_tasks(&cli.evalopts.tasks, cli.evalopts.allow_foreground)?;
    let key = ApiKey::from_env()?;
    let cfg = llm_config(cli);
    deskhand_eval::llm::check_base_url(&cfg.base_url)?;
    let path = crate::socket_path(cli);
    let mut client = Client::connect_named(&path, "eval").map_err(|c| deskhand_rpc::unreachable_message(c, &path))?;
    eprintln!("eval --real-apps: {} task{} ({}) with {} through the daemon at {}. They act on this machine's real apps; press Escape twice to stop. This calls the API and costs money.",
        chosen.len(), if chosen.len() == 1 { "" } else { "s" }, chosen.iter().map(|t| t.id).collect::<Vec<_>>().join(", "), cfg.model, path.display());
    let model = cfg.model.clone();
    let mut agent = LlmAgent::new(key, cfg);
    let tasks_rec = run_real_apps(&mut client, &mut agent, &chosen, cli.evalopts.allow_foreground);
    let stamp = now_timestamp();
    let rec = RunRecord { schema: RESULTS_SCHEMA, run_id: run_id_of(cli, &stamp), timestamp: stamp, commit: cli.evalopts.commit.clone(), suite: SUITE_REAL_APPS.into(), agent: "llm".into(), model: Some(model), tasks: tasks_rec };
    let verdict = all_errored(&rec.tasks);
    emit_results(cli, vec![rec])?;
    verdict
}

pub fn run_eval(cli: &Cli) -> Result<(), String> {
    if cli.evalopts.real_apps { return run_real(cli); }
    if cli.evalopts.llm { return run_llm(cli); }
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
    if cli.evalopts.out_dir.is_some() {
        // the same runs as results files, for the leaderboard: one record per agent
        let stamp = now_timestamp();
        let run_id = run_id_of(cli, &stamp);
        let mut recs = records_from_suite(&report, &run_id, &stamp, cli.evalopts.commit.as_deref());
        recs.extend(records_from_web(&report.browser, &run_id, &stamp, cli.evalopts.commit.as_deref()));
        let file = ResultsFile::new(recs);
        let dir = Path::new(cli.evalopts.out_dir.as_deref().unwrap_or("."));
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        std::fs::write(dir.join("results.json"), file.to_json()).map_err(|e| format!("cannot write results.json: {e}"))?;
        std::fs::write(dir.join("results.md"), render_summary(&file.runs)).map_err(|e| format!("cannot write results.md: {e}"))?;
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
    if trace.flat_len() > MAX_STEPS {
        return Err(format!("{file} has {} steps; a replay takes at most {MAX_STEPS}", trace.flat_len()));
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
                .map_err(|code| deskhand_rpc::unreachable_message(code, &crate::socket_path(cli)))?;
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
        let trace = Trace { steps: trace.steps.iter().cloned().map(|mut s| { match &mut s.op { Op::Tree { app } | Op::Act { app, .. } | Op::Browser { app, .. } => *app = "Notes".into(), Op::Batch(_) => {} } s }).collect(), ..trace };
        let r = replay_on(Counting { calls: calls.clone(), acts: acts.clone() }, &trace, &c, &opts);
        assert_eq!(r.verdict, Verdict::Ok, "{r:?}");
        assert!(calls.get() > 0 && acts.get() == 0, "it reads the allowed app and acts on nothing: {} calls, {} acts", calls.get(), acts.get());
    }
}
