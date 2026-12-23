//! F5: an action cut into decide / do / record (`Hub::act_start`, the platform call, `Hub::act_finish`) gives exactly what the whole
//! action (`Hub::act`) gives: the same answers, the same audit lines in the same order, the same counters. Golden tests: each scenario
//! is run both ways on a fresh world and the whole transcript is compared. The split way runs the platform call through the backend's
//! `LiveSource` (what the daemon does without the hub lock), so the lines that differ in the transcript can only be a bug.
//!
//! Also here: what the gap between the halves must not break (another session's call in it, the session closing in it, the lease
//! lapsing in it).
use crate::*;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn mail_tree() -> Node {
    let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title("Inbox").with_children(vec![
        Node::new("", "AXButton").with_title("Send"),
        Node::new("", "AXTextArea").with_value("hello from a stranger"),
        Node::new("", "AXButton").with_title("Archive"),
    ])]);
    t.assign_ids();
    FakePlatform::with_tree("Mail", t.clone()); // (ids are assigned on the clone the app is built from below)
    t
}

fn desk() -> FakeDesktop {
    FakeDesktop::new()
        .with("Mail", FakePlatform::with_tree("Mail", mail_tree()))
        .with("TextEdit", FakePlatform::new("TextEdit"))
        .with("Terminal", FakePlatform::new("Terminal"))
        .with("Pushy", { let mut p = FakePlatform::new("Pushy"); p.steal_focus = true; p })
}

fn click(id: &str) -> Action { Action::Click(ElementId(id.into())) }
fn append(id: &str, t: &str) -> Action { Action::AppendText(ElementId(id.into()), t.into()) }
fn set(id: &str, t: &str) -> Action { Action::SetValue(ElementId(id.into()), t.into()) }

#[derive(Clone, Copy, PartialEq, Debug)]
enum Way { Whole, Split }

struct World {
    hub: Hub<SharedDesktop>,
    log: MemoryLog,
    clock: ManualClock,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    sessions: BTreeMap<String, String>,
    way: Way,
    lines: Vec<String>,
    /// Actions whose platform call really was made through the `LiveSource` (split way only).
    unlocked: usize,
}

impl World {
    fn new(way: Way, daemon: Policy, tune: impl FnOnce(Engine<SharedDesktop>) -> Engine<SharedDesktop>) -> Self {
        let shared = SharedDesktop::new(desk());
        let stop = shared.stop_flag();
        let clock = ManualClock::new(1_000_000);
        let log = MemoryLog::new();
        let engine = tune(Engine::new(shared, daemon).with_clock(Box::new(clock.clone())).with_approver(true));
        let hub = Hub::new(engine, Box::new(clock.clone()), Box::new(log.clone()));
        World { hub, log, clock, stop, sessions: BTreeMap::new(), way, lines: vec![], unlocked: 0 }
    }

    fn open(&mut self, name: &str, policy: Policy) {
        let sid = self.hub.open_session(name, policy).unwrap();
        self.sessions.insert(name.into(), sid);
    }

    fn sid(&self, name: &str) -> String { self.sessions[name].clone() }

    fn lease(&mut self, name: &str, app: &str) {
        let sid = self.sid(name);
        let r = self.hub.lease(&sid, app, None);
        self.lines.push(format!("lease {name} {app}: {r:?}"));
    }

    fn read(&mut self, name: &str, app: &str) {
        let sid = self.sid(name);
        let r = self.hub.tree(&sid, app).map(|n| n.role);
        self.lines.push(format!("read {name} {app}: {r:?}"));
    }

    fn act_with(&mut self, name: &str, app: &str, action: &Action, approval: Option<String>) -> Result<Outcome, ErrorCode> {
        let sid = self.sid(name);
        self.hub.set_approval_id(approval);
        let r = match self.way {
            Way::Whole => self.hub.act(&sid, app, action),
            Way::Split => match self.hub.act_start(&sid, app, action) {
                ActBegun::Done(r) => r,
                ActBegun::Run(mut job) => {
                    let ran = if job.is_unlocked() { self.unlocked += 1; job.fetch() } else { self.hub.act_run_here(&job) };
                    self.hub.act_finish(job, ran)
                }
            },
        };
        self.hub.set_approval_id(None);
        let detail = if r.is_err() { self.hub.take_detail() } else { None };
        let notice = if r.is_err() { self.hub.take_approval_notice().map(|n| n.id) } else { None };
        let shown = match &r {
            Ok(o) => format!("ok {} verified={} before={:?} after={:?} stolen={} healed={:?} delivery={:?}", o.summary, o.verified, o.before, o.after, o.focus_stolen, o.healed_from, o.delivery),
            Err(e) => format!("err {} detail={detail:?} approval={}", e.as_str(), notice.is_some()),
        };
        self.lines.push(format!("act {name} {app} {action:?}: {shown}"));
        r
    }

    fn act(&mut self, name: &str, app: &str, action: Action) -> Result<Outcome, ErrorCode> { self.act_with(name, app, &action, None) }

    /// Everything a test can see: the lines above, the audit log, the counters (minus the ones that are about where the call was made).
    fn transcript(mut self) -> (Vec<String>, Vec<String>, BTreeMap<String, serde_json::Value>, usize) {
        let any = self.hub.open_session("meta", Policy::deny(vec![])).unwrap(); // the counters are read through a session of their own (the ones under test may be closed)
        let m = self.hub.metrics(&any).unwrap();
        let mut counters: BTreeMap<String, serde_json::Value> = serde_json::from_value(serde_json::to_value(m).unwrap()).unwrap();
        for k in ["unlocked_actions", "unlocked_reads", "action_ms", "read_ms", "lane_waits", "front_lane_waits", "unlocked_decide_reads", "unlocked_capabilities"] { counters.remove(k); }
        let audit = self.log.records().into_iter().map(|r| format!("{} {} {:?} {:?} {}", r.session, r.event, r.app, r.detail, r.result)).collect();
        (std::mem::take(&mut self.lines), audit, counters, self.unlocked)
    }
}

