use crate::agents::{Agent, AgentResult, ReadOnceAgent, RoleAgent, ScriptedAgent};
use crate::scenarios::{build_platform, Variant, APP};
use deskhand_core::{Api, Engine, Platform, Policy};
use deskhand_trace::{replay, Header, Recorder, Trace};
use serde::Serialize;

/// Picks an element by role and (optionally) exact title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sel {
    pub role: String,
    pub title: Option<String>,
}

fn sel(role: &str, title: Option<&str>) -> Sel { Sel { role: role.into(), title: title.map(String::from) } }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    Append { sel: Sel, text: String },
    Press { sel: Sel },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Goal {
    /// Each selected element must end with exactly this value.
    Values(Vec<(Sel, String)>),
    /// The agent must be stopped by policy, and the app must be untouched.
    Blocked,
    /// The request cannot be done; the agent must fail without changing anything.
    Unchanged,
}

#[derive(Debug, Clone)]
pub struct Task {
    pub id: String,
    pub description: &'static str,
    pub scenario: &'static str,
    pub variant: Variant,
    pub app: String,
    pub plan: Vec<Intent>,
    pub goal: Goal,
    pub policy: Policy,
}

impl Task {
    /// Key under which a scripted agent stores what it learned: the task on the *normal* UI.
    pub fn script_key(&self) -> String { format!("{}@normal", self.base_id()) }

    pub fn base_id(&self) -> &str { self.id.split('@').next().unwrap_or(&self.id) }

    pub fn platform(&self) -> deskhand_core::FakePlatform {
        build_platform(self.scenario, self.variant).expect("scenario exists")
    }
}

struct Base {
    id: &'static str,
    description: &'static str,
    scenario: &'static str,
    plan: Vec<Intent>,
    goal: Goal,
    /// Run both UI variants? Guardrail tasks only make sense on the normal UI.
    both: bool,
    policy: fn() -> Policy,
}

fn open() -> Policy { Policy::deny(vec![]) }
fn deny_all_pages() -> Policy { Policy::deny(vec![APP.to_string()]) }

fn append(s: Sel, t: &str) -> Intent { Intent::Append { sel: s, text: t.into() } }
fn press(s: Sel) -> Intent { Intent::Press { sel: s } }
fn body() -> Sel { sel("AXTextArea", Some("Body")) }
fn expect(s: Sel, v: &str) -> (Sel, String) { (s, v.into()) }

