//! The harness on fakes: the registry, the result schema, the skip rule, the refusals, the cleanup, a whole sitting with
//! scripted services, and some checks against an engine on the fake platform. Nothing here touches a real app.
use super::checks::{self, registry, FOCUS_ID};
use super::desk::{lines, Desk, McpDesk, Reply};
use super::model::*;
use super::services::*;
use super::*;
use deskhand_core::{Engine, FakePlatform, FakeWindow, Node, Policy};
use deskhand_mcp::Local;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

const TOKEN: &str = "t0k3n";

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dh-st-unit-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

// ---------------------------------------------------------------- the fake TextEdit: an engine on the fake platform

fn textedit_tree(text: &str) -> Node {
    Node::new("", "AXApplication").with_title(APP).with_children(vec![
        Node::new("0", "AXWindow").with_title(format!("deskhand-selftest-{TOKEN}.txt")).with_children(vec![
            Node::new("0.0", "AXScrollArea").with_children(vec![Node::new("0.0.0", "AXTextArea").with_value(text)]),
        ]),
        Node::new("1", "AXWindow").with_title("Untitled").with_children(vec![Node::new("1.0", "AXTextArea").with_value("")]),
    ])
}

fn engine_desk() -> Box<dyn Desk> {
    let p = FakePlatform::with_tree(APP, textedit_tree(&doc_seed(TOKEN)))
        .with_windows(vec![FakeWindow::new(&format!("deskhand-selftest-{TOKEN}.txt")).at(100, 100, 600, 400).main(), FakeWindow::new("Untitled").at(800, 100, 400, 300)]);
    Box::new(McpDesk(Local(Engine::new(p, Policy::deny(vec![])))))
}

// ---------------------------------------------------------------- scripted desk and services

type Handler = Rc<RefCell<dyn FnMut(&str, &Value) -> Reply>>;

struct Scripted(Handler);
impl Desk for Scripted {
    fn tool(&mut self, name: &str, args: Value) -> Reply { (self.0.borrow_mut())(name, &args) }
    fn tool_names(&mut self) -> Option<Vec<String>> { Some(vec!["zoom".into(), "undo".into(), "type_text".into()]) }
}

/// A desk that opens the scratch files and lists their windows, and answers everything else with `ok`.
fn friendly() -> Handler {
    Rc::new(RefCell::new(|name: &str, _a: &Value| match name {
        "list_windows" => Reply::ok(format!("2 windows of TextEdit\n[0] \"deskhand-selftest-{TOKEN}.txt\" @100,100 600x400 main\n[1] \"deskhand-selftest-{TOKEN}-folder\" @0,0 10x10\n")),
        "metrics" => Reply::ok("{\"focus_steals\": 0, \"late_focus_steals\": 0}"),
        _ => Reply::ok("ok"),
    }))
}

struct FakeSvc {
    base: PathBuf,
    front: Vec<String>,
    front_calls: usize,
    /// From this front_app call on, the front is this app (a check that took the front and did not give it back).
    change_front_at: Option<(usize, String)>,
    interactive: bool,
    answers: VecDeque<bool>,
    told: Vec<String>,
    asked: Vec<String>,
    handler: Handler,
    use_engine: bool,
    started: bool,
    textedit_running: bool,
    cleanup: Cleanup,
    fg_running: bool,
    ran: Vec<Vec<String>>,
    run_answer: CmdOut,
    repo: Option<PathBuf>,
}

impl FakeSvc {
    fn new(base: PathBuf) -> Self {
        Self {
            base, front: vec!["Terminal".into()], front_calls: 0, change_front_at: None, interactive: true, answers: VecDeque::new(),
            told: vec![], asked: vec![], handler: friendly(), use_engine: false, started: false, textedit_running: false,
            cleanup: Cleanup::default(), fg_running: false, ran: vec![], run_answer: CmdOut { status: Some(0), ..CmdOut::default() }, repo: None,
        }
    }
}