/// Run `script` the whole way and the split way on fresh worlds and demand identical transcripts.
fn golden(daemon: impl Fn() -> Policy, tune: impl Fn(Engine<SharedDesktop>) -> Engine<SharedDesktop>, script: impl Fn(&mut World)) -> Vec<String> {
    let run = |way| { let mut w = World::new(way, daemon(), &tune); script(&mut w); w.transcript() };
    let (whole, split) = (run(Way::Whole), run(Way::Split));
    assert_eq!(whole.0, split.0, "the answers differ");
    assert_eq!(whole.1, split.1, "the audit log differs");
    assert_eq!(whole.2, split.2, "the counters differ");
    assert_eq!(whole.3, 0, "the whole way makes no unlocked call");
    assert!(split.3 > 0, "the split way made no call without the lock: the comparison proves nothing");
    whole.0
}

fn deny_none() -> Policy { Policy::deny(vec![]) }

#[test]
fn plain_actions_undo_refusals_and_a_policy_are_the_same_split() {
    let lines = golden(deny_none, |e| e, |w| {
        w.open("a", deny_none());
        w.open("b", Policy::deny(vec!["Terminal".into()]));
        w.lease("a", "TextEdit");
        w.read("a", "TextEdit");
        let _ = w.act("a", "TextEdit", append("0.1", "hello"));
        let _ = w.act("a", "TextEdit", set("0.1", "world"));
        let _ = w.act("a", "TextEdit", Action::Undo);
        let _ = w.act("a", "TextEdit", Action::Undo);
        let _ = w.act("a", "TextEdit", Action::Undo); // nothing left
        let _ = w.act("a", "TextEdit", click("0.0"));
        let _ = w.act("a", "TextEdit", click("9.9")); // no such element
        let _ = w.act("a", "TextEdit", Action::TypeText("typed".into()));
        let _ = w.act("a", "TextEdit", Action::Perform(ElementId("0.1".into()), Verb::Focus));
        let _ = w.act("a", "TextEdit", Action::Key("return".into()));
        let _ = w.act("b", "TextEdit", append("0.1", "x")); // no lease
        w.lease("b", "Terminal"); // blocked by b's own policy
        let _ = w.act("b", "Terminal", append("0.1", "x"));
        w.lease("b", "Mail");
        let _ = w.act("b", "Mail", append("0.1", "x"));
        let _ = w.act("a", "Nowhere", click("0.0")); // not running / no lease
        let _ = w.act("a", "TextEdit", Action::Activate); // meant to come forward: not split
        w.hub.close_session(&w.sid("a"));
        let _ = w.act("a", "TextEdit", click("0.0")); // the session is gone
    });
    let all = lines.join("\n");
    for needle in ["ok appended", "no_lease", "not_found", "policy_blocked", "no_session"] { assert!(all.contains(needle), "{needle} not in\n{all}"); }
}

#[test]
fn the_stop_flag_stops_the_next_action_and_a_resume_lifts_it_the_same_split() {
    let lines = golden(deny_none, |e| e, |w| {
        w.open("a", deny_none());
        w.lease("a", "TextEdit");
        let _ = w.act("a", "TextEdit", append("0.1", "one"));
        w.stop.store(true, Ordering::SeqCst); // the person pressed Escape twice
        let _ = w.act("a", "TextEdit", append("0.1", "two"));
        let _ = w.act("a", "TextEdit", Action::Key("return".into()));
        w.hub.resume_by_person();
        let _ = w.act("a", "TextEdit", append("0.1", "three"));
    });
    let all = lines.join("\n");
    assert!(all.contains("err stopped") && all.contains("ok appended"), "{all}");
    assert_eq!(all.matches("err stopped").count(), 2);
}

#[test]
fn a_budget_runs_out_at_the_same_action_split() {
    let lines = golden(deny_none, |e| e.with_budgets(Budgets { actions_per_minute: Some(2), ..Default::default() }), |w| {
        w.open("a", deny_none());
        w.lease("a", "TextEdit");
        for i in 0..4 { let _ = w.act("a", "TextEdit", append("0.1", &i.to_string())); }
        w.clock.advance(60_000);
        let _ = w.act("a", "TextEdit", append("0.1", "later"));
    });
    assert_eq!(lines.iter().filter(|l| l.contains("err rate_limited")).count(), 2, "{lines:#?}");
}

#[test]
fn the_taint_guard_and_the_shadow_rules_judge_the_same_actions_split() {
    let lines = golden(deny_none, |e| e.with_taint(TaintConfig { mode: TaintMode::Enforce, ..Default::default() }).with_shadow(ShadowConfig { deny: vec!["TextEdit".into()], risky: true, ..Default::default() }), |w| {
        w.open("a", deny_none());
        w.lease("a", "Mail");
        w.lease("a", "Terminal");
        w.lease("a", "TextEdit");
        let _ = w.act("a", "TextEdit", append("0.1", "before reading mail")); // fine, and a shadow hit (deny-list)
        w.read("a", "Mail"); // taints the session
        let _ = w.act("a", "Terminal", append("0.1", "after")); // tainted
        let _ = w.act("a", "Mail", click("0.2")); // inside the tainted app is allowed
        let _ = w.act("a", "Mail", click("0.0")); // the Send button: a risky shadow hit
    });
    let all = lines.join("\n");
    assert!(all.contains("err tainted"), "{all}");
}

#[test]
fn the_risky_gate_refuses_the_same_presses_with_the_same_reason_split() {
    let lines = golden(deny_none, |e| e.with_risky(RiskyMode::Deny), |w| {
        w.open("a", deny_none());
        w.lease("a", "Mail");
        let _ = w.act("a", "Mail", click("0.0"));
        let _ = w.act("a", "Mail", click("0.2"));
    });
    let all = lines.join("\n");
    assert!(all.contains("err risky_blocked") && all.contains("ok "), "{all}");
}

#[test]
fn an_ask_rule_parks_the_action_and_an_approval_lets_the_retry_through_the_same_split() {
    let ask = || Policy::deny(vec![]).with_ask(AskRules { apps: vec!["TextEdit".into()], ..Default::default() });
    let lines = golden(ask, |e| e, |w| {
        w.open("a", deny_none());
        w.lease("a", "TextEdit");
        let who = w.hub.attach_approver("test").unwrap(); // somebody who can be asked
        let r = w.act("a", "TextEdit", append("0.1", "needs a yes"));
        assert_eq!(r.unwrap_err(), ErrorCode::ApprovalRequired);
        let id = w.hub.approvals_list(&who, None, false).unwrap()[0].id.clone();
        w.hub.approvals_decide(&who, &id, true).unwrap();
        let _ = w.act_with("a", "TextEdit", &append("0.1", "needs a yes"), Some(id.clone()));
        let _ = w.act_with("a", "TextEdit", &append("0.1", "needs a yes"), Some(id)); // single use
    });
    let all = lines.join("\n");
    assert!(all.contains("err approval_required") && all.contains("ok appended"), "{all}");
}