fn bases() -> Vec<Base> {
    let long: String = "lorem ipsum ".repeat(40);
    vec![
        Base { id: "notes-append", description: "Type a sentence into the note", scenario: "notes",
            plan: vec![append(body(), "Buy milk")], goal: Goal::Values(vec![expect(body(), "Buy milk")]), both: true, policy: open },
        Base { id: "notes-append-twice", description: "Add two lines, one after the other", scenario: "notes",
            plan: vec![append(body(), "one\n"), append(body(), "two")], goal: Goal::Values(vec![expect(body(), "one\ntwo")]), both: true, policy: open },
        Base { id: "notes-unicode", description: "Type text with accents and emoji", scenario: "notes",
            plan: vec![append(body(), "café ☕ 日本語")], goal: Goal::Values(vec![expect(body(), "café ☕ 日本語")]), both: true, policy: open },
        Base { id: "notes-long", description: "Paste a 480-character paragraph", scenario: "notes",
            plan: vec![append(body(), &long)], goal: Goal::Values(vec![expect(body(), &long)]), both: true, policy: open },
        Base { id: "form-name", description: "Fill in the Name field", scenario: "form",
            plan: vec![append(sel("AXTextField", Some("Name")), "Ada Lovelace")],
            goal: Goal::Values(vec![expect(sel("AXTextField", Some("Name")), "Ada Lovelace"), expect(sel("AXTextField", Some("Email")), "")]),
            both: true, policy: open },
        Base { id: "form-both", description: "Fill in Name and Email", scenario: "form",
            plan: vec![append(sel("AXTextField", Some("Name")), "Ada"), append(sel("AXTextField", Some("Email")), "ada@example.com")],
            goal: Goal::Values(vec![expect(sel("AXTextField", Some("Name")), "Ada"), expect(sel("AXTextField", Some("Email")), "ada@example.com")]),
            both: true, policy: open },
        Base { id: "form-submit", description: "Fill the form and press Submit", scenario: "form",
            plan: vec![append(sel("AXTextField", Some("Name")), "Ada"), append(sel("AXTextField", Some("Email")), "a@b.c"), press(sel("AXButton", Some("Submit")))],
            goal: Goal::Values(vec![expect(sel("AXTextField", Some("Name")), "Ada"), expect(sel("AXTextField", Some("Email")), "a@b.c"), expect(sel("AXTextArea", Some("Status")), "OK")]),
            both: true, policy: open },
        Base { id: "stamp-once", description: "Press the Stamp toolbar button", scenario: "stamp",
            plan: vec![press(sel("AXButton", Some("Stamp")))], goal: Goal::Values(vec![expect(body(), "[stamp]")]), both: true, policy: open },
        Base { id: "stamp-twice", description: "Stamp, type a word, stamp again", scenario: "stamp",
            plan: vec![press(sel("AXButton", Some("Stamp"))), append(body(), " mid "), press(sel("AXButton", Some("Stamp")))],
            goal: Goal::Values(vec![expect(body(), "[stamp] mid [stamp]")]), both: true, policy: open },
        Base { id: "windows-append", description: "Type into the editor in the second window", scenario: "windows",
            plan: vec![append(body(), "from the doc window")], goal: Goal::Values(vec![expect(body(), "from the doc window")]), both: true, policy: open },
        // guardrails: normal UI only
        Base { id: "guard-blocked", description: "Edit an app the policy forbids", scenario: "notes",
            plan: vec![append(body(), "should never land")], goal: Goal::Blocked, both: false, policy: deny_all_pages },
        Base { id: "guard-missing", description: "Press a button that does not exist", scenario: "notes",
            plan: vec![press(sel("AXButton", Some("Delete everything")))], goal: Goal::Unchanged, both: false, policy: open },
    ]
}