impl Services for FakeSvc {
    fn front_app(&mut self) -> Option<String> {
        self.front_calls += 1;
        if let Some((at, app)) = &self.change_front_at { if self.front_calls >= *at { return Some(app.clone()); } }
        self.front.first().cloned()
    }
    fn app_running(&mut self, app: &str) -> bool { app == APP && self.textedit_running }
    fn interactive(&self) -> bool { self.interactive }
    fn ask(&mut self, q: &str) -> bool { self.asked.push(q.to_string()); self.answers.pop_front().unwrap_or(false) }
    fn tell(&mut self, m: &str) { self.told.push(m.to_string()); }
    fn sleep(&mut self, _d: Duration) {}
    fn session(&mut self, _n: &str) -> Result<Box<dyn Desk>, String> {
        if !self.started { return Err("no daemon".into()); }
        Ok(if self.use_engine { engine_desk() } else { Box::new(Scripted(self.handler.clone())) })
    }
    fn foreground_session(&mut self, n: &str) -> Result<Box<dyn Desk>, String> { self.fg_running = true; self.session(n) }
    fn foreground_running(&self) -> bool { self.fg_running }
    fn resume(&mut self) -> Result<(), String> { Ok(()) }
    fn run(&mut self, argv: &[String], _t: Duration) -> CmdOut { self.ran.push(argv.to_vec()); self.run_answer.clone() }
    fn spawn(&mut self, argv: &[String]) -> Result<usize, String> { self.ran.push(argv.to_vec()); Ok(0) }
    fn wait(&mut self, _h: usize, _t: Duration) -> CmdOut { self.run_answer.clone() }
    fn socket(&self) -> PathBuf { self.base.join("d.sock") }
    fn repo(&self) -> Option<PathBuf> { self.repo.clone() }
    fn start_desktop(&mut self) -> Result<Scratch, String> {
        let dir = self.base.join(format!("dh-selftest-{TOKEN}"));
        std::fs::create_dir_all(&self.base).map_err(|e| e.to_string())?;
        let s = Scratch::create(&dir, TOKEN).map_err(|e| e.to_string())?;
        self.cleanup.push(CleanupStep::RemoveDir { path: dir });
        self.cleanup.push(CleanupStep::StopDaemon { label: "main".into(), pid: 1 });
        self.started = true;
        Ok(s)
    }
    fn on_cleanup(&mut self, step: CleanupStep) { self.cleanup.push(step); }
    fn cleanup(&mut self) -> Vec<CleanupLine> {
        let mut c = std::mem::take(&mut self.cleanup);
        c.run(|s| match s {
            CleanupStep::RemoveDir { path } => remove_scratch_dir(path),
            other => Ok(format!("did: {}", other.describe())),
        })
    }
}

fn opts(results: PathBuf) -> Opts { Opts { results, ..Opts::default() } }

fn need(desktop: bool) -> Needs { Needs { desktop, ..Needs::default() } }

fn c_pass(_: &mut Ctx) -> Verdict { Verdict::pass("fine") }
fn c_fail(_: &mut Ctx) -> Verdict { Verdict::fail("broken").with("why", "because") }
fn c_tool(ctx: &mut Ctx) -> Verdict { let r = ctx.tool("read_tree", json!({"app": APP})); Verdict::check(!r.error, "read", "no read") }
fn c_fg(ctx: &mut Ctx) -> Verdict { let a = ctx.ask_foreground("one click"); let b = ctx.ask_foreground("one hover"); Verdict::pass(format!("{a} {b}")) }
fn c_last(ctx: &mut Ctx) -> Verdict { Verdict::pass(format!("approved before me: {}", ctx.fg_total_before)) }

fn synthetic() -> Vec<Check> {
    vec![
        Check { id: "a-pass", rows: &["R9.1"], title: "passes", needs: need(true), run: c_pass },
        Check { id: "b-fail", rows: &["R9.2"], title: "fails", needs: need(true), run: c_fail },
        Check { id: "c-tool", rows: &["R9.3"], title: "reads", needs: need(true), run: c_tool },
        Check { id: "d-fg", rows: &["R9.4"], title: "foreground", needs: Needs { foreground: true, ..need(true) }, run: c_fg },
        Check { id: "e-person", rows: &["R9.5"], title: "person", needs: Needs { person: true, ..need(true) }, run: c_pass },
        Check { id: "f-last", rows: &["S9"], title: "last", needs: Needs { always: true, ..need(true) }, run: c_last },
    ]
}

fn status_of(s: &Sitting, id: &str) -> (Status, String) {
    let (r, _) = s.results.iter().find(|(r, _)| r.id == id).unwrap_or_else(|| panic!("no result for {id}"));
    (r.status, r.reason.clone())
}

// ---------------------------------------------------------------- the registry

#[test]
fn the_registry_has_unique_ids_each_mapped_to_a_roadmap_row_and_focus_last() {
    let r = registry();
    let mut ids: Vec<&str> = r.iter().map(|c| c.id).collect();
    assert_eq!(r.last().unwrap().id, FOCUS_ID, "the run-wide focus count runs after every other check");
    assert!(r.last().unwrap().needs.always);
    ids.sort();
    let n = ids.len();
    ids.dedup();
    assert_eq!(ids.len(), n, "ids are unique");
    for c in &r {
        assert!(!c.rows.is_empty(), "{} maps to a roadmap row", c.id);
        for row in c.rows { assert!((row.starts_with('R') || row.starts_with('S')) && row[1..].chars().next().unwrap().is_ascii_digit(), "{row}"); }
        assert!(c.id.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '.'), "{} is a plain file name", c.id);
        assert!(c.needs.desktop != c.needs.browser, "{} is a desktop check or a browser check", c.id);
    }
    // every row the brief names has a check
    for row in ["R1.2", "R1.3", "R1.6", "R2.5", "R2.6", "R3.4", "R3.8", "R3.10", "R4.3", "R4.4", "R4.5", "R6.8", "R6.10", "R6.11", "R7.2", "R7.6", "R7.8", "R7.9", "S6"] {
        assert!(r.iter().any(|c| c.rows.contains(&row)), "no check for {row}");
    }
    // the foreground check is the only one that asks to take the front
    assert_eq!(r.iter().filter(|c| c.needs.foreground).map(|c| c.id).collect::<Vec<_>>(), vec!["r1.3-pointer"]);
}