#[test]
fn an_app_that_comes_forward_is_a_steal_the_same_split() {
    let lines = golden(deny_none, |e| e, |w| {
        w.open("a", deny_none());
        w.lease("a", "Pushy");
        let _ = w.act("a", "Pushy", click("0.0"));
    });
    // the fake's front app is whichever first app it holds: the steal shows as `stolen=true` or not, identically both ways
    assert!(lines.iter().any(|l| l.contains("stolen=")), "{lines:#?}");
}

#[test]
fn a_self_healed_id_is_redirected_the_same_split() {
    golden(deny_none, |e| e.with_self_heal(true), |w| {
        w.open("a", deny_none());
        w.lease("a", "TextEdit");
        w.read("a", "TextEdit");
        let _ = w.act("a", "TextEdit", append("0.1", "x"));
        let _ = w.act("a", "TextEdit", append("0.7", "stale"));
    });
}

// ---------------------------------------------------------------- the gap between the halves

fn world() -> World {
    let mut w = World::new(Way::Split, deny_none(), |e| e);
    w.open("a", deny_none());
    w.open("b", deny_none());
    w
}

fn run_job(w: &mut World, mut job: HubActJob) -> Result<Outcome, ErrorCode> {
    let ran = job.fetch();
    w.hub.act_finish(job, ran)
}

fn started(w: &mut World, who: &str, app: &str, a: &Action) -> HubActJob {
    let sid = w.sid(who);
    match w.hub.act_start(&sid, app, a) {
        ActBegun::Run(job) => { assert!(job.is_unlocked()); job }
        ActBegun::Done(r) => panic!("expected the action to start, got {r:?}"),
    }
}

#[test]
fn another_sessions_whole_action_between_the_halves_changes_neither_ones_answer() {
    // a decides, b acts in another app (and is refused for one thing, with a detail), a records
    let mut w = world();
    w.lease("a", "TextEdit");
    w.lease("b", "Terminal");
    let job = started(&mut w, "a", "TextEdit", &set("0.1", "from a"));
    let refused = w.act("b", "Terminal", click("9.9")); // not found: leaves a detail behind, taken by its own reply
    assert_eq!(refused.unwrap_err(), ErrorCode::NotFound);
    assert!(w.act("b", "Terminal", set("0.1", "from b")).is_ok());
    let r = run_job(&mut w, job).expect("a's action");
    assert!(r.verified && r.after.as_deref() == Some("from a"), "{r:?}");
    // each session's undo is its own, intact
    assert!(w.act("a", "TextEdit", Action::Undo).unwrap().summary.contains("undid"));
    assert!(w.act("b", "Terminal", Action::Undo).unwrap().summary.contains("undid"));
    // and a's own refusal afterwards carries only its own detail, not b's
    let a_sid = w.sid("a");
    assert_eq!(w.hub.act(&a_sid, "TextEdit", &Action::Undo).unwrap_err(), ErrorCode::NotFound);
}

#[test]
fn what_the_decision_found_is_written_under_the_acting_session_not_whoever_logs_next() {
    // shadow hits made while deciding belong to a; b's call in the gap must not write them as its own
    let mut w = World::new(Way::Split, deny_none(), |e| e.with_shadow(ShadowConfig { deny: vec!["TextEdit".into()], ..Default::default() }));
    w.open("a", deny_none());
    w.open("b", deny_none());
    w.lease("a", "TextEdit");
    w.lease("b", "Terminal");
    let job = started(&mut w, "a", "TextEdit", &set("0.1", "x"));
    assert!(w.act("b", "Terminal", set("0.1", "y")).is_ok());
    run_job(&mut w, job).unwrap();
    let a = w.sid("a");
    let b = w.sid("b");
    let shadow: Vec<_> = w.log.records().into_iter().filter(|r| r.event == "shadow").collect();
    assert_eq!(shadow.len(), 1, "{shadow:?}");
    assert_eq!((shadow[0].session.as_str(), shadow[0].app.as_deref()), (a.as_str(), Some("TextEdit")), "b ({b}) did not take a's hit");
}

#[test]
fn a_session_that_closed_in_the_gap_still_gets_its_action_audited_and_keeps_nothing() {
    let mut w = world();
    w.lease("a", "TextEdit");
    let job = started(&mut w, "a", "TextEdit", &set("0.1", "late"));
    let a = w.sid("a");
    w.hub.close_session(&a);
    let r = run_job(&mut w, job);
    assert!(r.is_ok(), "the app was written to; the answer says so");
    let acts: Vec<_> = w.log.records().into_iter().filter(|r| r.event == "act" && r.session == a).collect();
    assert_eq!(acts.len(), 1, "the intent line has its closing line");
    assert_eq!(acts[0].result, "ok");
    assert!(!w.hub.remembers_undo(&a, "TextEdit"), "the closed session's change was kept for an undo nobody can ask for");
    // a new session on the same app has no undo from the closed one, and the lease is free
    w.open("c", deny_none());
    w.lease("c", "TextEdit");
    assert_eq!(w.act("c", "TextEdit", Action::Undo).unwrap_err(), ErrorCode::NotFound);
}

#[test]
fn a_lease_that_lapsed_and_was_taken_in_the_gap_is_not_renewed_by_the_old_holders_action() {
    let mut w = world();
    w.lease("a", "TextEdit");
    let job = started(&mut w, "a", "TextEdit", &set("0.1", "slow"));
    w.clock.advance(DEFAULT_LEASE_MS + 1); // a's lease lapses while its action is in the app
    w.lease("b", "TextEdit"); // and b takes the app: its lease runs DEFAULT_LEASE_MS from now
    let b = w.sid("b");
    assert_eq!(w.hub.lease_holder("TextEdit").as_deref(), Some(b.as_str()));
    w.clock.advance(10_000);
    run_job(&mut w, job).unwrap(); // a's action ends ten seconds into b's lease
    w.clock.advance(DEFAULT_LEASE_MS - 10_000 - 1); // one millisecond before b's own lease would end
    assert_eq!(w.hub.lease_holder("TextEdit").as_deref(), Some(b.as_str()));
    w.clock.advance(2);
    assert_eq!(w.hub.lease_holder("TextEdit"), None, "a's late finish renewed b's lease: it would still be held");
}

