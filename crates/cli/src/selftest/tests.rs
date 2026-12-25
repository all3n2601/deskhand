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

/// A directory under the temp dir for one test, removed when the test ends, passed or failed.
struct Tmp(PathBuf);
impl std::ops::Deref for Tmp { type Target = PathBuf; fn deref(&self) -> &PathBuf { &self.0 } }
impl AsRef<std::path::Path> for Tmp { fn as_ref(&self) -> &std::path::Path { &self.0 } }
impl Drop for Tmp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

const UNIT: &str = "dh-st-unit-";

fn tmp_path(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("{UNIT}{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn tmp(name: &str) -> Tmp { Tmp(tmp_path(name)) }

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
    real_daemon: Option<PathBuf>,
    /// What `on_this_space` answers.
    space: Option<bool>,
}

/// A fake whose base is a test's own temp directory removes it when the test ends, passed or failed.
impl Drop for FakeSvc {
    fn drop(&mut self) {
        if self.base.file_name().is_some_and(|n| n.to_string_lossy().starts_with(UNIT)) { let _ = std::fs::remove_dir_all(&self.base); }
    }
}

impl FakeSvc {
    fn new(base: PathBuf) -> Self {
        Self {
            base, front: vec!["Terminal".into()], front_calls: 0, change_front_at: None, interactive: true, answers: VecDeque::new(),
            told: vec![], asked: vec![], handler: friendly(), use_engine: false, started: false, textedit_running: false,
            cleanup: Cleanup::default(), fg_running: false, ran: vec![], run_answer: CmdOut { status: Some(0), ..CmdOut::default() }, repo: None, real_daemon: None, space: Some(true),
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
    fn on_this_space(&mut self, _app: &str, _t: &str) -> Option<bool> { self.space }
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
    fn real_daemon(&self) -> Option<PathBuf> { self.real_daemon.clone() }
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

fn opts(results: PathBuf) -> Opts { Opts { results, build: "build-a".into(), ..Opts::default() } }

fn need(desktop: bool) -> Needs { Needs { desktop, ..Needs::default() } }

fn c_pass(_: &mut Ctx) -> Verdict { Verdict::pass("fine") }
fn c_fail(_: &mut Ctx) -> Verdict { Verdict::fail("broken").with("why", "because") }
fn c_tool(ctx: &mut Ctx) -> Verdict { let r = ctx.tool("read_tree", json!({"app": APP})); Verdict::check(!r.error, "read", "no read") }
fn c_fg(ctx: &mut Ctx) -> Verdict { let a = ctx.ask_foreground("one click"); let b = ctx.ask_foreground("one hover"); Verdict::pass(format!("{a} {b}")) }
fn c_last(ctx: &mut Ctx) -> Verdict { Verdict::pass(format!("approved before me: {}", ctx.fg_total_before)) }
fn c_panic(_: &mut Ctx) -> Verdict { panic!("a bug in a check") }

thread_local! {
    /// The results directory `c_pull_rug` removes, so the next evidence file cannot be written.
    static RUG: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}
fn c_pull_rug(_: &mut Ctx) -> Verdict {
    RUG.with(|r| if let Some(p) = r.borrow().as_ref() { let _ = std::fs::remove_dir_all(p); });
    Verdict::pass("removed the results directory")
}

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
    assert!(a("--only R1.33").unwrap_err().contains("no check is called"), "a roadmap row no check covers is refused, not taken as nothing to run");
    assert!(a("--skip R9").is_err());
    assert_eq!(a("--only r1.3,s6").unwrap().only, vec!["r1.3", "s6"], "rows in any case");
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
        evidence: json!({"k": 1}).as_object().unwrap().clone(), calls: vec![json!({"tool": "undo"})], build: "0.1.0+9-9".into(),
    };
    let v = r.to_json();
    assert_eq!(v["schema"], RESULT_SCHEMA);
    for k in ["id", "rows", "title", "status", "reason", "started_unix_ms", "duration_ms", "front_before", "front_after", "foreground_steps", "evidence", "calls", "deskhand_version", "build"] {
        assert!(v.get(k).is_some(), "{k}");
    }
    let back = CheckResult::from_json(&v).unwrap();
    assert_eq!((back.id.as_str(), back.status, back.foreground_steps, back.calls.len(), back.build.as_str()), ("r3.8-undo", Status::Fail, 2, 1, "0.1.0+9-9"));
    let mut old = v.clone();
    old.as_object_mut().unwrap().remove("build");
    assert_eq!(CheckResult::from_json(&old).unwrap().build, "unknown", "a result from before builds were stamped matches no build");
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

fn ctx_run(check: &str, svc: &mut FakeSvc, desk: Box<dyn Desk>) -> (Verdict, Vec<Value>, u32) { ctx_run_with(check, svc, desk, false) }

fn ctx_run_with(check: &str, svc: &mut FakeSvc, desk: Box<dyn Desk>, include_real_daemon: bool) -> (Verdict, Vec<Value>, u32) {
    let s = Scratch::plan(&svc.base, TOKEN);
    let c = registry().into_iter().find(|c| c.id == check).unwrap();
    let mut ctx = Ctx { svc, desk: Some(desk), scratch: Some(&s), calls: vec![], fg_steps: 0, fg_total_before: 0, front: Some("Terminal".into()), include_real_daemon };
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
    let mut svc = FakeSvc::new(tmp_path("undo"));
    let (v, calls, _) = ctx_run("r3.8-undo", &mut svc, engine_desk());
    assert_eq!(v.status, Status::Pass, "{}: {:?}", v.reason, calls);
}

#[test]
fn the_rollback_check_passes_on_the_fake_platform() {
    let mut svc = FakeSvc::new(tmp_path("rollback"));
    let (v, calls, _) = ctx_run("r3.4-rollback", &mut svc, engine_desk());
    assert_eq!(v.status, Status::Pass, "{}: {:?}", v.reason, calls);
}

/// A daemon with `--foreground block`: a dry run says it would be refused, a real click is refused; the reads see the scratch area.
fn blocking(real_click_refused: bool) -> Handler {
    Rc::new(RefCell::new(move |name: &str, a: &Value| match name {
        "click_at" if a["dry_run"] == true => Reply::ok("dry run: nothing was done\nwould be REFUSED (foreground_required): pointer actions require TextEdit in front\n"),
        "click_at" if real_click_refused => Reply::err("error: foreground_required: TextEdit is not in front"),
        "click_at" | "hover" | "drag" | "scroll" => Reply::ok("done"),
        "list_windows" => Reply::ok(format!("[0] \"deskhand-selftest-{TOKEN}.txt\" @100,100 600x400 main\n")),
        "read_tree" => Reply::ok(format!("e1 Application \"TextEdit\"\n  e2 Window \"deskhand-selftest-{TOKEN}.txt\"\n    e3 TextArea \"\" = \"x\"\n")),
        _ => Reply::err(format!("unexpected {name} {a}")),
    }))
}

fn real_pointer_calls(calls: &[Value]) -> Vec<&Value> {
    calls.iter().filter(|c| ["click_at", "hover", "drag", "scroll"].contains(&c["tool"].as_str().unwrap_or("")) && c["args"]["dry_run"] != true).collect()
}

#[test]
fn the_pointer_check_sends_nothing_real_before_a_yes() {
    // the fake platform has no front: even the dry run says the click would be done, which on a real desktop is the bug
    let mut svc = FakeSvc::new(tmp_path("pointer"));
    let (v, calls, fg) = ctx_run("r1.3-pointer", &mut svc, engine_desk());
    assert_eq!(v.status, Status::Fail);
    assert!(v.reason.contains("dry run") && v.reason.contains("foreground_required"), "{}", v.reason);
    assert_eq!(fg, 0);
    assert!(svc.asked.is_empty(), "the dry run is judged before anything is asked");
    assert!(real_pointer_calls(&calls).is_empty(), "the dry run is the only pointer call: {calls:?}");
    assert!(!svc.fg_running);

    // a person who says no to the probe and to every step: skipped, nothing real sent, the foreground daemon never started
    let mut svc = FakeSvc::new(tmp_path("pointer2"));
    svc.started = true;
    svc.handler = blocking(true);
    let desk = svc.session("x").unwrap();
    let (v, calls, fg) = ctx_run("r1.3-pointer", &mut svc, desk);
    assert_eq!(v.status, Status::Skip, "{}", v.reason);
    assert_eq!((fg, svc.asked.len()), (0, 5), "the probe, then one question per step");
    assert!(svc.asked[0].contains("PROBE") && svc.asked[0].contains("MUST be refused"), "{}", svc.asked[0]);
    assert!(real_pointer_calls(&calls).is_empty(), "no real pointer call without a yes: {calls:?}");
    assert!(!svc.fg_running, "the --foreground allow daemon starts only at a yes");
}

#[test]
fn the_pointer_probe_after_a_yes_must_be_refused() {
    let mut svc = FakeSvc::new(tmp_path("pointer3"));
    svc.started = true;
    svc.handler = blocking(false);
    svc.answers = VecDeque::from(vec![true]);
    let desk = svc.session("x").unwrap();
    let (v, calls, _) = ctx_run("r1.3-pointer", &mut svc, desk);
    assert_eq!(v.status, Status::Fail);
    assert!(v.reason.contains("real click") && v.reason.contains("not refused"), "{}", v.reason);
    assert_eq!(real_pointer_calls(&calls).len(), 1, "the one probe, sent after the yes");
    assert!(!svc.fg_running);
}

#[test]
fn the_pointer_steps_are_anchored_and_the_foreground_daemon_starts_at_the_first_yes() {
    let mut svc = FakeSvc::new(tmp_path("pointer4"));
    svc.started = true;
    svc.handler = blocking(true);
    // probe yes (refused), click no, hover yes, drag yes, scroll no
    svc.answers = VecDeque::from(vec![true, false, true, true, false]);
    let desk = svc.session("x").unwrap();
    let (v, calls, fg) = ctx_run("r1.3-pointer", &mut svc, desk);
    assert_eq!(v.status, Status::Pass, "{}", v.reason);
    assert!(v.reason.contains("a real click was refused"), "{}", v.reason);
    assert_eq!(fg, 2);
    assert!(svc.fg_running);
    let fg_calls: Vec<&Value> = calls.iter().filter(|c| c["session"] == "foreground").collect();
    let tools: Vec<&str> = fg_calls.iter().map(|c| c["tool"].as_str().unwrap()).collect();
    assert_eq!(tools, ["read_tree", "hover", "read_tree", "drag"], "a fresh read right before each step");
    for c in fg_calls.iter().filter(|c| c["tool"] != "read_tree") {
        assert!(c["args"]["id"] == "e3" && c["args"]["rx"].is_number() && c["args"].get("x").is_none(), "anchored to the text area: {c}");
    }
    for (tool, _) in checks::POINTER_STEPS {
        let a = checks::step_args(tool, "e9");
        assert!(a["id"] == "e9" && a["rx"].is_number() && a["ry"].is_number() && a.get("x").is_none() && a.get("y").is_none(), "{tool}: {a}");
        if tool == "drag" { assert!(a["to_id"] == "e9" && a["to_rx"].is_number() && a.get("to_x").is_none(), "{a}"); }
    }
    assert_eq!(checks::probe_args("e9", true)["dry_run"], true);
    assert!(checks::probe_args("e9", false).get("dry_run").is_none());
}

#[test]
fn the_focus_check_fails_on_any_steal_on_the_private_daemon() {
    let mut svc = FakeSvc::new(tmp_path("focus"));
    svc.started = true;
    svc.handler = Rc::new(RefCell::new(|_: &str, _: &Value| Reply::ok("{\"focus_steals\": 1, \"late_focus_steals\": 0}")));
    let desk = svc.session("x").unwrap();
    let (v, _, _) = ctx_run(FOCUS_ID, &mut svc, desk);
    assert_eq!(v.status, Status::Fail);
    assert!(v.reason.contains("private daemon 1"), "{}", v.reason);
    let mut svc = FakeSvc::new(tmp_path("focus2"));
    let (v, _, _) = ctx_run(FOCUS_ID, &mut svc, engine_desk());
    assert_eq!(v.status, Status::Pass, "{}", v.reason);
    // metrics nobody could read are not a count of zero
    for answer in ["{}", "not json", "{\"late_focus_steals\": 0}"] {
        let mut svc = FakeSvc::new(tmp_path("focus3"));
        svc.started = true;
        let a = answer.to_string();
        svc.handler = Rc::new(RefCell::new(move |_: &str, _: &Value| Reply::ok(a.clone())));
        let desk = svc.session("x").unwrap();
        let (v, _, _) = ctx_run(FOCUS_ID, &mut svc, desk);
        assert_eq!(v.status, Status::Fail, "{answer}: {}", v.reason);
    }
    assert!(checks::focus_steals("", true, "private").is_err(), "a failed call");
    assert_eq!(checks::focus_steals("{\"focus_steals\": 2, \"late_focus_steals\": 1}", false, "private"), Ok(3));
    assert_eq!(checks::focus_steals("{\"focus_steals\": 0}", false, "private"), Ok(0));
    // the foreground daemon's metrics must be readable too when it ran
    let mut svc = FakeSvc::new(tmp_path("focus4"));
    svc.started = true;
    svc.fg_running = true;
    let n = Rc::new(RefCell::new(0));
    let n2 = n.clone();
    svc.handler = Rc::new(RefCell::new(move |_: &str, _: &Value| { *n2.borrow_mut() += 1; Reply::ok(if *n2.borrow() == 1 { "{\"focus_steals\": 0}" } else { "{}" }) }));
    let desk = svc.session("x").unwrap();
    let (v, _, _) = ctx_run(FOCUS_ID, &mut svc, desk);
    assert_eq!(v.status, Status::Fail, "{}", v.reason);
    assert!(v.reason.contains("foreground"), "{}", v.reason);
}

#[test]
fn the_rollback_check_needs_step_one_done_and_the_rolled_back_line() {
    let good = "stopped at step 2 of 2\n1. append_text: appended\n2. press: FAILED error: not_found: no element 0.99.99\nrolled back: step 1 append_text";
    let (m, t) = (" ROLLBACK-x", "seed x");
    assert!(checks::rollback_judge(true, good, t, m, "x").is_empty(), "{:?}", checks::rollback_judge(true, good, t, m, "x"));
    let no_line = good.replace("rolled back: step 1 append_text", "");
    assert!(checks::rollback_judge(true, &no_line, t, m, "x").iter().any(|b| b.contains("rolled back")));
    let step1_failed = "1. append_text: FAILED error: not_found\nrolled back: step 1 append_text";
    assert!(checks::rollback_judge(true, step1_failed, t, m, "x").iter().any(|b| b.contains("step 1")));
    assert!(!checks::rollback_judge(false, good, t, m, "x").is_empty(), "the batch must stop");
    assert!(!checks::rollback_judge(true, good, "seed x ROLLBACK-x", m, "x").is_empty(), "the append must be gone");
}

#[test]
fn the_top_check_reads_your_own_daemon_only_when_asked() {
    for include in [false, true] {
        let mut svc = FakeSvc::new(tmp_path(if include { "top2" } else { "top" }));
        svc.started = true;
        svc.run_answer = CmdOut { status: Some(0), stdout: "{\"active_sessions\": 1, \"actions\": 4, \"actions_per_minute\": 2.0}\n".into(), ..CmdOut::default() };
        let desk = svc.session("x").unwrap();
        let (v, _, _) = ctx_run_with("r7.8-top", &mut svc, desk, include);
        assert_eq!(v.status, Status::Pass, "{}", v.reason);
        assert_eq!(svc.ran.iter().any(|a| a.iter().any(|x| x == "--daemon")), include, "{:?}", svc.ran);
        assert!(svc.ran.iter().all(|a| a.iter().any(|x| x == "--socket") || include), "{:?}", svc.ran);
    }
}

#[test]
fn answers_are_no_unless_they_say_yes() {
    assert!(!is_yes(0, ""), "end of input");
    assert!(!is_yes(0, "y"), "nothing read is no, whatever the buffer holds");
    assert!(!is_yes(1, "\n"), "an empty line");
    assert!(is_yes(2, "y\n") && is_yes(4, "yes\n") && is_yes(4, " Y \n") && is_yes(5, "YES\r\n"));
    for no in ["n\n", "no\n", "yy\n", "yes please\n", "ja\n", "\u{1b}\u{1b}\n", "1\n"] { assert!(!is_yes(no.len(), no), "{no:?}"); }
}

#[test]
fn a_transport_failure_is_an_error_not_an_empty_answer() {
    let r = super::desk::reply_of(&Value::Null);
    assert!(r.error && r.says(super::desk::TRANSPORT), "{r:?}");
    assert!(super::desk::reply_of(&json!({"jsonrpc": "2.0", "id": 1})).error);
    assert!(!super::desk::reply_of(&json!({"result": {"content": [{"type": "text", "text": "ok"}]}})).error);
}

#[test]
fn scratch_names_are_random_and_the_directory_is_owner_only() {
    let (a, b) = (random_token(), random_token());
    assert_ne!(a, b);
    assert!(a.len() == 10 && a.chars().all(|c| c.is_ascii_hexdigit()), "{a}");
    let d = tmp("private");
    std::fs::create_dir_all(&*d).unwrap();
    let p = d.join("dh-selftest-p");
    make_private_dir(&p).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o700);
    }
    assert!(make_private_dir(&p).is_err(), "a directory that is already there (someone else's) is never reused");
}

#[test]
fn small_parsers() {
    assert_eq!(checks::picker_id("panels: 1\npicker_id=fp-12ab window=0\n").as_deref(), Some("fp-12ab"));
    assert_eq!(checks::picker_id("panels: 0"), None);
    assert_eq!(checks::tally("TTHHHE"), (3, 2, 1));
}

// ---------------------------------------------------------------- r4.5: the kit's own secure field

fn secret_world(leak: bool) -> (FakeSvc, Scratch, String) { secret_world_in(if leak { "secret-leak" } else { "secret" }, leak) }

fn secret_world_in(name: &str, leak: bool) -> (FakeSvc, Scratch, String) {
    let base = tmp_path(name);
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
    let mut ctx = Ctx { svc: &mut svc, desk: Some(desk), scratch: Some(&s), calls: vec![], fg_steps: 0, fg_total_before: 0, front: None, include_real_daemon: false };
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
    let mut ctx = Ctx { svc: &mut svc, desk: Some(desk), scratch: Some(&s), calls: vec![], fg_steps: 0, fg_total_before: 0, front: None, include_real_daemon: false };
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

// ---------------------------------------------------------------- builds, panics, errors, your own daemon

#[test]
fn a_pass_from_another_build_is_not_a_pass() {
    let d = tmp("build");
    let o = opts(d.join("r"));
    let mut svc = FakeSvc::new(d.join("base"));
    run_sitting(&o, &mut svc, &synthetic(), true, &mut vec![]).unwrap();
    let v: Value = serde_json::from_str(&std::fs::read_to_string(o.results.join("a-pass.json")).unwrap()).unwrap();
    assert_eq!(v["build"], "build-a", "every result is stamped with the build that ran it");
    // the same build: kept
    let mut svc = FakeSvc::new(d.join("base"));
    let same = run_sitting(&o, &mut svc, &synthetic(), true, &mut vec![]).unwrap();
    assert!(same.results.iter().any(|(r, old)| r.id == "a-pass" && *old));
    // another build: run again
    let b = Opts { build: "build-b".into(), ..o.clone() };
    let mut svc = FakeSvc::new(d.join("base"));
    let other = run_sitting(&b, &mut svc, &synthetic(), true, &mut vec![]).unwrap();
    assert!(other.results.iter().any(|(r, old)| r.id == "a-pass" && !old && r.build == "build-b"), "a pass by an older build runs again");
    // a result kept from another build says which build in the summary
    let c = Opts { build: "build-c".into(), skip: vec!["a-pass".into()], ..o.clone() };
    let mut svc = FakeSvc::new(d.join("base"));
    let kept = run_sitting(&c, &mut svc, &synthetic(), true, &mut vec![]).unwrap();
    let md = summary(&kept);
    assert!(md.contains("build `build-c`") && md.contains("(earlier sitting, build `build-b`)"), "{md}");
}

#[test]
fn a_check_that_panics_fails_and_the_sitting_goes_on_and_cleans_up() {
    let d = tmp("panic");
    let mut reg = synthetic();
    reg.insert(1, Check { id: "a2-panic", rows: &["R9.9"], title: "panics", needs: need(true), run: c_panic });
    let mut svc = FakeSvc::new(d.join("base"));
    let s = run_sitting(&opts(d.join("r")), &mut svc, &reg, true, &mut vec![]).unwrap();
    let (st, why) = status_of(&s, "a2-panic");
    assert_eq!(st, Status::Fail);
    assert!(why.contains("panicked") && why.contains("a bug in a check"), "{why}");
    assert_eq!(status_of(&s, "b-fail").0, Status::Fail, "the checks after it still ran");
    assert!(s.cleanup.iter().any(|l| l.step.contains("remove")) && svc.cleanup.is_empty());
}

#[test]
fn an_error_after_the_start_still_cleans_up_and_says_so() {
    let d = tmp("rug");
    let o = opts(d.join("r"));
    RUG.with(|r| *r.borrow_mut() = Some(o.results.clone()));
    let reg = vec![Check { id: "a-rug", rows: &["R9.1"], title: "rug", needs: need(true), run: c_pull_rug }];
    let mut svc = FakeSvc::new(d.join("base"));
    let mut out = vec![];
    let e = run_sitting(&o, &mut svc, &reg, true, &mut out).unwrap_err();
    RUG.with(|r| *r.borrow_mut() = None);
    let printed = String::from_utf8(out).unwrap();
    assert!(e.contains("cannot write") && e.contains("cleaned up"), "{e}");
    assert!(svc.cleanup.is_empty(), "every cleanup step ran");
    assert!(!d.join("base").join(format!("dh-selftest-{TOKEN}")).exists(), "the scratch directory is gone");
    assert!(printed.contains("STOPPING") && printed.contains("cleanup:") && printed.contains("removed"), "{printed}");
}

#[test]
fn your_own_daemon_is_named_at_the_start_and_a_resume_hint_follows_the_escape_check() {
    let d = tmp("real");
    let reg = vec![Check { id: checks::USER_STOP_ID, rows: &["R4.3"], title: "stop", needs: need(true), run: c_pass }];
    let mut svc = FakeSvc::new(d.join("base"));
    svc.real_daemon = Some(PathBuf::from("/tmp/your/deskhand.sock"));
    let mut out = vec![];
    let s = run_sitting(&opts(d.join("r")), &mut svc, &reg, true, &mut out).unwrap();
    let printed = String::from_utf8(out).unwrap();
    assert!(printed.contains("your own daemon runs at /tmp/your/deskhand.sock") && printed.contains("never connects to it"), "{printed}");
    assert!(printed.contains("deskhand resume --daemon"), "{printed}");
    assert!(summary(&s).contains("deskhand resume --daemon"));
    // skipped this time: no hint
    let mut svc = FakeSvc::new(d.join("base"));
    svc.real_daemon = Some(PathBuf::from("/tmp/your/deskhand.sock"));
    let s = run_sitting(&Opts { skip: vec![checks::USER_STOP_ID.into()], ..opts(d.join("r2")) }, &mut svc, &reg, true, &mut vec![]).unwrap();
    assert_eq!(resume_hint(&s), None);
    // no daemon of yours: no hint
    let mut svc = FakeSvc::new(d.join("base"));
    let s = run_sitting(&opts(d.join("r3")), &mut svc, &reg, true, &mut vec![]).unwrap();
    assert_eq!(resume_hint(&s), None);
}

// ---------------------------------------------------------------- r7.6: window leases through manage_window (#166)

#[test]
fn the_lease_check_uses_the_agents_path_and_names_the_refusals() {
    assert_eq!(checks::lease_args("e2", true), json!({"app": APP, "id": "e2", "op": "lease"}));
    assert_eq!(checks::lease_args("e2", false)["op"], "release");
    let ok = Reply::ok("appended");
    let locked = Reply::err("error: locked: session ab12 holds window [e2]");
    let no_lease = Reply::err("error: no_lease: window [e2] is leased by session cd34");
    let listed = "2 windows of TextEdit\n[e2] \"a\" @0,0 1x1\n[e5] \"b\" @0,0 1x1\nleases (only the holder may act there):\n[e2] \"a\": you, 30 s left unless you act\n[e5] \"b\": session cd34\n";
    let text = format!("seed LEASE-A-{TOKEN}");
    assert!(checks::leases_judge(&locked, listed, &ok, &no_lease, &text, TOKEN).is_empty());
    let any_error = Reply::err("error: not_found: no such element");
    assert!(!checks::leases_judge(&any_error, listed, &ok, &no_lease, &text, TOKEN).is_empty(), "any refusal is not the lease refusal");
    assert!(!checks::leases_judge(&locked, listed, &ok, &any_error, &text, TOKEN).is_empty(), "the other's edit must be refused no_lease, not anyhow");
    assert!(!checks::leases_judge(&locked, "[e2] \"a\" @0,0 1x1\n", &ok, &no_lease, &text, TOKEN).is_empty(), "the holders must be listed");
    assert!(!checks::leases_judge(&locked, listed, &ok, &no_lease, &format!("{text} LEASE-B-{TOKEN}"), TOKEN).is_empty());
    // the lease lines after the windows are not windows
    let ws = super::desk::windows(listed);
    assert_eq!(ws.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["e2", "e5"]);
}

#[test]
fn the_lease_check_is_skipped_in_process_where_there_are_no_window_leases() {
    let mut svc = FakeSvc::new(tmp_path("leases"));
    svc.started = true;
    svc.use_engine = true;
    let desk = svc.session("x").unwrap();
    let (v, calls, _) = ctx_run("r7.6-window-leases", &mut svc, desk);
    assert_eq!(v.status, Status::Skip, "{}: {calls:?}", v.reason);
    assert!(v.reason.contains("no window leases"), "{}", v.reason);
    assert!(calls.iter().any(|c| c["tool"] == "manage_window" && c["args"]["op"] == "lease"), "the agent's path, not a raw call: {calls:?}");
}

#[test]
fn a_subprocess_output_is_kept_to_a_bound_and_the_rest_is_drained() {
    let small = capture(std::io::Cursor::new(b"one\ntwo\n".to_vec()));
    assert_eq!(small, "one\ntwo\n");
    let big = vec![b'x'; (MAX_CAPTURE as usize) * 3 + 7];
    let mut r = std::io::Cursor::new(big);
    let kept = capture(&mut r);
    assert!(kept.len() < MAX_CAPTURE as usize + 100, "{}", kept.len());
    assert!(kept.ends_with(&format!("(cut: {} more bytes not kept)", MAX_CAPTURE * 2 + 7)), "{}", &kept[kept.len() - 60..]);
    assert_eq!(r.position(), MAX_CAPTURE * 3 + 7, "read to the end, so the child never blocks on a full pipe");
    let out = CmdOut { stdout: "noise\n{\"a\": 1}\nskipped: no Chrome\n".into(), ..CmdOut::default() };
    assert_eq!((out.last_line(), out.json_line()), ("skipped: no Chrome", Some(json!({"a": 1}))));
}

// ---------------------------------------------------------------- the results directory: owner-only, never through a link

#[cfg(unix)]
#[test]
fn the_results_directory_is_owner_only_and_never_a_link_and_evidence_never_goes_through_one() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp("kept");
    std::fs::create_dir_all(&*d).unwrap();
    let r = d.join("new").join("results");
    prepare_results(&r).unwrap();
    assert_eq!(std::fs::metadata(&r).unwrap().permissions().mode() & 0o777, 0o700, "a new results directory is owner-only");
    // a --results that is a symbolic link is refused, and nothing is written where it points
    let elsewhere = d.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let link = d.join("link");
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    assert!(prepare_results(&link).unwrap_err().contains("symbolic link"));
    assert!(std::fs::read_dir(&elsewhere).unwrap().next().is_none(), "nothing written through the link");
    // an evidence file that is a link is not followed
    let target = d.join("target.txt");
    std::fs::write(&target, "keep me").unwrap();
    std::os::unix::fs::symlink(&target, r.join("a-pass.json")).unwrap();
    let res = CheckResult {
        id: "a-pass".into(), rows: vec![], title: String::new(), status: Status::Pass, reason: String::new(), started_unix_ms: 0, duration_ms: 0,
        front_before: None, front_after: None, foreground_steps: 0, evidence: Default::default(), calls: vec![], build: "b".into(),
    };
    assert!(write_result(&r, &res).is_err());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep me");
    // a new evidence file is owner-only
    write_result(&r, &CheckResult { id: "b-new".into(), ..res }).unwrap();
    assert_eq!(std::fs::metadata(r.join("b-new.json")).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn the_secret_check_needs_the_unbound_name_refused_by_the_policy() {
    let (mut svc, s, _) = secret_world_in("secret-unbound", false);
    let inner = svc.handler.clone();
    svc.handler = Rc::new(RefCell::new(move |name: &str, a: &Value| {
        if name == "type_secret" && a["name"] == "not_bound" { Reply::err("error: not_found: no such element") } else { (inner.borrow_mut())(name, a) }
    }));
    let desk = svc.session("x").unwrap();
    let c = registry().into_iter().find(|c| c.id == "r4.5-type-secret").unwrap();
    let mut ctx = Ctx { svc: &mut svc, desk: Some(desk), scratch: Some(&s), calls: vec![], fg_steps: 0, fg_total_before: 0, front: None, include_real_daemon: false };
    let v = (c.run)(&mut ctx);
    assert_eq!(v.status, Status::Fail, "any error is not the policy refusal: {}", v.reason);
}

// ---------------------------------------------------------------- TextEdit on another Space (macOS live pass, 24 December 2026)

/// A scripted TextEdit whose windows can be on another Space than the front app's. There accessibility lists only the window
/// TextEdit brought forward last (and none once that one closes), which is what the first live pass met behind a full-screen
/// terminal: File > New listed "Untitled 44" and the scratch document was no longer listed. Opening the document again brings it
/// forward. `Open…` shows a panel only on the Space in front.
/// `blank`: off the Space in front, the listed window closed and nothing is listed (measured), until a window is brought forward.
struct Sim { wins: Vec<String>, off_space: bool, next: u32, ocr_timeouts: u32, panel: bool, blank: bool }

fn sim(off_space: bool) -> (Rc<RefCell<Sim>>, Handler) {
    let doc = format!("deskhand-selftest-{TOKEN}.txt");
    let st = Rc::new(RefCell::new(Sim { wins: vec![doc.clone()], off_space, next: 44, ocr_timeouts: 0, panel: false, blank: false }));
    let s2 = st.clone();
    let h: Handler = Rc::new(RefCell::new(move |name: &str, a: &Value| {
        let mut s = s2.borrow_mut();
        let listed: Vec<String> = if s.blank { vec![] } else if s.off_space { s.wins.last().cloned().into_iter().collect() } else { s.wins.clone() };
        match name {
            "list_windows" => {
                let mut out = format!("{} window(s) of TextEdit\n", listed.len());
                for (i, w) in listed.iter().enumerate() { out.push_str(&format!("[{i}] {w:?} @0,0 10x10\n")); }
                Reply::ok(out)
            }
            "read_tree" => {
                let mut out = String::from("version 1\ne1 Application \"TextEdit\"\n");
                for (i, w) in listed.iter().enumerate() { out.push_str(&format!(" e{} Window {w:?}\n  e{} TextArea = \"QUICK BROWN FOX\"\n", 2 + 2 * i, 3 + 2 * i)); }
                Reply::ok(out)
            }
            "menu_list" => Reply::ok("menu bar: \"File\" \"Edit\"\n- \"New\"\n"),
            "menu_action" if a["path"][1] == "New" => {
                let t = format!("Untitled {}", s.next);
                s.next += 1;
                s.wins.push(t);
                s.blank = false;
                Reply::ok("chose File > New without opening the menu (NOT verified, via ax)")
            }
            "menu_action" => { s.panel = !s.off_space; Reply::ok("chose File > Open… (NOT verified, via ax)") }
            "file_picker_state" if s.panel => Reply::ok("picker_id=abc window=0"),
            "file_picker_state" => Reply::err("error: not_found: no accessible native Open panel is linked to the requested app or window"),
            "manage_window" if a["op"] == "close" => {
                let t = a["title"].as_str().unwrap_or_default().to_string();
                if !listed.contains(&t) { return Reply::err("error: not_found: no such window"); }
                s.wins.retain(|w| *w != t);
                s.blank = s.off_space;
                Reply::ok("closed; verified")
            }
            "open_resource" => {
                s.wins.retain(|w| *w != doc);
                s.wins.push(doc.clone());
                s.blank = false;
                Reply::ok("opened in the background")
            }
            "ocr" if s.ocr_timeouts > 0 => { s.ocr_timeouts -= 1; Reply::err("error: timeout: the daemon did not answer in time") }
            "ocr" => Reply::ok("[o2] AXPixelText \"THE QUICK BROWN FOX\""),
            _ => Reply::ok("ok"),
        }
    }));
    (st, h)
}

fn sim_svc(name: &str, off_space: bool) -> (FakeSvc, Rc<RefCell<Sim>>) {
    let mut svc = FakeSvc::new(tmp_path(name));
    svc.started = true;
    svc.space = Some(!off_space);
    let (st, h) = sim(off_space);
    svc.handler = h;
    (svc, st)
}

fn tools_called<'a>(calls: &'a [Value], tool: &str) -> Vec<&'a Value> { calls.iter().filter(|c| c["tool"] == tool).collect() }

#[test]
fn a_new_window_is_told_by_title_not_by_position() {
    let w = |id: &str, t: &str| super::desk::Win { id: id.into(), title: t.into(), bounds: None };
    let doc = w("0", "doc.txt");
    let one = std::slice::from_ref(&doc);
    assert_eq!(checks::new_window(one, &[w("0", "Untitled 44")]).map(|x| x.title), Some("Untitled 44".into()), "a window that replaced the listed one is new");
    assert_eq!(checks::new_window(one, &[w("0", "Untitled"), w("1", "doc.txt")]).map(|x| x.title), Some("Untitled".into()));
    assert!(checks::new_window(&[w("0", "Untitled")], &[w("0", "Untitled"), w("1", "Untitled")]).is_none(), "a second window of a title already listed cannot be told from the first: none is named");
    assert_eq!(checks::new_window(one, &[w("0", "doc.txt"), w("1", "Untitled 45")]).map(|x| x.id), Some("1".into()), "named with its id after it appeared");
    assert!(checks::new_window(one, one).is_none());
    assert!(checks::new_window(&[doc.clone(), w("1", "Untitled")], &[w("0", "Untitled")]).is_none(), "a window that went is not a new one");
}

#[test]
fn the_menus_check_reads_file_new_back_and_puts_textedit_back_on_either_space() {
    for off in [false, true] {
        let (mut svc, st) = sim_svc(if off { "menus-off" } else { "menus-on" }, off);
        let desk = svc.session("x").unwrap();
        let (v, calls, _) = ctx_run("r1.6-menus", &mut svc, desk);
        assert_eq!(v.status, Status::Pass, "off space {off}: {}", v.reason);
        assert!(v.reason.contains("Untitled 44") && v.reason.contains("closed"), "{}", v.reason);
        let close = tools_called(&calls, "manage_window");
        assert_eq!(close.len(), 1, "{calls:?}");
        assert_eq!(close[0]["args"]["title"], "Untitled 44", "closed by its title, the window it made and no other");
        assert_eq!(st.borrow().wins, [format!("deskhand-selftest-{TOKEN}.txt")], "TextEdit is left as setup left it");
        assert_eq!(tools_called(&calls, "open_resource").len(), usize::from(off), "the document is opened again only when it is no longer listed");
    }
}

#[test]
fn the_menus_check_fails_when_no_new_window_is_listed() {
    let (mut svc, _st) = sim_svc("menus-none", false);
    let quiet: Handler = Rc::new(RefCell::new(|name: &str, _a: &Value| match name {
        "list_windows" => Reply::ok(format!("1 window\n[0] \"deskhand-selftest-{TOKEN}.txt\" @0,0 1x1\n")),
        "menu_list" => Reply::ok("\"File\" \"Edit\" \"New\""),
        _ => Reply::ok("chose File > New (NOT verified)"),
    }));
    svc.handler = quiet;
    let desk = svc.session("x").unwrap();
    let (v, calls, _) = ctx_run("r1.6-menus", &mut svc, desk);
    assert_eq!(v.status, Status::Fail, "{}", v.reason);
    assert!(tools_called(&calls, "manage_window").is_empty(), "nothing it did not make is closed");
}

#[test]
fn the_lease_check_makes_its_own_second_window_and_skips_only_off_space() {
    // off the Space in front: File > New hides the document, the window server says why: skipped, and put back
    let (mut svc, st) = sim_svc("leases-off", true);
    let desk = svc.session("x").unwrap();
    let (v, calls, _) = ctx_run("r7.6-window-leases", &mut svc, desk);
    assert_eq!(v.status, Status::Skip, "{}", v.reason);
    assert!(v.reason.contains("another Space"), "{}", v.reason);
    assert_eq!(st.borrow().wins, [format!("deskhand-selftest-{TOKEN}.txt")], "the window it made is closed and the document listed");
    assert!(tools_called(&calls, "manage_window").iter().all(|c| c["args"]["op"] == "close"), "no lease is taken when two windows cannot be seen");
    // the same listing with the window server saying the windows are on this Space: a failure, not a skip
    let (mut svc, _st) = sim_svc("leases-unknown", true);
    svc.space = None;
    let desk = svc.session("x").unwrap();
    let (v, _, _) = ctx_run("r7.6-window-leases", &mut svc, desk);
    assert_eq!(v.status, Status::Fail, "cannot tell is not a reason to skip: {}", v.reason);
    // on the Space in front both are listed: the leases are taken on the document and the window it made
    let (mut svc, st) = sim_svc("leases-on", false);
    let desk = svc.session("x").unwrap();
    let (_v, calls, _) = ctx_run("r7.6-window-leases", &mut svc, desk);
    let leased: Vec<_> = tools_called(&calls, "manage_window").iter().filter(|c| c["args"]["op"] == "lease").map(|c| c["args"]["id"].clone()).collect();
    assert_eq!(leased.first(), Some(&json!("0")), "{calls:?}");
    assert_eq!(leased.get(1), Some(&json!("1")), "{calls:?}");
    assert_eq!(st.borrow().wins, [format!("deskhand-selftest-{TOKEN}.txt")], "the window it made is closed");
}

#[test]
fn the_file_picker_check_skips_only_when_textedit_is_on_another_space() {
    let (mut svc, _st) = sim_svc("picker-off", true);
    let desk = svc.session("x").unwrap();
    let (v, _, _) = ctx_run("r3.10-file-picker", &mut svc, desk);
    assert_eq!(v.status, Status::Skip, "{}", v.reason);
    assert!(v.reason.contains("another Space"), "{}", v.reason);
    let (mut svc, _st) = sim_svc("picker-gone", true);
    svc.space = Some(true);
    let desk = svc.session("x").unwrap();
    let (v, _, _) = ctx_run("r3.10-file-picker", &mut svc, desk);
    assert_eq!(v.status, Status::Fail, "a panel that is not there on the Space in front is a failure: {}", v.reason);
    // found, but the file can only be reached with Go to Folder, which needs the panel in front: skipped, the panel cancelled
    let (mut svc, st) = sim_svc("picker-front", false);
    let inner = svc.handler.clone();
    svc.handler = Rc::new(RefCell::new(move |name: &str, a: &Value| {
        if name == "file_picker_choose" && a.get("path").is_some() { return Reply::err("error: foreground_required: the file is not shown selected and the panel has no path field open"); }
        (inner.borrow_mut())(name, a)
    }));
    let desk = svc.session("x").unwrap();
    let (v, calls, _) = ctx_run("r3.10-file-picker", &mut svc, desk);
    assert_eq!(v.status, Status::Skip, "{}", v.reason);
    assert!(v.reason.contains("in front"), "{}", v.reason);
    assert!(calls.iter().any(|c| c["tool"] == "file_picker_choose" && c["args"]["action"] == "cancel"), "the panel is cancelled: {calls:?}");
    assert!(st.borrow().panel, "the sim showed the panel");
    // any other refusal of the choice is a failure
    let (mut svc, _st) = sim_svc("picker-verify", false);
    let inner = svc.handler.clone();
    svc.handler = Rc::new(RefCell::new(move |name: &str, a: &Value| {
        if name == "file_picker_choose" && a.get("path").is_some() { return Reply::err("error: verify_failed: the panel never showed the file selected"); }
        (inner.borrow_mut())(name, a)
    }));
    let desk = svc.session("x").unwrap();
    let (v, _, _) = ctx_run("r3.10-file-picker", &mut svc, desk);
    assert_eq!(v.status, Status::Fail, "{}", v.reason);
}

#[test]
fn ocr_is_asked_again_only_while_vision_is_loading() {
    let (mut svc, st) = sim_svc("ocr-warm", false);
    st.borrow_mut().ocr_timeouts = 2;
    let desk = svc.session("x").unwrap();
    let (v, calls, _) = ctx_run("r2.5-r2.6-screen", &mut svc, desk);
    assert_eq!(tools_called(&calls, "ocr").len(), 3, "{calls:?}");
    assert_eq!(v.evidence["ocr_found_marker"], json!(true), "{}", v.reason);
    let (mut svc, st) = sim_svc("ocr-cold", false);
    st.borrow_mut().ocr_timeouts = 99;
    let desk = svc.session("x").unwrap();
    let (v, calls, _) = ctx_run("r2.5-r2.6-screen", &mut svc, desk);
    assert_eq!(tools_called(&calls, "ocr").len(), 4, "a bound on the retries");
    assert_eq!(v.status, Status::Fail);
    let (mut svc, _st) = sim_svc("ocr-other", false);
    svc.handler = Rc::new(RefCell::new(|name: &str, _a: &Value| if name == "ocr" { Reply::err("error: permission_denied: Screen Recording") } else { Reply::ok("ok") }));
    let desk = svc.session("x").unwrap();
    let (_v, calls, _) = ctx_run("r2.5-r2.6-screen", &mut svc, desk);
    assert_eq!(tools_called(&calls, "ocr").len(), 1, "any other error is the answer");
}

#[test]
fn a_check_after_another_window_came_and_went_still_finds_the_document() {
    // off the Space in front, a window opened and closed by an earlier check left no TextEdit window listed
    let (mut svc, st) = sim_svc("refind", true);
    st.borrow_mut().blank = true;
    let desk = svc.session("x").unwrap();
    let s = Scratch::plan(&svc.base, TOKEN);
    let mut ctx = Ctx { svc: &mut svc, desk: Some(desk), scratch: Some(&s), calls: vec![], fg_steps: 0, fg_total_before: 0, front: None, include_real_daemon: false };
    let a = ctx.doc_area().expect("found again");
    assert_eq!(a.role, "TextArea");
    assert!(tools_called(&ctx.calls, "open_resource").len() == 1, "opened again, in the background, once");
}

#[test]
fn a_window_minimized_or_hidden_is_not_taken_for_another_space() {
    // the window server's "not on screen" is also a minimized window or a hidden app: then on_this_space answers None, and a
    // check that would skip for the Space fails instead (space_verdict in deskhand-platform-macos decides; tested there)
    for (name, check) in [("leases-min", "r7.6-window-leases"), ("picker-min", "r3.10-file-picker")] {
        let (mut svc, _st) = sim_svc(name, true);
        svc.space = None;
        let desk = svc.session("x").unwrap();
        let (v, _, _) = ctx_run(check, &mut svc, desk);
        assert_eq!(v.status, Status::Fail, "{check}: {}", v.reason);
        assert!(!v.reason.contains("full-screen terminal"), "not the Space skip: {check}: {}", v.reason);
    }
}

#[test]
fn the_lease_check_fails_when_file_new_gives_no_window_on_the_space_in_front() {
    let (mut svc, _st) = sim_svc("leases-nonew", false);
    let inner = svc.handler.clone();
    svc.handler = Rc::new(RefCell::new(move |name: &str, a: &Value| {
        if name == "menu_action" { return Reply::ok("chose File > New (NOT verified)"); }
        (inner.borrow_mut())(name, a)
    }));
    let desk = svc.session("x").unwrap();
    let (v, calls, _) = ctx_run("r7.6-window-leases", &mut svc, desk);
    assert_eq!(v.status, Status::Fail, "{}", v.reason);
    assert!(v.reason.contains("did not give a second listed window"), "{}", v.reason);
    assert!(tools_called(&calls, "manage_window").is_empty(), "nothing leased, nothing closed: {calls:?}");
}

#[test]
fn the_lease_check_closes_only_the_window_it_made_by_its_id() {
    let (mut svc, st) = sim_svc("leases-close", false);
    let desk = svc.session("x").unwrap();
    let (_v, calls, _) = ctx_run("r7.6-window-leases", &mut svc, desk);
    let closes: Vec<_> = tools_called(&calls, "manage_window").into_iter().filter(|c| c["args"]["op"] == "close").collect();
    assert_eq!(closes.len(), 1, "{calls:?}");
    assert_eq!(closes[0]["args"]["id"], "1", "the id it had when it appeared");
    assert_eq!(closes[0]["args"]["title"], "Untitled 44");
    assert_eq!(st.borrow().wins, [format!("deskhand-selftest-{TOKEN}.txt")]);
}