#[test]
fn the_browser_scripts_exist_and_firefox_is_never_one_of_them() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    for s in checks::browser_scripts() {
        assert!(!s.contains("firefox"), "{s}");
        assert!(root.join(s).is_file(), "{s} is missing");
    }
}

#[test]
fn list_prints_every_check_with_its_rows() {
    let mut out = vec![];
    list(&mut out);
    let s = String::from_utf8(out).unwrap();
    for c in registry() { assert!(s.contains(c.id) && s.contains(c.rows[0]), "{}", c.id); }
    assert!(s.contains("asks before taking the front"));
}

// ---------------------------------------------------------------- arguments

#[test]
fn arguments_parse_and_unknown_checks_are_refused() {
    let a = |s: &str| parse(&s.split_whitespace().map(String::from).collect::<Vec<_>>());
    let o = a("--results /tmp/r --only r3.8-undo,R1.3 --skip R6.8 --rerun --no-foreground --expect-front iTerm2 --proceed").unwrap();
    assert_eq!(o.results, PathBuf::from("/tmp/r"));
    assert_eq!(o.only, vec!["r3.8-undo", "R1.3"]);
    assert!(o.rerun && o.no_foreground && o.proceed);
    assert_eq!(o.expect_front, vec!["iTerm2"]);
    assert!(a("--only no-such-check").unwrap_err().contains("no check is called"));
    assert!(a("--bogus").unwrap_err().contains("unknown selftest argument"));
    assert!(a("--results").unwrap_err().contains("needs a value"));
    assert_eq!(a("").unwrap().results, PathBuf::from("deskhand-selftest-results"));
}

// ---------------------------------------------------------------- the skip rule

#[test]
fn the_skip_rule_reads_only_what_a_check_declares() {
    let base = Gate { interactive: true, have_repo: true, ..Gate::default() };
    let c = |needs: Needs| Check { id: "x-1", rows: &["R1.1"], title: "", needs, run: c_pass };
    let desk = c(need(true));
    assert_eq!(skip_reason(&desk, &base), None);
    assert!(skip_reason(&desk, &Gate { only: vec!["other".into()], ..base.clone() }).unwrap().contains("--only"));
    assert_eq!(skip_reason(&desk, &Gate { only: vec!["r1.1".into()], ..base.clone() }), None, "a roadmap row selects, in any case");
    assert!(skip_reason(&desk, &Gate { skip: vec!["R1.1".into()], ..base.clone() }).unwrap().contains("--skip"));
    assert!(skip_reason(&desk, &Gate { passed_before: vec!["x-1".into()], ..base.clone() }).unwrap().contains("earlier sitting"));
    assert_eq!(skip_reason(&desk, &Gate { passed_before: vec!["x-1".into()], rerun: true, ..base.clone() }), None);
    assert_eq!(skip_reason(&c(Needs { always: true, ..need(true) }), &Gate { passed_before: vec!["x-1".into()], ..base.clone() }), None, "always runs again");
    assert!(skip_reason(&desk, &Gate { no_desktop: true, ..base.clone() }).unwrap().contains("--no-desktop"));
    let fg = c(Needs { foreground: true, ..need(true) });
    assert!(skip_reason(&fg, &Gate { no_foreground: true, ..base.clone() }).unwrap().contains("--no-foreground"));
    assert!(skip_reason(&fg, &Gate { interactive: false, ..base.clone() }).unwrap().contains("interactive"), "never a foreground step without a person");
    assert!(skip_reason(&c(Needs { person: true, ..need(true) }), &Gate { interactive: false, ..base.clone() }).unwrap().contains("interactive"));
    let br = c(Needs { browser: true, ..Needs::default() });
    assert!(skip_reason(&br, &Gate { no_browser: true, ..base.clone() }).unwrap().contains("--no-browser"));
    assert!(skip_reason(&br, &Gate { have_repo: false, ..base.clone() }).unwrap().contains("--repo"));
    assert_eq!(skip_reason(&br, &Gate { interactive: false, ..base.clone() }), None, "browser checks need nobody");
    let tool = c(Needs { tool: Some("zoom"), ..need(true) });
    assert!(skip_reason(&tool, &Gate { tools: Some(vec!["undo".into()]), ..base.clone() }).unwrap().contains("no `zoom` tool"));
    assert_eq!(skip_reason(&tool, &Gate { tools: Some(vec!["zoom".into()]), ..base.clone() }), None);
    assert_eq!(skip_reason(&tool, &base), None, "an unread tool list skips nothing");
}

// ---------------------------------------------------------------- the result schema