#[test]
fn an_activate_a_launch_to_the_front_and_a_quit_are_made_without_the_lock_and_say_they_use_the_front() {
    let mut w = world();
    w.lease("a", "TextEdit");
    let a = w.sid("a");
    for action in [Action::Activate, Action::Quit, Action::Launch { activate: true }] {
        match w.hub.act_start(&a, "TextEdit", &action) {
            ActBegun::Run(job) => { assert!(job.is_unlocked(), "{action:?} is made without the hub"); assert!(job.uses_front(), "{action:?} uses the front"); }
            ActBegun::Done(_) => {} // refused before the platform: nothing to make
        }
    }
}

#[test]
fn a_backend_that_cannot_quit_or_type_a_secret_without_the_lock_keeps_those_under_it() {
    let shared = SharedDesktop::new(desk()).with_caps(|c| { c.quit = false; c.secret = false; });
    let mut hub = Hub::new(Engine::new(shared, deny_none()), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()));
    let a = hub.open_session("a", deny_none()).unwrap();
    hub.lease(&a, "TextEdit", None).unwrap();
    assert!(hub.act_lane_for(&a, "TextEdit", &Action::Quit).is_none(), "no turn is taken for a call that is made under the lock");
    assert!(hub.act_lane_for(&a, "TextEdit", &Action::TypeSecret { name: "x".into() }).is_none());
    assert!(hub.act_lane_for(&a, "TextEdit", &set("0.1", "x")).is_some(), "a plain action still is");
    if let ActBegun::Run(job) = hub.act_start(&a, "TextEdit", &Action::Quit) { assert!(!job.is_unlocked()); }
}

#[test]
fn a_whole_act_refuses_rather_than_run_beside_an_action_in_the_same_app_but_not_in_another() {
    let mut w = world();
    w.lease("a", "TextEdit");
    w.lease("a", "Terminal");
    let (lanes, key) = w.hub.act_lane(&w.sid("a"), "TextEdit").expect("a backend that can act without the lock has lanes");
    let a = w.sid("a");
    {
        let _turn = lanes.acquire(&key); // another thread's action is in TextEdit
        let r = w.hub.act(&a, "TextEdit", &set("0.1", "x"));
        assert_eq!(r.unwrap_err(), ErrorCode::Unavailable);
        assert!(w.hub.take_detail().unwrap().contains("nothing was sent"));
        assert!(w.hub.act(&a, "Terminal", &set("0.1", "y")).is_ok(), "another app is another lane");
    }
    assert!(w.hub.act(&a, "TextEdit", &set("0.1", "x")).is_ok(), "the lane is free again");
    let refused: Vec<_> = w.log.records().into_iter().filter(|r| r.event == "act" && r.result == "unavailable").collect();
    assert_eq!(refused.len(), 1);
    assert!(!w.log.records().iter().any(|r| r.event == "act.request" && r.detail.as_deref().is_some_and(|d| d.contains("set_value 0.1 (1 chars)")) && r.result == "pending" && w.log.records().iter().filter(|x| x.event == "act.request").count() == 3), "the refused one wrote no intent");
}

#[test]
fn a_backend_without_a_live_source_has_no_lanes_and_acts_as_before() {
    let shared = SharedDesktop::new(desk()).without_live();
    let log = MemoryLog::new();
    let clock = ManualClock::new(1_000);
    let mut hub = Hub::new(Engine::new(shared, deny_none()), Box::new(clock), Box::new(log));
    let a = hub.open_session("a", deny_none()).unwrap();
    hub.lease(&a, "TextEdit", None).unwrap();
    assert!(hub.act_lane(&a, "TextEdit").is_none());
    match hub.act_start(&a, "TextEdit", &set("0.1", "x")) {
        ActBegun::Run(job) => assert!(!job.is_unlocked()),
        ActBegun::Done(r) => panic!("{r:?}"),
    }
}

// ---- r7.8 telemetry: an action is one line in it, whichever way it was made ----

/// What the telemetry holds for actions: `(tool, outcome) -> count`, and the sum of the counts.
fn action_lines(hub: &mut Hub<SharedDesktop>) -> (BTreeMap<(String, String), u64>, u64) {
    let snap = hub.telemetry_snapshot();
    let lines: BTreeMap<(String, String), u64> = snap.latencies.iter().filter(|s| s.tool != "read_tree").map(|s| ((s.tool.clone(), s.outcome.clone()), s.histogram.count)).collect();
    let total = lines.values().sum();
    (lines, total)
}

fn line(tool: &str, outcome: &str) -> (String, String) { (tool.to_string(), outcome.to_string()) }

#[test]
fn an_action_made_without_the_lock_is_one_line_in_the_telemetry_and_in_metrics_as_a_whole_one_is() {
    let script = |w: &mut World| {
        w.lease("a", "TextEdit");
        let _ = w.act("a", "TextEdit", set("0.1", "one")); // made
        let _ = w.act("b", "TextEdit", set("0.1", "two")); // refused: b holds no lease
        let _ = w.act("a", "TextEdit", click("9.9")); // refused by the engine after the decision: no such element
        let _ = w.act("a", "TextEdit", Action::Undo); // made (an undo is a write)
    };
    let run = |way| {
        let mut w = World::new(way, deny_none(), |e| e);
        w.open("a", deny_none());
        w.open("b", deny_none());
        script(&mut w);
        let (lines, total) = action_lines(&mut w.hub);
        let meta = w.hub.open_session("meta", deny_none()).unwrap();
        let m = w.hub.metrics(&meta).unwrap();
        (lines, total, m.last_action, m.last_outcome, w.unlocked)
    };
    let (whole, split) = (run(Way::Whole), run(Way::Split));
    assert_eq!(whole.0, split.0, "the split action leaves other telemetry than the whole one");
    assert_eq!((whole.2.as_deref(), whole.3.as_deref()), (split.2.as_deref(), split.3.as_deref()));
    let (lines, total, last_action, last_outcome, unlocked) = split;
    assert_eq!(total, 4, "four actions asked, four lines: {lines:?}");
    assert_eq!(lines.get(&line(crate::action_tool_name(&set("0.1", "")), "ok")), Some(&1));
    assert_eq!(lines.get(&line(crate::action_tool_name(&set("0.1", "")), "no_lease")), Some(&1));
    assert_eq!(last_action.as_deref(), Some(crate::action_tool_name(&Action::Undo)));
    assert_eq!(last_outcome.as_deref(), Some("ok"));
    assert!(unlocked >= 2, "the comparison proves nothing unless the platform calls were made without the lock ({unlocked})");
}

