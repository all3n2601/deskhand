//! A `run_steps` step marked `risky` (what a recipe writes on a Save or a Move to Trash, whose label the risky-action
//! gate does not match): it runs only when the mode that applies now is `allow`. Under `deny`, under `ask` (there is
//! no approval to hold for a marker) and on a backend that cannot say its mode it is refused and never sent, in a real
//! run and in the dry run's forecast. Fake platform only; nothing here touches a real app.
use deskhand_core::{
    Action, Api, Base, Check, Engine, ErrorCode, Event, EventKind, FakeDesktop, FakePlatform, Metrics, Node, Outcome,
    Plan, Platform, Policy, RefTable, RiskyMode, SettleConfig, SettleReport, TaintConfig, TaintMode, TreeRead,
};
use deskhand_mcp::{handle, Backend, Local};
use serde_json::{json, Value};
use std::time::Duration;

/// A window whose `Save` button writes "saved" into the text area when pressed (`Save` is not a risky label).
fn platform() -> FakePlatform {
    let mut t = Node::new("", "AXApplication").with_title("Calendar").with_children(vec![Node::new("", "AXWindow")
        .with_title("Event")
        .with_children(vec![
            Node::new("", "AXButton").with_title("Save"),
            Node::new("", "AXTextArea").with_value(""),
        ])]);
    t.assign_ids();
    FakePlatform::with_tree("Calendar", t).on_click("0.0", "0.1", "saved")
}

fn backend(mode: RiskyMode) -> Local<FakePlatform> {
    Local(Engine::new(platform(), Policy::deny(vec![])).with_risky(mode))
}

fn tool<B: Backend>(b: &mut B, name: &str, args: Value) -> (String, bool) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["result"]["isError"].as_bool().unwrap())
}

fn saved<P: Platform>(p: &P) -> bool {
    p.tree("Calendar").unwrap().find_by_id("0.1").and_then(|n| n.value.clone()).unwrap_or_default().contains("saved")
}

fn batch(risky: Value, dry: bool) -> Value {
    let mut step = json!({"tool": "press", "role": "AXButton", "title": "Save"});
    if !risky.is_null() {
        step["risky"] = risky;
    }
    json!({"app": "Calendar", "dry_run": dry, "steps": [{"tool": "press_key", "key": "Escape"}, step]})
}

#[test]
fn a_marked_step_runs_under_allow_and_an_unmarked_one_runs_under_every_mode() {
    let mut b = backend(RiskyMode::Allow);
    let (t, e) = tool(&mut b, "run_steps", batch(json!(true), false));
    assert!(!e && t.starts_with("ran all 2 steps"), "{t}");
    assert!(saved(&b.0.platform), "{t}");
    // `Save` is not a label the gate matches: without the marker even `deny` presses it, so the marker is what refuses below
    for mode in [RiskyMode::Deny, RiskyMode::Ask] {
        let mut b = backend(mode);
        let (t, e) = tool(&mut b, "run_steps", batch(Value::Null, false));
        assert!(!e && saved(&b.0.platform), "{mode:?}: {t}");
        let mut b = backend(mode);
        let (t, e) = tool(&mut b, "run_steps", batch(json!(false), false));
        assert!(!e && saved(&b.0.platform), "{mode:?}: risky = false is no marker: {t}");
    }
}

#[test]
fn under_deny_or_ask_a_marked_step_is_refused_and_never_sent() {
    for (mode, code) in [(RiskyMode::Deny, "risky_blocked"), (RiskyMode::Ask, "approval_denied")] {
        let mut b = backend(mode);
        let (t, e) = tool(&mut b, "run_steps", batch(json!(true), false));
        assert!(e, "{mode:?}: {t}");
        assert!(t.contains(&format!("2. press: FAILED error: {code}:")) && t.contains("marked risky by its recipe"), "{mode:?}: {t}");
        assert!(t.contains("1. press_key:") && t.contains("stopped at step 2 of 2"), "{mode:?}: the step before it ran: {t}");
        assert!(!saved(&b.0.platform), "{mode:?}: Save was never pressed: {t}");
        assert!(!t.contains("approval_required"), "{mode:?}: nothing is held for approval: {t}");
    }
}

#[test]
fn the_dry_run_forecasts_the_same_refusal_and_runs_nothing() {
    for (mode, refused) in [(RiskyMode::Allow, None), (RiskyMode::Deny, Some("risky_blocked")), (RiskyMode::Ask, Some("approval_denied"))] {
        let mut b = backend(mode);
        let (t, e) = tool(&mut b, "run_steps", batch(json!(true), true));
        assert!(!e, "{mode:?}: {t}");
        match refused {
            None => assert!(!t.contains("REFUSED") && t.contains("2. press: would"), "{mode:?}: {t}"),
            Some(code) => assert!(
                t.contains(&format!("2. press: would be REFUSED ({code}): this step is marked risky")) && t.contains("1 would be refused"),
                "{mode:?}: {t}"
            ),
        }
        assert!(!saved(&b.0.platform), "{mode:?}");
    }
}