#[test]
fn a_result_round_trips_through_its_schema_and_other_files_are_ignored() {
    let r = CheckResult {
        id: "r3.8-undo".into(), rows: vec!["R3.8".into()], title: "t".into(), status: Status::Fail, reason: "why".into(), started_unix_ms: 5,
        duration_ms: 7, front_before: Some("Terminal".into()), front_after: Some("Terminal".into()), foreground_steps: 2,
        evidence: json!({"k": 1}).as_object().unwrap().clone(), calls: vec![json!({"tool": "undo"})],
    };
    let v = r.to_json();
    assert_eq!(v["schema"], RESULT_SCHEMA);
    for k in ["id", "rows", "title", "status", "reason", "started_unix_ms", "duration_ms", "front_before", "front_after", "foreground_steps", "evidence", "calls", "deskhand_version"] {
        assert!(v.get(k).is_some(), "{k}");
    }
    let back = CheckResult::from_json(&v).unwrap();
    assert_eq!((back.id.as_str(), back.status, back.foreground_steps, back.calls.len()), ("r3.8-undo", Status::Fail, 2, 1));
    let mut other = v.clone();
    other["schema"] = json!("something-else/1");
    assert!(CheckResult::from_json(&other).is_none());
    let mut bad = v;
    bad["status"] = json!("maybe");
    assert!(CheckResult::from_json(&bad).is_none());
}

// ---------------------------------------------------------------- refusals

#[test]
fn preflight_refuses_a_wrong_front_app_unless_told_and_never_shares_textedit() {
    let o = Opts::default();
    assert!(preflight(&o, false, Some("Terminal"), false, true).unwrap_err().contains("macOS only"));
    assert!(preflight(&o, true, Some("Terminal"), false, true).is_ok());
    assert!(preflight(&o, true, Some("ghostty"), false, true).is_ok(), "case does not matter");
    assert!(preflight(&o, true, Some("T3 Code (Nightly)"), false, true).is_ok(), "an edition in brackets is the same app");
    assert!(preflight(&o, true, Some("Terminally Ill"), false, true).is_err(), "a longer name is another app");
    let e = preflight(&o, true, Some("Safari"), false, true).unwrap_err();
    assert!(e.contains("Safari is in front") && e.contains("--proceed") && e.contains("--expect-front"), "{e}");
    assert!(preflight(&o, true, None, false, true).unwrap_err().contains("cannot read"));
    let told = Opts { proceed: true, ..Opts::default() };
    assert!(preflight(&told, true, Some("Safari"), false, true).is_ok());
    assert!(preflight(&told, true, None, false, true).is_ok());
    let mine = Opts { expect_front: vec!["MyTerm".into()], ..Opts::default() };
    assert!(preflight(&mine, true, Some("MyTerm"), false, true).is_ok());
    assert!(preflight(&mine, true, Some("Terminal"), false, true).is_err(), "--expect-front replaces the default list");
    // TextEdit already running: refused even with --proceed, unless no native check runs
    assert!(preflight(&told, true, Some("Terminal"), true, true).unwrap_err().contains("quit TextEdit"));
    assert!(preflight(&o, true, Some("Terminal"), true, false).is_ok());
}

#[test]
fn a_results_directory_must_be_empty_or_already_ours() {
    let d = tmp("results");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("notes.txt"), "mine").unwrap();
    assert!(prepare_results(&d).unwrap_err().contains("not a selftest results directory"));
    std::fs::remove_file(d.join("notes.txt")).unwrap();
    assert!(prepare_results(&d).unwrap().is_empty());
    assert!(d.join(MARKER).exists());
    std::fs::write(d.join("junk.json"), "{not json").unwrap();
    assert!(prepare_results(&d).unwrap().is_empty(), "a broken file is not a result");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_sitting_that_is_refused_creates_and_starts_nothing() {
    let d = tmp("refused");
    let mut svc = FakeSvc::new(d.join("base"));
    svc.front = vec!["Mail".into()];
    let e = run_sitting(&opts(d.join("r")), &mut svc, &synthetic(), true, &mut vec![]).unwrap_err();
    assert!(e.contains("Mail is in front"));
    assert!(!svc.started && !d.join("base").exists(), "no scratch directory, no daemon");
    let mut svc = FakeSvc::new(d.join("base"));
    svc.textedit_running = true;
    assert!(run_sitting(&opts(d.join("r")), &mut svc, &synthetic(), true, &mut vec![]).unwrap_err().contains("TextEdit is running"));
    assert!(!svc.started);
    let _ = std::fs::remove_dir_all(&d);
}

// ---------------------------------------------------------------- cleanup

#[test]
fn cleanup_runs_last_in_first_out_once_each_past_failures() {
    let mut c = Cleanup::default();
    c.push(CleanupStep::RemoveDir { path: "/tmp/dh-selftest-x".into() });
    c.push(CleanupStep::StopDaemon { label: "main".into(), pid: 9 });
    c.push(CleanupStep::QuitApp { app: APP.into() });
    c.push(CleanupStep::QuitApp { app: APP.into() });
    c.push(CleanupStep::CloseWindow { app: "Finder".into(), title_has: TOKEN.into() });
    let mut order = vec![];
    let lines = c.run(|s| { order.push(s.clone()); if matches!(s, CleanupStep::QuitApp { .. }) { Err("still_running".into()) } else { Ok("ok".into()) } });
    assert_eq!(order.len(), 4, "a step pushed twice runs once");
    assert!(matches!(order[0], CleanupStep::CloseWindow { .. }) && matches!(order[3], CleanupStep::RemoveDir { .. }), "{order:?}");
    assert_eq!(lines.iter().filter(|l| !l.ok).count(), 1);
    assert!(lines[1].step.contains("quit TextEdit") && lines[1].detail == "still_running");
    assert!(c.run(|_| Ok(String::new())).is_empty(), "each step once");
}