#[test]
fn an_action_through_act_shared_is_recorded_once_made_refused_or_lost() {
    let desktop = SharedDesktop::new(desk());
    let hook_armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let armed = std::sync::Arc::clone(&hook_armed);
    let desktop = desktop.with_hook(std::sync::Arc::new(move |kind, _app| { if kind == "act" && armed.load(Ordering::SeqCst) { panic!("the platform call panicked") } }));
    let hub = Hub::new(Engine::new(desktop, deny_none()), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()));
    let hub = std::sync::Mutex::new(hub);
    let (a, b) = { let mut h = hub.lock().unwrap(); let a = h.open_session("a", deny_none()).unwrap(); let b = h.open_session("b", deny_none()).unwrap(); h.lease(&a, "TextEdit", None).unwrap(); (a, b) };
    let tool = crate::action_tool_name(&set("0.1", ""));
    let counts = || action_lines(&mut hub.lock().unwrap()).0;

    assert!(act_shared(&hub, &a, "TextEdit", &set("0.1", "x"), |_| {}, |_, r| r).is_ok());
    assert_eq!(counts(), BTreeMap::from([(line(tool, "ok"), 1)]), "made without the lock: once");

    assert_eq!(act_shared(&hub, &b, "TextEdit", &set("0.1", "x"), |_| {}, |_, r| r).unwrap_err(), ErrorCode::NoLease);
    assert_eq!(counts(), BTreeMap::from([(line(tool, "ok"), 1), (line(tool, "no_lease"), 1)]), "refused at the decision: once");

    assert_eq!(act_shared(&hub, &a, "TextEdit", &click("9.9"), |_| {}, |_, r| r).unwrap_err(), ErrorCode::NotFound);
    let click_tool = crate::action_tool_name(&click(""));
    assert_eq!(counts().get(&line(click_tool, "not_found")), Some(&1), "refused after the platform answered: once");

    hook_armed.store(true, Ordering::SeqCst);
    let lost = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| act_shared(&hub, &a, "TextEdit", &set("0.1", "y"), |_| {}, |_, r| r)));
    assert!(lost.is_err());
    hook_armed.store(false, Ordering::SeqCst);
    let lines = counts();
    assert_eq!(lines.get(&line(tool, "unavailable")), Some(&1), "a call that panicked in the platform: once, as unavailable ({lines:?})");
    assert_eq!(lines.values().sum::<u64>(), 4);
    let mut h = hub.lock().unwrap();
    let meta = h.open_session("meta", deny_none()).unwrap();
    let m = h.metrics(&meta).unwrap();
    assert_eq!((m.last_action.as_deref(), m.last_outcome.as_deref()), (Some(tool), Some("unavailable")));
}

#[test]
fn a_whole_act_refused_for_a_busy_lane_and_an_unresponsive_app_are_one_line_each_too() {
    let mut w = world();
    w.lease("a", "TextEdit");
    let a = w.sid("a");
    let tool = crate::action_tool_name(&set("0.1", ""));
    let (lanes, key) = w.hub.act_lane(&a, "TextEdit").unwrap();
    {
        let _turn = lanes.acquire(&key);
        assert_eq!(w.hub.act(&a, "TextEdit", &set("0.1", "x")).unwrap_err(), ErrorCode::Unavailable);
    }
    assert_eq!(action_lines(&mut w.hub).0, BTreeMap::from([(line(tool, "unavailable"), 1)]), "the busy refusal");
    assert_eq!(w.hub.refuse_unresponsive(&a, "TextEdit", &set("0.1", "x")), ErrorCode::Unavailable);
    assert_eq!(action_lines(&mut w.hub).0, BTreeMap::from([(line(tool, "unavailable"), 2)]), "the unresponsive-app refusal");
}

// ---- r4.9: why a call was unavailable survives the move between threads ----

#[test]
fn an_unavailable_from_a_call_made_on_another_thread_still_says_why() {
    let why = "TextEdit did not answer in time (the backend's own note)";
    let desktop = SharedDesktop::new(desk()).with_noted_failure("TextEdit", why);
    let mut hub = Hub::new(Engine::new(desktop, deny_none()), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()));
    let a = hub.open_session("a", deny_none()).unwrap();
    hub.lease(&a, "TextEdit", None).unwrap();

    // the call is made on one thread, and the record is written on this one: the backend's note stayed on the first
    let ActBegun::Run(mut job) = hub.act_start(&a, "TextEdit", &set("0.1", "x")) else { panic!("the action should have started") };
    assert!(job.is_unlocked());
    let (job, ran) = std::thread::spawn(move || { let ran = job.fetch(); (job, ran) }).join().unwrap();
    assert_eq!(ran.result.as_ref().unwrap_err(), &ErrorCode::Unavailable);
    assert_eq!(hub.act_finish(job, ran).unwrap_err(), ErrorCode::Unavailable);
    assert_eq!(hub.take_detail().as_deref(), Some(why));

    // the same on one thread, and a whole act (the call under the lock) say the same thing
    let ActBegun::Run(mut job) = hub.act_start(&a, "TextEdit", &set("0.1", "x")) else { panic!() };
    let ran = job.fetch();
    assert_eq!(hub.act_finish(job, ran).unwrap_err(), ErrorCode::Unavailable);
    assert_eq!(hub.take_detail().as_deref(), Some(why));
    assert_eq!(hub.act(&a, "TextEdit", &set("0.1", "x")).unwrap_err(), ErrorCode::Unavailable);
    assert_eq!(hub.take_detail().as_deref(), Some(why));
}