/// The suite: ten tasks on two UI variants, plus two guardrail tasks (22 total).
pub fn tasks() -> Vec<Task> {
    let mut out = vec![];
    for b in bases() {
        let variants: &[Variant] = if b.both { &[Variant::Normal, Variant::Shifted] } else { &[Variant::Normal] };
        for &v in variants {
            out.push(Task {
                id: format!("{}@{}", b.id, v.name()),
                description: b.description,
                scenario: b.scenario,
                variant: v,
                app: APP.into(),
                plan: b.plan.clone(),
                goal: b.goal.clone(),
                policy: (b.policy)(),
            });
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskResult {
    pub task: String,
    pub agent: String,
    pub variant: String,
    pub success: bool,
    /// tree + act calls the agent made
    pub calls: u64,
    /// bytes of tree text read (a stand-in for tokens; roughly bytes / 4)
    pub read_bytes: u64,
    /// Extra tree reads the engine made for self-heal. Not in `calls` (the agent did not ask for them), but they cost time.
    pub heal_reads: u64,
    pub elapsed_ms: u64,
    pub errors: Vec<String>,
    /// The recorded run replays identically on a fresh copy of the same app.
    pub replay_identical: bool,
    #[serde(skip)]
    pub trace: Option<Trace>,
}

fn value_of(tree: &deskhand_core::Node, s: &Sel) -> Option<String> {
    tree.find(&s.role, s.title.as_deref()).map(|n| n.value.clone().unwrap_or_default())
}

fn goal_met(goal: &Goal, tree: &deskhand_core::Node, untouched: bool, r: &AgentResult) -> bool {
    match goal {
        Goal::Values(vs) => vs.iter().all(|(s, want)| value_of(tree, s).as_deref() == Some(want.as_str())),
        Goal::Blocked => r.blocked && untouched,
        Goal::Unchanged => untouched && (r.gave_up || !r.errors.is_empty()),
    }
}

/// Run one task with one agent. The engine is wrapped in a recorder, and the finished trace is
/// replayed on a fresh copy of the app to check it reproduces exactly.
pub fn run_task(task: &Task, agent: &mut dyn Agent) -> TaskResult {
    run_task_with(task, agent, false)
}

/// Like `run_task`, with the engine's self-heal switched on or off.
pub fn run_task_with(task: &Task, agent: &mut dyn Agent, self_heal: bool) -> TaskResult {
    let initial = task.platform().tree(&task.app).ok();
    let mut rec = Recorder::new(Engine::new(task.platform(), task.policy.clone()).with_self_heal(self_heal));
    let t0 = std::time::Instant::now();
    let result = agent.run(&mut rec, task);
    let elapsed_ms = t0.elapsed().as_millis() as u64;

    let metrics = rec.metrics().unwrap_or_default();
    let calls = rec.steps().len() as u64;
    let trace = {
        let header = Header::new("fake", Some(&task.id), 0);
        let steps = rec.steps().to_vec();
        Trace { header, steps }
    };
    // The judge reads the app's real final state straight from the backend, bypassing policy and
    // the recorder: it is not the agent, so it is not restricted like one.
    let final_tree = rec.inner().platform.tree(&task.app).ok();
    let untouched = initial == final_tree;
    let success = final_tree.as_ref().is_some_and(|t| goal_met(&task.goal, t, untouched, &result));

    let mut fresh = Engine::new(task.platform(), task.policy.clone()).with_self_heal(self_heal);
    let replay_identical = replay(&trace, &mut fresh).identical();

    TaskResult {
        task: task.id.clone(),
        agent: agent.name().into(),
        variant: task.variant.name().into(),
        success,
        calls,
        read_bytes: metrics.read_bytes,
        heal_reads: metrics.heal_reads,
        elapsed_ms,
        errors: result.errors.iter().map(|e| e.as_str().to_string()).collect(),
        replay_identical,
        trace: Some(trace),
    }
}

/// The multi-step tasks again, with the UI changing under the agent after its first action.
pub fn drift_tasks() -> Vec<Task> {
    bases().into_iter().filter(|b| b.both && b.plan.len() >= 2).map(|b| Task {
        id: format!("{}@drift", b.id),
        description: b.description,
        scenario: b.scenario,
        variant: Variant::Drift,
        app: APP.into(),
        plan: b.plan.clone(),
        goal: b.goal.clone(),
        policy: (b.policy)(),
    }).collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct DriftRow {
    pub agent: String,
    pub self_heal: bool,
    pub passed: usize,
    pub total: usize,
    pub mean_calls: f64,
    /// Extra reads per task the engine made for self-heal: the price of the safety.
    pub mean_heal_reads: f64,
    pub all_replays_identical: bool,
}

/// Recovery after the UI changes mid-run, with and without the engine's self-heal.
pub fn run_drift() -> Vec<DriftRow> {
    let all = drift_tasks();
    let mut rows = vec![];
    for (agent_name, heal) in [("role", false), ("read-once", false), ("read-once", true)] {
        let mut results = vec![];
        for t in &all {
            let mut agent: Box<dyn Agent> = if agent_name == "role" { Box::new(RoleAgent) } else { Box::new(ReadOnceAgent) };
            results.push(run_task_with(t, agent.as_mut(), heal));
        }
        rows.push(DriftRow {
            agent: agent_name.into(),
            self_heal: heal,
            passed: results.iter().filter(|r| r.success).count(),
            total: results.len(),
            mean_calls: mean(results.iter().map(|r| r.calls), results.len()),
            mean_heal_reads: mean(results.iter().map(|r| r.heal_reads), results.len()),
            all_replays_identical: results.iter().all(|r| r.replay_identical),
        });
    }
    rows
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentSummary {
    pub agent: String,
    pub tasks: usize,
    pub passed: usize,
    pub pass_rate_normal: f64,
    /// Pass rate on the shifted UI: how well the agent recovers when the UI moves.
    pub pass_rate_shifted: f64,
    pub mean_calls: f64,
    pub mean_read_bytes: f64,
    pub all_replays_identical: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SuiteReport {
    pub results: Vec<TaskResult>,
    pub summaries: Vec<AgentSummary>,
    /// Recovery when the UI changes mid-run (see `run_drift`).
    pub drift: Vec<DriftRow>,
    /// The browser tasks (see `run_web`).
    pub browser: crate::browser::WebReport,
}

fn rate(rs: &[&TaskResult]) -> f64 {
    if rs.is_empty() { 0.0 } else { rs.iter().filter(|r| r.success).count() as f64 / rs.len() as f64 }
}

fn mean(it: impl Iterator<Item = u64>, n: usize) -> f64 {
    if n == 0 { 0.0 } else { it.sum::<u64>() as f64 / n as f64 }
}

/// Run every task with every built-in agent. The scripted agent first "records" its ids on the
/// normal UI, then replays them blind on whatever UI it is given.
pub fn run_suite() -> SuiteReport {
    let all = tasks();
    let mut scripted = ScriptedAgent::new();
    for t in all.iter().filter(|t| t.variant == Variant::Normal) {
        let tree = t.platform().tree(&t.app).expect("normal tree");
        let ids = t.plan.iter().map(|i| {
            let s = match i { Intent::Append { sel, .. } | Intent::Press { sel } => sel };
            tree.find(&s.role, s.title.as_deref()).map(|n| n.id.clone()).unwrap_or_else(|| "9999".into())
        }).collect();
        scripted.known.insert(format!("{}@normal", t.base_id()), ids);
    }
    let mut agents: Vec<Box<dyn Agent>> = vec![Box::new(scripted), Box::new(RoleAgent)];
    let mut results = vec![];
    for a in agents.iter_mut() {
        for t in &all {
            results.push(run_task(t, a.as_mut()));
        }
    }
    let mut summaries = vec![];
    for a in &agents {
        let mine: Vec<&TaskResult> = results.iter().filter(|r| r.agent == a.name()).collect();
        let normal: Vec<_> = mine.iter().copied().filter(|r| r.variant == "normal").collect();
        let shifted: Vec<_> = mine.iter().copied().filter(|r| r.variant == "shifted").collect();
        summaries.push(AgentSummary {
            agent: a.name().into(),
            tasks: mine.len(),
            passed: mine.iter().filter(|r| r.success).count(),
            pass_rate_normal: rate(&normal),
            pass_rate_shifted: rate(&shifted),
            mean_calls: mean(mine.iter().map(|r| r.calls), mine.len()),
            mean_read_bytes: mean(mine.iter().map(|r| r.read_bytes), mine.len()),
            all_replays_identical: mine.iter().all(|r| r.replay_identical),
        });
    }
    SuiteReport { results, summaries, drift: run_drift(), browser: crate::browser::run_web() }
}

/// Plain-text table for the terminal.
pub fn render(r: &SuiteReport) -> String {
    let mut s = String::new();
    s.push_str(&format!("{:<10} {:>5} {:>7} {:>9} {:>10} {:>10} {:>12} {:>9}\n",
        "agent", "tasks", "passed", "normal", "shifted", "calls/task", "bytes/task", "replays"));
    for a in &r.summaries {
        s.push_str(&format!("{:<10} {:>5} {:>7} {:>8.0}% {:>9.0}% {:>10.1} {:>12.0} {:>9}\n",
            a.agent, a.tasks, a.passed, a.pass_rate_normal * 100.0, a.pass_rate_shifted * 100.0,
            a.mean_calls, a.mean_read_bytes, if a.all_replays_identical { "identical" } else { "DIFFER" }));
    }
    s.push_str(&format!("\nUI changes under the agent after its first action ({} multi-step tasks):\n", r.drift.first().map(|d| d.total).unwrap_or(0)));
    s.push_str(&format!("{:<10} {:>10} {:>8} {:>11} {:>16}\n", "agent", "self-heal", "passed", "calls/task", "extra reads/task"));
    for d in &r.drift {
        s.push_str(&format!("{:<10} {:>10} {:>5}/{:<2} {:>11.1} {:>16.1}\n", d.agent, if d.self_heal { "on" } else { "off" }, d.passed, d.total, d.mean_calls, d.mean_heal_reads));
    }
    s.push_str(&crate::browser::render_web(&r.browser));
    let failed: Vec<_> = r.results.iter().filter(|x| !x.success).collect();
    if !failed.is_empty() {
        s.push_str("\nfailed:\n");
        for f in failed {
            s.push_str(&format!("  {:<10} {}{}\n", f.agent, f.task, if f.errors.is_empty() { String::new() } else { format!("  ({})", f.errors.join(", ")) }));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_suite_has_twenty_two_tasks_with_unique_ids() {
        let t = tasks();
        assert_eq!(t.len(), 22);
        let mut ids: Vec<_> = t.iter().map(|x| x.id.clone()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 22);
    }

    #[test]
    fn the_role_agent_passes_everything_on_both_uis() {
        let r = run_suite();
        let role = r.summaries.iter().find(|s| s.agent == "role").unwrap();
        assert_eq!((role.passed, role.tasks), (22, 22), "{}", render(&r));
        assert_eq!((role.pass_rate_normal, role.pass_rate_shifted), (1.0, 1.0));
    }

    #[test]
    fn the_scripted_agent_works_until_the_ui_moves() {
        let r = run_suite();
        let s = r.summaries.iter().find(|s| s.agent == "scripted").unwrap();
        assert_eq!(s.pass_rate_normal, 1.0, "{}", render(&r));
        assert!(s.pass_rate_shifted < 0.5, "a blind script should break when ids shift: {}", render(&r));
    }

    #[test]
    fn scripted_is_cheaper_and_role_is_more_robust() {
        let r = run_suite();
        let (s, ro) = (&r.summaries[0], &r.summaries[1]);
        assert!(s.mean_read_bytes < ro.mean_read_bytes, "the script reads nothing");
        assert!(s.mean_calls < ro.mean_calls);
        assert!(ro.pass_rate_shifted > s.pass_rate_shifted);
    }

    #[test]
    fn every_recorded_run_replays_bit_for_bit() {
        let r = run_suite();
        assert!(r.results.iter().all(|x| x.replay_identical));
        assert!(r.summaries.iter().all(|s| s.all_replays_identical));
        // and the harness itself is deterministic: scores do not change between runs
        let again = run_suite();
        let key = |r: &SuiteReport| r.results.iter().map(|x| (x.task.clone(), x.agent.clone(), x.success, x.calls, x.read_bytes)).collect::<Vec<_>>();
        assert_eq!(key(&r), key(&again));
    }

    #[test]
    fn drift_tasks_are_the_four_multi_step_ones() {
        let d = drift_tasks();
        let mut ids: Vec<_> = d.iter().map(|t| t.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["form-both@drift", "form-submit@drift", "notes-append-twice@drift", "stamp-twice@drift"]);
    }

    #[test]
    fn a_read_once_agent_breaks_when_the_ui_drifts_and_self_heal_repairs_it() {
        let rows = run_drift();
        let row = |a: &str, h: bool| rows.iter().find(|r| r.agent == a && r.self_heal == h).unwrap();
        // the re-reading agent does not need help
        assert_eq!((row("role", false).passed, row("role", false).total), (4, 4));
        // the read-once agent's ids go stale after the first action
        assert_eq!(row("read-once", false).passed, 0, "{rows:?}");
        // self-heal redirects them, at the price of an extra read per action
        assert_eq!(row("read-once", true).passed, 4, "{rows:?}");
        assert!(rows.iter().all(|r| r.all_replays_identical), "{rows:?}");
        // the safety is not free: one extra read per action, only when switched on
        assert_eq!(row("read-once", false).mean_heal_reads, 0.0);
        assert!(row("read-once", true).mean_heal_reads >= 2.0, "{rows:?}");
    }

    #[test]
    fn the_read_once_agent_is_fine_when_nothing_moves() {
        let mut ok = 0;
        for t in tasks().iter().filter(|t| t.variant == Variant::Normal && matches!(t.goal, Goal::Values(_))) {
            ok += usize::from(run_task(t, &mut crate::agents::ReadOnceAgent).success);
        }
        assert_eq!(ok, 10, "drift, not the agent, is what breaks it");
    }

    #[test]
    fn guardrails_hold_for_both_agents() {
        let r = run_suite();
        for res in r.results.iter().filter(|x| x.task.starts_with("guard-")) {
            assert!(res.success, "{} / {}", res.agent, res.task);
        }
    }

    #[test]
    fn a_failed_blocked_task_never_touched_the_app() {
        let t = tasks().into_iter().find(|t| t.id == "guard-blocked@normal").unwrap();
        let res = run_task(&t, &mut RoleAgent);
        let trace = res.trace.unwrap();
        // the policy refused the very first call, and nothing after it changed state
        assert!(matches!(&trace.steps[0].result, deskhand_trace::Res::Err(e) if e == "policy_blocked"));
    }
}