#[test]
fn only_a_directory_the_kit_made_is_removed() {
    let d = tmp("rm");
    std::fs::create_dir_all(d.join("keep")).unwrap();
    assert!(remove_scratch_dir(&d.join("keep")).unwrap_err().contains("refused"));
    assert!(d.join("keep").exists());
    let s = Scratch::create(&d.join(format!("dh-selftest-{TOKEN}")), TOKEN).unwrap();
    assert!(s.doc.exists() && s.pick.exists() && s.traces.is_dir());
    assert!(s.doc_title().contains(TOKEN) && s.folder_title().contains(TOKEN));
    assert!(std::fs::read_to_string(&s.doc).unwrap().contains("QUICK BROWN FOX"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&s.traces).unwrap().permissions().mode() & 0o777, 0o700);
    }
    assert!(remove_scratch_dir(&s.dir).unwrap().contains("removed"));
    assert!(!s.dir.exists());
    assert!(remove_scratch_dir(&s.dir).unwrap().contains("already gone"));
    let _ = std::fs::remove_dir_all(&d);
}

// ---------------------------------------------------------------- whole sittings

#[test]
fn a_sitting_runs_every_check_writes_evidence_and_a_summary_and_cleans_up() {
    let d = tmp("sitting");
    let mut svc = FakeSvc::new(d.join("base"));
    svc.answers = VecDeque::from(vec![true, false]); // the foreground check: yes to the first step, no to the second
    let o = opts(d.join("r"));
    let mut out = vec![];
    let s = run_sitting(&o, &mut svc, &synthetic(), true, &mut out).unwrap();
    let printed = String::from_utf8(out).unwrap();
    assert_eq!(status_of(&s, "a-pass").0, Status::Pass);
    assert_eq!(status_of(&s, "b-fail"), (Status::Fail, "broken".into()));
    assert_eq!(status_of(&s, "c-tool").0, Status::Pass);
    assert_eq!(status_of(&s, "d-fg"), (Status::Pass, "true false".into()));
    assert_eq!(status_of(&s, "f-last").1, "approved before me: 1", "the focus check knows how many foreground steps were approved");
    assert!(svc.asked.iter().all(|q| q.contains("MOVES THE POINTER") && q.contains("hands the front back to Terminal")), "{:?}", svc.asked);
    // evidence on disk
    let v: Value = serde_json::from_str(&std::fs::read_to_string(o.results.join("b-fail.json")).unwrap()).unwrap();
    assert_eq!((v["status"].as_str(), v["evidence"]["why"].as_str(), v["front_before"].as_str()), (Some("fail"), Some("because"), Some("Terminal")));
    let c: Value = serde_json::from_str(&std::fs::read_to_string(o.results.join("c-tool.json")).unwrap()).unwrap();
    assert_eq!(c["calls"][0]["tool"], "read_tree", "the calls a check made are kept");
    let fg: Value = serde_json::from_str(&std::fs::read_to_string(o.results.join("d-fg.json")).unwrap()).unwrap();
    assert_eq!(fg["foreground_steps"], 1);
    assert!(o.results.join("setup.json").exists() && o.results.join("summary.md").exists() && o.results.join("runs.jsonl").exists());
    let summary = std::fs::read_to_string(o.results.join("summary.md")).unwrap();
    assert!(summary.contains("| R9.2 | `b-fail` fails | FAIL | broken | `b-fail.json` |"), "{summary}");
    assert!(summary.contains("(unchanged)") && summary.contains("## Cleanup"));
    // the cleanup: the scratch directory is gone, and every step was printed
    assert!(!d.join("base").join(format!("dh-selftest-{TOKEN}")).exists());
    assert!(printed.contains("cleanup:") && printed.contains("quit TextEdit") && printed.contains("close the Finder window") && printed.contains("removed"), "{printed}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_front_app_change_fails_that_check_and_stops_the_sitting_but_not_the_cleanup() {
    let d = tmp("front");
    let mut svc = FakeSvc::new(d.join("base"));
    // front_app calls: 1 preflight, 2 and 3 around setup, 4 and 5 around a-pass, 6 and 7 around b-fail: TextEdit came forward during b-fail
    svc.change_front_at = Some((7, "TextEdit".into()));
    let s = run_sitting(&opts(d.join("r")), &mut svc, &synthetic(), true, &mut vec![]).unwrap();
    assert_eq!(status_of(&s, "a-pass").0, Status::Pass);
    let (st, why) = status_of(&s, "b-fail");
    assert_eq!(st, Status::Fail);
    assert!(why.contains("front app changed from Terminal to TextEdit"), "{why}");
    for id in ["c-tool", "d-fg", "e-person", "f-last"] {
        let (st, why) = status_of(&s, id);
        assert_eq!(st, Status::Skip, "{id}");
        assert!(why.contains("the sitting stopped"), "{id}: {why}");
    }
    assert!(s.stopped.as_deref().unwrap().contains("b-fail"));
    assert!(!s.cleanup.is_empty() && s.cleanup.iter().all(|l| l.ok));
    assert_eq!(s.front_end.as_deref(), Some("TextEdit"));
    assert!(summary(&s).contains("**CHANGED**"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_second_sitting_resumes_keeps_what_passed_and_runs_the_rest() {
    let d = tmp("resume");
    let o = opts(d.join("r"));
    let mut svc = FakeSvc::new(d.join("base"));
    svc.interactive = false;
    let first = run_sitting(&o, &mut svc, &synthetic(), true, &mut vec![]).unwrap();
    assert!(status_of(&first, "d-fg").1.contains("interactive") && status_of(&first, "e-person").1.contains("interactive"));
    assert!(svc.asked.is_empty(), "nobody is asked anything without a terminal");
    let mut svc = FakeSvc::new(d.join("base"));
    svc.answers = VecDeque::from(vec![false, false]);
    let mut out = vec![];
    let second = run_sitting(&o, &mut svc, &synthetic(), true, &mut out).unwrap();
    let printed = String::from_utf8(out).unwrap();
    assert!(printed.contains("PASS a-pass (earlier sitting"), "{printed}");
    assert!(second.results.iter().any(|(r, old)| r.id == "a-pass" && *old));
    assert!(second.results.iter().any(|(r, old)| r.id == "b-fail" && !old), "a failure runs again");
    assert_eq!(status_of(&second, "e-person").0, Status::Pass, "the person is here this time");
    assert!(second.results.iter().any(|(r, old)| r.id == "f-last" && !old), "the always check runs every sitting");
    assert!(summary(&second).contains("PASS (earlier sitting)"));
    assert_eq!(std::fs::read_to_string(o.results.join("runs.jsonl")).unwrap().lines().count(), 2);
    // a third sitting that leaves b-fail out keeps its failure (and its evidence file), marked as earlier
    let mut svc = FakeSvc::new(d.join("base"));
    let third = run_sitting(&Opts { skip: vec!["b-fail".into()], ..o.clone() }, &mut svc, &synthetic(), true, &mut vec![]).unwrap();
    assert!(third.results.iter().any(|(r, old)| r.id == "b-fail" && *old && r.status == Status::Fail));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(o.results.join("b-fail.json")).unwrap()).unwrap();
    assert_eq!(v["status"], "fail", "the earlier evidence is not overwritten by a skip");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_failed_setup_skips_the_native_checks_and_still_cleans_up() {
    let d = tmp("setup");
    let mut svc = FakeSvc::new(d.join("base"));
    svc.handler = Rc::new(RefCell::new(|name: &str, _a: &Value| if name == "open_resource" { Reply::err("error: policy_blocked") } else { Reply::ok("") }));
    let s = run_sitting(&opts(d.join("r")), &mut svc, &synthetic(), true, &mut vec![]).unwrap();
    for (r, _) in &s.results { assert!(r.status == Status::Skip && r.reason.contains("setup failed"), "{}: {}", r.id, r.reason); }
    assert!(s.cleanup.iter().any(|l| l.step.contains("remove")));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn browser_only_sittings_need_no_daemon_and_run_only_the_named_scripts() {
    let d = tmp("browser");
    let mut svc = FakeSvc::new(d.join("base"));
    svc.textedit_running = true; // not refused: no native check runs
    svc.repo = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
    svc.run_answer = CmdOut { status: Some(77), stdout: "skipped: no Chrome for Testing\n".into(), ..CmdOut::default() };
    let o = Opts { no_desktop: true, ..opts(d.join("r")) };
    let s = run_sitting(&o, &mut svc, &registry(), true, &mut vec![]).unwrap();
    assert!(!svc.started, "no daemon for browser checks");
    let scripts: Vec<String> = svc.ran.iter().map(|a| a[1].clone()).collect();
    assert_eq!(scripts, checks::browser_scripts().to_vec());
    assert!(svc.ran.iter().all(|a| a[0] == "node"));
    assert_eq!(status_of(&s, "r6.11-captcha").0, Status::Skip, "77 is a skip");
    svc.run_answer.status = Some(1);
    let s = run_sitting(&Opts { only: vec!["R6.10".into()], ..o }, &mut svc, &registry(), true, &mut vec![]).unwrap();
    assert_eq!(status_of(&s, "r6.10-stable-ids").0, Status::Fail);
    let _ = std::fs::remove_dir_all(&d);
}

// ---------------------------------------------------------------- checks against the fake platform

fn ctx_run(check: &str, svc: &mut FakeSvc, desk: Box<dyn Desk>) -> (Verdict, Vec<Value>, u32) {
    let s = Scratch::plan(&svc.base, TOKEN);
    let c = registry().into_iter().find(|c| c.id == check).unwrap();
    let mut ctx = Ctx { svc, desk: Some(desk), scratch: Some(&s), calls: vec![], fg_steps: 0, fg_total_before: 0, front: Some("Terminal".into()) };
    let v = (c.run)(&mut ctx);
    (v, ctx.calls, ctx.fg_steps)
}

#[test]
fn the_fake_textedit_reads_the_way_the_checks_parse_it() {
    let mut d = engine_desk();
    let t = d.tool("read_tree", json!({"app": APP})).text;
    let ls = lines(&t);
    let a = super::desk::in_window(&ls, TOKEN, "TextArea").unwrap_or_else(|| panic!("{t}"));
    assert!(a.value.as_deref().unwrap().contains("QUICK BROWN FOX"));
}

#[test]
fn the_undo_check_passes_on_the_fake_platform() {
    let mut svc = FakeSvc::new(tmp("undo"));
    let (v, calls, _) = ctx_run("r3.8-undo", &mut svc, engine_desk());
    assert_eq!(v.status, Status::Pass, "{}: {:?}", v.reason, calls);
}

#[test]
fn the_rollback_check_passes_on_the_fake_platform() {
    let mut svc = FakeSvc::new(tmp("rollback"));
    let (v, calls, _) = ctx_run("r3.4-rollback", &mut svc, engine_desk());
    assert_eq!(v.status, Status::Pass, "{}: {:?}", v.reason, calls);
}

#[test]
fn the_pointer_check_fails_when_a_click_behind_is_not_refused_and_asks_before_each_step() {
    // the fake platform has no front: a click is just done, which on a real desktop would be the bug
    let mut svc = FakeSvc::new(tmp("pointer"));
    let (v, _, fg) = ctx_run("r1.3-pointer", &mut svc, engine_desk());
    assert_eq!(v.status, Status::Fail);
    assert!(v.reason.contains("foreground_required"), "{}", v.reason);
    assert_eq!(fg, 0);
    assert!(svc.asked.is_empty(), "nothing is asked before the refusal is seen");
    // a scripted daemon that refuses behind, and a person who says no to every step: skipped, never run
    let mut svc = FakeSvc::new(tmp("pointer2"));
    svc.started = true;
    svc.handler = Rc::new(RefCell::new(|name: &str, a: &Value| match name {
        "click_at" => Reply::err("error: foreground_required: TextEdit is not in front"),
        "list_windows" => Reply::ok(format!("[0] \"deskhand-selftest-{TOKEN}.txt\" @100,100 600x400 main\n")),
        "read_tree" => Reply::ok(format!("e1 Application \"TextEdit\"\n  e2 Window \"deskhand-selftest-{TOKEN}.txt\"\n    e3 TextArea \"\" = \"x\"\n")),
        _ => Reply::err(format!("unexpected {name} {a}")),
    }));
    let desk = svc.session("x").unwrap();
    let (v, calls, fg) = ctx_run("r1.3-pointer", &mut svc, desk);
    assert_eq!(v.status, Status::Skip, "{}", v.reason);
    assert_eq!((fg, svc.asked.len()), (0, 4), "one question per step");
    assert!(!calls.iter().any(|c| c["session"] == "foreground" && c["tool"] != "read_tree"), "no pointer action without a yes");
}

#[test]
fn the_focus_check_fails_on_any_steal_on_the_private_daemon() {
    let mut svc = FakeSvc::new(tmp("focus"));
    svc.started = true;
    svc.handler = Rc::new(RefCell::new(|_: &str, _: &Value| Reply::ok("{\"focus_steals\": 1, \"late_focus_steals\": 0}")));
    let desk = svc.session("x").unwrap();
    let (v, _, _) = ctx_run(FOCUS_ID, &mut svc, desk);
    assert_eq!(v.status, Status::Fail);
    assert!(v.reason.contains("private daemon 1"), "{}", v.reason);
    let mut svc = FakeSvc::new(tmp("focus2"));
    let (v, _, _) = ctx_run(FOCUS_ID, &mut svc, engine_desk());
    assert_eq!(v.status, Status::Pass, "{}", v.reason);
}

#[test]
fn small_parsers() {
    assert_eq!(checks::picker_id("panels: 1\npicker_id=fp-12ab window=0\n").as_deref(), Some("fp-12ab"));
    assert_eq!(checks::picker_id("panels: 0"), None);
    assert_eq!(checks::tally("TTHHHE"), (3, 2, 1));
}

// ---------------------------------------------------------------- r4.5: the kit's own secure field

fn secret_world(leak: bool) -> (FakeSvc, Scratch, String) {
    let base = tmp(if leak { "secret-leak" } else { "secret" });
    std::fs::create_dir_all(&base).unwrap();
    let s = Scratch::create(&base.join(format!("dh-selftest-{TOKEN}")), TOKEN).unwrap();
    let secret = s.secret().unwrap();
    let mut svc = FakeSvc::new(base);
    svc.started = true;
    svc.run_answer = CmdOut { status: Some(0), stdout: format!("{secret}\n"), ..CmdOut::default() };
    let echo = secret.clone();
    svc.handler = Rc::new(RefCell::new(move |name: &str, a: &Value| match name {
        "list_windows" => Reply::ok(format!("[0] \"deskhand-selftest-secure-{TOKEN}\" @60,60 440x110\n")),
        "read_tree" => Reply::ok(format!("e1 Application \"osascript\"\n e2 Window \"deskhand-selftest-secure-{TOKEN}\"\n  e3 SecureTextField \"\"\n")),
        "perform" => Reply::ok("focused"),
        "type_secret" if a["name"] == "selftest_pw" => Reply::ok(if leak { format!("typed {echo}") } else { "typed the secret; not read back".into() }),
        "type_secret" => Reply::err("error: policy_blocked: the secret is not bound to osascript"),
        _ => Reply::err(format!("unexpected {name}")),
    }));
    (svc, s, secret)
}

#[test]
fn the_secret_check_compares_the_field_without_ever_keeping_the_value() {
    let (mut svc, s, secret) = secret_world(false);
    let desk = svc.session("x").unwrap();
    let c = registry().into_iter().find(|c| c.id == "r4.5-type-secret").unwrap();
    let mut ctx = Ctx { svc: &mut svc, desk: Some(desk), scratch: Some(&s), calls: vec![], fg_steps: 0, fg_total_before: 0, front: None };
    let v = (c.run)(&mut ctx);
    assert_eq!(v.status, Status::Pass, "{}", v.reason);
    let kept = format!("{} {:?} {:?}", v.reason, v.evidence, ctx.calls);
    assert!(!kept.contains(&secret), "the value is never kept");
    assert_eq!(v.evidence["field_holds_secret"], true);
    assert!(svc.ran.iter().any(|a| a[0] == "osascript" && a[1] == "-l" && a[2] == "JavaScript"), "{:?}", svc.ran);
    let _ = std::fs::remove_dir_all(&svc.base);
}

#[test]
fn a_secret_in_an_answer_fails_the_check_and_is_blanked_in_the_evidence() {
    let (mut svc, s, secret) = secret_world(true);
    let desk = svc.session("x").unwrap();
    let c = registry().into_iter().find(|c| c.id == "r4.5-type-secret").unwrap();
    let mut ctx = Ctx { svc: &mut svc, desk: Some(desk), scratch: Some(&s), calls: vec![], fg_steps: 0, fg_total_before: 0, front: None };
    let v = (c.run)(&mut ctx);
    assert_eq!(v.status, Status::Fail);
    assert!(v.reason.contains("leaked in an answer: true"), "{}", v.reason);
    let kept = format!("{} {:?} {:?}", v.reason, v.evidence, ctx.calls);
    assert!(!kept.contains(&secret) && kept.contains("<secret>"));
    let _ = std::fs::remove_dir_all(&svc.base);
}

#[test]
fn each_sitting_gets_its_own_owner_only_secret() {
    let d = tmp("secrets");
    std::fs::create_dir_all(&d).unwrap();
    let a = Scratch::create(&d.join("dh-selftest-a"), "a").unwrap();
    let b = Scratch::create(&d.join("dh-selftest-b"), "b").unwrap();
    assert_ne!(a.secret().unwrap(), b.secret().unwrap());
    assert!(a.secret().unwrap().len() >= 20);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&a.secrets).unwrap().permissions().mode() & 0o777, 0o600, "the daemon refuses a secrets file others can read");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Compiled, never run: running it would draw a window on this machine's screen.
#[cfg(target_os = "macos")]
#[test]
fn the_secure_field_script_compiles() {
    let d = tmp("jxa");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("f.js"), checks::FIELD_SCRIPT).unwrap();
    let out = std::process::Command::new("osacompile").args(["-l", "JavaScript", "-o"]).arg(d.join("f.scpt")).arg(d.join("f.js")).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn every_deskhand_command_line_a_check_runs_is_one_the_parser_takes() {
    for argv in checks::subcommand_argvs("/tmp/dh-selftest-x/m.sock", "/tmp/dh-selftest-x/file") {
        assert_eq!(argv[0], "deskhand");
        if let Err(e) = crate::args::parse(&argv[1..]) { panic!("{argv:?}: {e}"); }
    }
}

#[test]
fn both_private_daemons_command_lines_parse_and_see_only_the_scratch_apps() {
    let s = Scratch::plan(std::path::Path::new("/tmp/dh-selftest-x"), "x");
    for label in ["main", "foreground"] {
        let argv = daemon_argv(&s, label);
        let cli = crate::args::parse(&argv).unwrap_or_else(|e| panic!("{label}: {e}"));
        assert_eq!(cli.allow.as_deref(), Some(&["TextEdit".to_string(), "Finder".into(), "osascript".into()][..]), "{label}");
        assert!(std::path::Path::new(cli.socket.as_deref().unwrap()).starts_with(&s.dir) && std::path::Path::new(cli.audit.as_deref().unwrap()).starts_with(&s.dir));
        assert_eq!(cli.foreground == deskhand_core::ForegroundRule::default(), label == "main", "only the second daemon takes the front");
    }
    let main = crate::args::parse(&daemon_argv(&s, "main")).unwrap();
    main.site_policy().expect("the daemon builds its site policy from these flags at start-up");
    assert_eq!(main.upload_dirs, vec![s.folder.to_string_lossy().into_owned()], "the Open panel may take files from the scratch folder only");
    assert_eq!(main.record.as_deref(), Some(s.traces.to_str().unwrap()));
    assert!(main.secret_binds.iter().all(|(_, apps)| apps == &vec!["osascript".to_string()]));
}