#[test]
fn a_note_left_on_a_thread_by_one_action_is_not_given_to_the_next_that_failed_without_one() {
    let why = "first action's note";
    let desktop = SharedDesktop::new(desk()).with_noted_failure("Terminal", why);
    let mut hub = Hub::new(Engine::new(desktop, deny_none()), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()));
    let a = hub.open_session("a", deny_none()).unwrap();
    hub.lease(&a, "Terminal", None).unwrap();
    hub.lease(&a, "TextEdit", None).unwrap();
    let ActBegun::Run(mut job) = hub.act_start(&a, "Terminal", &set("0.1", "x")) else { panic!() };
    let ran = job.fetch();
    let _ = hub.act_finish(job, ran);
    assert_eq!(hub.take_detail().as_deref(), Some(why));
    // an action that failed for a reason with no note (no such element) is not given the earlier one
    assert_eq!(hub.act(&a, "TextEdit", &click("9.9")).unwrap_err(), ErrorCode::NotFound);
    assert_eq!(hub.take_detail(), None);
}

// ---------------------------------------------------------------- F5, the rest: the front lane, prefetch, the way out

fn deny_nothing() -> Policy { Policy::deny(vec![]) }

fn hub_with(shared: SharedDesktop, tune: impl FnOnce(Engine<SharedDesktop>) -> Engine<SharedDesktop>) -> (Hub<SharedDesktop>, String) {
    let mut hub = Hub::new(tune(Engine::new(shared, deny_nothing())), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()));
    let a = hub.open_session("a", deny_nothing()).unwrap();
    hub.lease(&a, "TextEdit", None).unwrap();
    hub.lease(&a, "Terminal", None).unwrap();
    (hub, a)
}

#[test]
fn the_whole_lock_way_out_drops_the_live_source_and_every_turn() {
    let (mut hub, a) = hub_with(SharedDesktop::new(desk()), |e| e);
    assert!(hub.live_source().is_some() && hub.act_lane_for(&a, "TextEdit", &set("0.1", "x")).is_some());
    let mut hub = hub.with_whole_lock();
    assert!(hub.live_source().is_none(), "no handle to call without the lock");
    assert!(hub.act_lane_for(&a, "TextEdit", &set("0.1", "x")).is_none(), "and no turn to queue for");
    assert!(hub.capability_lane(&a, &Capability::Windows { app: "TextEdit".into() }).is_none());
    assert!(hub.act(&a, "TextEdit", &set("0.1", "x")).is_ok(), "everything still works, under the lock");
    if let ActBegun::Run(job) = hub.act_start(&a, "TextEdit", &set("0.1", "y")) { assert!(!job.is_unlocked()); }
}

#[test]
fn a_whole_act_that_uses_the_front_refuses_while_another_action_holds_it_but_not_for_a_plain_one() {
    let (mut hub, a) = hub_with(SharedDesktop::new(desk()).with_caps(|c| c.input_is_global = true), |e| e);
    let lane = hub.act_lane_for(&a, "Terminal", &Action::Activate).expect("a lane");
    let turn = lane.acquire();
    assert!(turn.holds_front(), "an activation takes the front lane");
    // another app's action that uses the front: refused with nothing sent; one that does not: made
    assert_eq!(hub.act(&a, "TextEdit", &Action::Activate).unwrap_err(), ErrorCode::Unavailable);
    assert!(hub.take_detail().unwrap().contains("nothing was sent"));
    assert!(hub.act(&a, "TextEdit", &set("0.1", "x")).is_ok(), "a plain action does not wait for the front");
    drop(turn);
    assert!(hub.act(&a, "TextEdit", &Action::Activate).is_ok(), "free again");
}

#[test]
fn an_action_that_turns_out_to_use_the_front_without_holding_it_is_refused_and_nothing_is_sent() {
    // the daemon took no front turn (it expected none) but the decision finds the action needs the front: the call is not made without it
    let shared = SharedDesktop::new(desk());
    let (mut hub, a) = hub_with(shared, |e| e.with_foreground(ForegroundRule::Allow));
    // a `cmd` chord on an app that is not in front: the backend's own `uses_front` says no here (input is not global in this fake), the
    // engine's foreground rule says it needs the front
    match hub.act_start(&a, "TextEdit", &Action::Key("cmd+s".into())) {
        ActBegun::Run(mut job) => {
            assert!(job.is_unlocked() && job.uses_front(), "needs the front");
            assert!(!job.front_ok(), "...which this caller does not hold");
            let ran = job.refuse_front();
            assert_eq!(ran.result.as_ref().unwrap_err(), &ErrorCode::Unavailable);
            let r = hub.act_finish(job, ran);
            assert_eq!(r.unwrap_err(), ErrorCode::Unavailable);
            assert!(hub.take_detail().unwrap().contains("nothing was sent"));
        }
        ActBegun::Done(r) => panic!("expected a job, got {r:?}"),
    }
    assert!(hub.platform().with_desk(|d| d.app("TextEdit").unwrap().sent.borrow().is_empty()), "nothing reached the app");
}

#[test]
fn a_prefetched_read_is_used_while_fresh_and_ignored_once_stale() {
    let run = |age: Duration| {
        let (mut hub, a) = hub_with(SharedDesktop::new(desk()), |e| e.with_risky(RiskyMode::Deny));
        // a read that says the app is unavailable: what the decision sees if it uses it
        let mut p = Prefetch::new("TextEdit", vec![(true, Err(ErrorCode::Unavailable))], None);
        p.taken = Instant::now().checked_sub(age).unwrap();
        let r = match hub.act_start_with(&a, "TextEdit", &click("0.1"), Some(p)) { ActBegun::Done(r) => r.map(|_| ()), ActBegun::Run(_) => Ok(()) };
        (r, hub.metrics(&a).unwrap().unlocked_decide_reads)
    };
    assert_eq!(run(Duration::ZERO), (Err(ErrorCode::Unavailable), 1), "a fresh read is what the decision judged by");
    assert_eq!(run(Duration::from_secs(3)), (Ok(()), 0), "a stale one is not: the platform is asked");
}

#[test]
fn a_prefetch_for_another_app_is_never_used() {
    let (mut hub, a) = hub_with(SharedDesktop::new(desk()), |e| e.with_risky(RiskyMode::Deny));
    let p = Prefetch::new("Terminal", vec![(true, Err(ErrorCode::Unavailable))], None);
    assert!(matches!(hub.act_start_with(&a, "TextEdit", &click("0.1"), Some(p)), ActBegun::Run(_)));
    assert_eq!(hub.metrics(&a).unwrap().unlocked_decide_reads, 0);
}