#[test]
fn a_marker_that_is_not_true_or_false_stops_the_batch_before_anything_runs() {
    let mut b = backend(RiskyMode::Allow);
    let (t, e) = tool(&mut b, "run_steps", batch(json!("yes"), false));
    assert!(e && t.contains("invalid_input") && t.contains("`risky` must be true or false") && t.contains("Nothing was run"), "{t}");
    assert!(!saved(&b.0.platform));
}

#[test]
fn the_taint_guard_raising_the_gate_mid_session_refuses_a_marked_step() {
    // the same window under Mail, an app that carries other people's words: reading it taints the session
    let mut t = platform().tree("Calendar").unwrap();
    t.title = "Mail".into();
    let mail = FakePlatform::with_tree("Mail", t).on_click("0.0", "0.1", "saved");
    let mut b = Local(Engine::new(FakeDesktop::new().with("Mail", mail), Policy::deny(vec![])).with_taint(TaintConfig { mode: TaintMode::Enforce, ..Default::default() }));
    let mail_batch = json!({"app": "Mail", "steps": [{"tool": "press", "role": "AXButton", "title": "Save", "risky": true}]});
    // untainted, the mode is the configured one (allow, the default); a dry run of a press reads the label, which taints
    assert_eq!(b.risky_mode(), Some(RiskyMode::Allow));
    let (r, _) = tool(&mut b, "read_tree", json!({"app": "Mail"}));
    assert_eq!(b.risky_mode(), Some(RiskyMode::Deny), "reading Mail taints the session and raises the gate: {r}");
    let (t, e) = tool(&mut b, "run_steps", mail_batch);
    assert!(e && t.contains("1. press: FAILED error: risky_blocked:"), "{t}");
    let pressed = b.0.platform.tree("Mail").unwrap().find_by_id("0.1").and_then(|n| n.value.clone()).unwrap_or_default();
    assert!(!pressed.contains("saved"), "{t}");
}

/// `Local`, except that it cannot say its risky-action mode (as an older daemon cannot).
struct Mute(Local<FakePlatform>);

impl Api for Mute {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> { self.0.tree(app) }
    fn tree_view(&mut self, app: &str, menus: bool) -> Result<Node, ErrorCode> { self.0.tree_view(app, menus) }
    fn tree_read(&mut self, app: &str, menus: bool, since: Option<Base>) -> Result<TreeRead, ErrorCode> { self.0.tree_read(app, menus, since) }
    fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { self.0.act(app, action) }
    fn act_settled(&mut self, app: &str, action: &Action, cfg: &SettleConfig) -> Result<(Outcome, SettleReport), ErrorCode> { self.0.act_settled(app, action, cfg) }
    fn plan(&mut self, app: &str, action: &Action) -> Result<Plan, ErrorCode> { self.0.plan(app, action) }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { self.0.diagnostics() }
    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { self.0.metrics() }
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { self.0.apps() }
    fn error_detail(&mut self) -> Option<String> { self.0.error_detail() }
    fn set_approval_id(&mut self, id: Option<String>) { self.0.set_approval_id(id) }
    fn approval_notice(&mut self) -> Option<deskhand_core::ApprovalNotice> { self.0.approval_notice() }
}

impl Backend for Mute {
    fn watch(&mut self, app: &str, kinds: Option<Vec<EventKind>>, max: usize, window: Duration) -> Result<Vec<Event>, ErrorCode> {
        self.0.watch(app, kinds, max, window)
    }
    fn refs(&mut self) -> &mut RefTable { self.0.refs() }
}

#[test]
fn a_backend_that_cannot_say_its_mode_refuses_a_marked_step_and_runs_an_unmarked_one() {
    let mut b = Mute(backend(RiskyMode::Allow));
    assert_eq!(b.risky_mode(), None);
    let (t, e) = tool(&mut b, "run_steps", batch(json!(true), true));
    assert!(!e && t.contains("would be REFUSED (risky_blocked): this step is marked risky by its recipe and this server cannot say"), "{t}");
    let (t, e) = tool(&mut b, "run_steps", batch(json!(true), false));
    assert!(e && t.contains("2. press: FAILED error: risky_blocked:") && !saved(&b.0 .0.platform), "{t}");
    let (t, e) = tool(&mut b, "run_steps", batch(Value::Null, false));
    assert!(!e && saved(&b.0 .0.platform), "{t}");
}