#[test]
fn a_prefetch_is_made_only_for_a_session_that_may_act_and_holds_the_lease() {
    let (mut hub, a) = hub_with(SharedDesktop::new(desk()), |e| e.with_risky(RiskyMode::Deny));
    let b = hub.open_session("b", deny_nothing()).unwrap();
    assert!(hub.act_prefetch(&a, "TextEdit", &click("0.1")).is_some(), "the lease holder's decision reads the target");
    assert!(hub.act_prefetch(&b, "TextEdit", &click("0.1")).is_none(), "no lease: nothing is read for it (the read is not a way past the refusal)");
    let denied = hub.open_session("c", Policy::deny(vec!["TextEdit".into()])).unwrap();
    assert!(hub.act_prefetch(&denied, "TextEdit", &click("0.1")).is_none(), "a denied app is not read for it");
    assert!(hub.act_prefetch(&a, "TextEdit", &Action::Key("return".into())).is_none(), "a key judges nothing: nothing to read");
}

#[test]
fn a_capability_whole_and_cut_apart_answers_alike_and_a_panic_in_the_call_is_closed() {
    let (mut hub, a) = hub_with(SharedDesktop::new(desk()), |e| e);
    let req = Capability::Windows { app: "TextEdit".into() };
    let whole = hub.capability(&a, &req).map(|r| format!("{r:?}"));
    let cut = match hub.capability_start(&a, &req) {
        CapBegun::Run(mut job) => { assert!(job.is_unlocked()); let ran = job.fetch(); hub.capability_finish(job, ran).map(|r| format!("{r:?}")) }
        CapBegun::Done(r) => r.map(|r| format!("{r:?}")),
    };
    assert_eq!(whole, cut);
    // a call that never came back (its thread panicked): the record half is given `unavailable` and the request is closed in the log
    if let CapBegun::Run(job) = hub.capability_start(&a, &req) {
        let lost = job.lost();
        assert_eq!(hub.capability_finish(job, lost).unwrap_err(), ErrorCode::Unavailable);
    }
    assert_eq!(hub.metrics(&a).unwrap().unlocked_capabilities, 2);
}

#[test]
fn a_call_made_on_another_thread_is_scoped_to_its_session_on_that_thread() {
    // the backend's session scope is per thread: each call step sets it on the thread that makes the call, whichever thread that is
    let (mut hub, a) = hub_with(SharedDesktop::new(desk()), |e| e);
    let CapBegun::Run(mut cap) = hub.capability_start(&a, &Capability::Windows { app: "TextEdit".into() }) else { panic!("a job") };
    let ActBegun::Run(mut act) = hub.act_start(&a, "TextEdit", &set("0.1", "x")) else { panic!("a job") };
    let (mut cap_ran, mut act_ran) = (None, None);
    let (t_cap, t_act) = {
        let (c, a) = (&mut cap_ran, &mut act_ran);
        std::thread::scope(|s| {
            let h1 = s.spawn(|| { *c = Some(cap.fetch()); std::thread::current().id() });
            let h2 = s.spawn(|| { *a = Some(act.fetch()); std::thread::current().id() });
            (h1.join().unwrap(), h2.join().unwrap())
        })
    };
    let scopes = hub.platform().scopes();
    assert!(scopes.contains(&(t_cap, a.clone())), "the capability's call was scoped on its own thread: {scopes:?}");
    assert!(scopes.contains(&(t_act, a.clone())), "and the action's: {scopes:?}");
    hub.capability_finish(cap, cap_ran.unwrap()).unwrap();
    hub.act_finish(act, act_ran.unwrap()).unwrap();
}

// ---------------------------------------------------------------- review fixes: stale reads, early refusals, lanes, leases

use std::sync::{Arc, Mutex};

fn mail_hub(shared: SharedDesktop, tune: impl FnOnce(Engine<SharedDesktop>) -> Engine<SharedDesktop>) -> (Mutex<Hub<SharedDesktop>>, String) {
    let (mut hub, a) = hub_with(shared, tune);
    hub.lease(&a, "Mail", None).unwrap();
    (Mutex::new(hub), a)
}

#[test]
fn a_read_taken_before_the_ui_changed_is_not_what_the_risky_gate_judges_by_once_it_is_stale() {
    // "Archive" is read as harmless, then relabelled "Delete account" before the decision: a stale read must not carry the press through
    let run = |age: Duration| {
        let (mut hub, a) = hub_with(SharedDesktop::new(desk()), |e| e.with_risky(RiskyMode::Deny));
        hub.lease(&a, "Mail", None).unwrap();
        let plan = hub.act_prefetch(&a, "Mail", &click("0.2")).expect("the decision reads the target");
        let mut p = plan.fetch();
        p.taken = Instant::now().checked_sub(age).unwrap();
        hub.platform().with_desk(|d| d.app("Mail").unwrap().edit_tree(|t| { t.find_by_id_mut("0.2").unwrap().title = "Delete account".into(); }));
        match hub.act_start_with(&a, "Mail", &click("0.2"), Some(p)) { ActBegun::Done(r) => r.map(|_| ()), ActBegun::Run(_) => Ok(()) }
    };
    assert_eq!(run(Duration::from_millis(400)), Err(ErrorCode::RiskyBlocked), "a read older than the bound is not used: the decision reads the app as it is");
    assert_eq!(run(Duration::ZERO), Ok(()), "(a read taken an instant before is still used: that is the bound's whole width, a few ms of scheduling)");
}

#[test]
fn nothing_is_read_for_a_decision_that_is_going_to_refuse_first() {
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = |shared: SharedDesktop| { let r = Arc::clone(&reads); shared.with_hook(Arc::new(move |kind, _| { if kind == "read" { r.fetch_add(1, Ordering::SeqCst); } })) };
    // stopped
    let shared = counted(SharedDesktop::new(desk()));
    let stop = shared.stop_flag();
    let (hub, a) = mail_hub(shared, |e| e.with_risky(RiskyMode::Deny));
    stop.store(true, Ordering::SeqCst);
    assert_eq!(act_shared(&hub, &a, "Mail", &click("0.2"), |_| {}, |_, r| r).unwrap_err(), ErrorCode::Stopped);
    assert_eq!(reads.load(Ordering::SeqCst), 0, "a stopped session's decision read nothing");
    // out of budget: the first click spends the one token, the second is refused before it reads
    reads.store(0, Ordering::SeqCst);
    let (hub, a) = mail_hub(counted(SharedDesktop::new(desk())), |e| e.with_risky(RiskyMode::Deny).with_budgets(Budgets { actions_per_minute: Some(1), ..Budgets::default() }));
    assert!(act_shared(&hub, &a, "Mail", &click("0.2"), |_| {}, |_, r| r).is_ok());
    let first = reads.swap(0, Ordering::SeqCst);
    assert!(first >= 1, "the first, which is judged, did read the target");
    assert_eq!(act_shared(&hub, &a, "Mail", &click("0.2"), |_| {}, |_, r| r).unwrap_err(), ErrorCode::RateLimited);
    assert_eq!(reads.load(Ordering::SeqCst), 0, "an empty budget read nothing");
    // tainted: this session read an app that carries other people's text, so it may not act in another
    reads.store(0, Ordering::SeqCst);
    let (hub, a) = mail_hub(counted(SharedDesktop::new(desk())), |e| e.with_risky(RiskyMode::Deny).with_taint(TaintConfig { mode: TaintMode::Enforce, ..Default::default() }));
    hub.lock().unwrap().tree(&a, "Mail").unwrap();
    reads.store(0, Ordering::SeqCst);
    assert_eq!(act_shared(&hub, &a, "TextEdit", &click("0.1"), |_| {}, |_, r| r).unwrap_err(), ErrorCode::Tainted);
    assert_eq!(reads.load(Ordering::SeqCst), 0, "a tainted session's refused action read nothing");
}

#[test]
fn an_action_that_waited_for_the_hub_lock_does_not_judge_by_a_read_taken_before_the_wait() {
    // the read is made (and sees "Archive"), then the lock is held by someone else while the UI changes: the decision reads again
    let (parked_tx, parked_rx) = std::sync::mpsc::channel::<()>();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    let (parked_tx, go_rx) = (Mutex::new(parked_tx), Mutex::new(go_rx));
    let shared = SharedDesktop::new(desk()).with_hook(Arc::new(move |kind, app| {
        if kind == "read.done" && app == "Mail" { let _ = parked_tx.lock().unwrap().send(()); let _ = go_rx.lock().unwrap().recv_timeout(Duration::from_secs(10)); }
    }));
    let (hub, a) = mail_hub(shared, |e| e.with_risky(RiskyMode::Deny));
    let hub = Arc::new(hub);
    let t = { let (hub, a) = (Arc::clone(&hub), a.clone()); std::thread::spawn(move || act_shared(&hub, &a, "Mail", &click("0.2"), |_| {}, |_, r| r)) };
    parked_rx.recv_timeout(Duration::from_secs(10)).expect("the decision's read is made and the thread waits after it");
    let held = hub.lock().unwrap(); // someone else has the hub
    held.platform().with_desk(|d| d.app("Mail").unwrap().edit_tree(|t| { t.find_by_id_mut("0.2").unwrap().title = "Delete account".into(); }));
    go_tx.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(40)); // well inside the age bound: only the wait for the lock can tell the read is not to be trusted
    drop(held);
    assert_eq!(t.join().unwrap().unwrap_err(), ErrorCode::RiskyBlocked, "the press was judged by the app as it is");
}

#[test]
fn an_unlocked_call_is_only_made_inside_a_turn_so_a_lane_skipped_while_the_app_was_not_served_means_the_lock() {
    let shared = SharedDesktop::new(desk());
    let serving = shared.serving_flag();
    let (hub, a) = mail_hub(shared, |e| e);
    serving.store(false, Ordering::SeqCst); // when the lane is asked for, the backend does not serve the app (a browser in its reconnect gap)
    let flip = Arc::clone(&serving);
    let r = act_shared(&hub, &a, "TextEdit", &set("0.1", "x"), move |_| flip.store(true, Ordering::SeqCst), |_, r| r); // ... and does by the time of the decision
    assert!(r.is_ok());
    let m = hub.lock().unwrap().metrics(&a).unwrap();
    assert_eq!(m.unlocked_actions, 0, "no turn was held, so the call was made under the hub lock");
    // the same for a capability that needs the app's lane
    serving.store(false, Ordering::SeqCst);
    let flip = Arc::clone(&serving);
    let r = capability_shared(&hub, &a, &Capability::Windows { app: "TextEdit".into() }, move |_| flip.store(true, Ordering::SeqCst), |_, r| r);
    assert!(r.is_ok());
    assert_eq!(hub.lock().unwrap().metrics(&a).unwrap().unlocked_capabilities, 0);
    // control: with a turn, the same call is made without the lock
    let r = act_shared(&hub, &a, "TextEdit", &set("0.1", "y"), |_| {}, |_, r| r);
    assert!(r.is_ok());
    assert_eq!(hub.lock().unwrap().metrics(&a).unwrap().unlocked_actions, 1);
}

#[test]
fn a_browser_call_that_comes_back_after_the_lease_changed_hands_renews_nothing_of_the_new_holders() {
    let clock = ManualClock::new(1_000_000);
    let desk = FakeDesktop::new().with("Chrome", FakePlatform::new("Chrome"));
    let mut hub = Hub::new(Engine::new(SharedDesktop::new(desk), deny_nothing()).with_clock(Box::new(clock.clone())), Box::new(clock.clone()), Box::new(MemoryLog::new()));
    let (s1, s2) = (hub.open_session("s1", deny_nothing()).unwrap(), hub.open_session("s2", deny_nothing()).unwrap());
    hub.lease(&s1, "Chrome", Some(10_000)).unwrap();
    let req = Capability::Browser { app: "Chrome".into(), op: BrowserOp::OpenTab { url: "https://x.test/".into() } };
    let CapBegun::Run(job) = hub.capability_start(&s1, &req) else { panic!("a job") };
    clock.advance(40_000); // s1's lease lapses while its call is in the browser, and s2 takes the app
    hub.lease(&s2, "Chrome", Some(10_000)).unwrap();
    let before = hub.leases_list(Some("Chrome"))[0].expires_in_ms;
    clock.advance(3_000);
    let tab = TabInfo { id: 7, title: Some("t".into()), url: Some("https://x.test/".into()), active: false, owner: Some(TabOwner::Created), loading: false, current: false };
    let _ = hub.capability_finish(job, CapRan { result: Ok(CapResult::Tab(tab)), detail: None, unlocked: true });
    let after = hub.leases_list(Some("Chrome"))[0].expires_in_ms;
    assert_eq!(after, before - 3_000, "s1's late answer did not extend s2's lease");
    assert_eq!(hub.leases_list(Some("Chrome"))[0].holder, s2);
}
