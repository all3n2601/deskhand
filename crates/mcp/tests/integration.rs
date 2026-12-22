//! Where the features meet, through the tools the model calls: the risky gate with `run_steps` and `dry_run`,
//! undo with typing and with deltas, the stop and the budgets with batches and `return_state` reads.
//! Mock backend only. Written by the integration review of the merged branches.
use deskhand_core::{Budgets, Engine, FakeMenu, FakePlatform, ManualClock, Node, Policy, RiskyMode};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};

fn tool<B: deskhand_mcp::Backend>(b: &mut B, name: &str, args: Value) -> (String, bool) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["result"]["isError"].as_bool().unwrap())
}

/// Window: Send (0.0), Save (0.1), a text area "Body" (0.2), and enough labelled rows (0.3 ...) that a change to
/// one of them is much smaller than the whole read, as a delta needs to be.
fn mail() -> Node {
    let mut kids = vec![
        Node::new("", "AXButton").with_title("Send"),
        Node::new("", "AXButton").with_title("Save"),
        Node::new("", "AXTextArea").with_title("Body").with_value(""),
    ];
    kids.extend((0..30).map(|i| Node::new("", "AXTextField").with_title(format!("Recipient number {i}")).with_value(format!("person{i}@example.com"))));
    let mut t = Node::new("", "AXApplication").with_title("Mail").with_children(vec![Node::new("", "AXWindow").with_title("Draft").with_children(kids)]);
    t.assign_ids();
    t
}

fn body(b: &Local<FakePlatform>) -> String {
    deskhand_core::Platform::tree(&b.0.platform, "Mail").unwrap().find_by_id("0.2").unwrap().value.clone().unwrap_or_default()
}

fn backend() -> Local<FakePlatform> { Local(Engine::new(FakePlatform::with_tree("Mail", mail()), Policy::deny(vec![]))) }

/// `mail()` with a position for every element (pointer actions that name an element are pressed at its centre,
/// and the gate needs to know what is there): the window, then each child in its own row.
fn placed_mail() -> Node {
    let mut t = mail();
    t.children[0].bounds = Some(deskhand_core::Bounds::new(0, 0, 600, 4000));
    for (i, c) in t.children[0].children.iter_mut().enumerate() { c.bounds = Some(deskhand_core::Bounds::new(10, 40 * i as i32, 100, 30)); }
    t
}

fn gated() -> Local<FakePlatform> {
    Local(Engine::new(FakePlatform::with_tree("Mail", placed_mail()).with_menus(vec![FakeMenu::menu("Edit", vec![FakeMenu::item("Delete"), FakeMenu::item("Copy")])]), Policy::deny(vec![])).with_risky(RiskyMode::Deny))
}

// ---- risky gate x run_steps x dry_run ----

#[test]
fn a_batch_stops_at_the_risky_step_after_running_the_ones_before_it() {
    let mut b = gated();
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "Mail", "steps": [
        {"tool": "append_text", "id": "0.2", "text": "Dear Alex"},
        {"tool": "press", "id": "0.0"},
        {"tool": "append_text", "id": "0.2", "text": " never written"},
    ]}));
    assert!(e && t.contains("2. press: FAILED") && t.contains("risky_blocked") && t.contains("stopped at step 2 of 3") && t.contains("not undone"), "{t}");
    assert_eq!(body(&b), "Dear Alex", "step 1 ran, step 3 did not");
}

#[test]
fn a_dry_run_of_a_batch_forecasts_the_gate_for_every_way_to_press_and_runs_nothing() {
    let mut b = gated();
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "Mail", "dry_run": true, "steps": [
        {"tool": "append_text", "id": "0.2", "text": "hello"},
        {"tool": "press", "id": "0.0"},
        {"tool": "menu_action", "path": ["Edit", "Delete"]},
        {"tool": "menu_action", "path": ["Edit", "Copy"]},
        {"tool": "press", "id": "0.1"},
    ]}));
    assert!(!e, "{t}");
    assert!(t.contains("2. press: would be REFUSED (risky_blocked)") && t.contains("3. menu_action: would be REFUSED (risky_blocked)"), "{t}");
    assert!(t.contains("3 of 5 steps would run as asked; 2 would be refused"), "{t}");
    assert_eq!(body(&b), "", "nothing was written");
    assert_eq!(b.0.metrics.actions, 0);
    assert_eq!(b.0.metrics.risky_blocks, 0, "a forecast is not a block");
}

#[test]
fn menu_action_and_click_at_obey_the_gate_through_the_tools() {
    let mut b = gated();
    let (t, e) = tool(&mut b, "menu_action", json!({"app": "Mail", "path": ["Edit", "Delete"]}));
    assert!(e && t.starts_with("error: risky_blocked:") && t.contains("\"Delete\""), "{t}");
    assert!(!tool(&mut b, "menu_action", json!({"app": "Mail", "path": ["Edit", "Copy"]})).1);
    b.0.platform.set_frontmost("Mail");
    let (t, e) = tool(&mut b, "click_at", json!({"app": "Mail", "id": "0.0"}));
    assert!(e && t.starts_with("error: risky_blocked:"), "{t}");
    assert!(!tool(&mut b, "click_at", json!({"app": "Mail", "id": "0.1"})).1);
    // a drag whose release lands on Send presses it
    let (t, e) = tool(&mut b, "drag", json!({"app": "Mail", "id": "0.1", "to_id": "0.0"}));
    assert!(e && t.starts_with("error: risky_blocked:"), "{t}");
    let (t, e) = tool(&mut b, "drag", json!({"app": "Mail", "id": "0.0", "to_id": "0.1"}));
    assert!(e && t.starts_with("error: risky_blocked:"), "{t}");
    assert!(!tool(&mut b, "drag", json!({"app": "Mail", "id": "0.1", "to_id": "0.2"})).1);
    let (t, _) = tool(&mut b, "drag", json!({"app": "Mail", "id": "0.1", "to_id": "0.0", "dry_run": true}));
    assert!(t.contains("would be REFUSED (risky_blocked)"), "{t}");
}

// ---- stop x batch x settle ----

#[test]
fn after_a_stop_a_batch_does_not_start_and_says_what_to_do() {
    let mut b = backend();
    b.0.platform.press_escape_twice();
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "Mail", "return_state": true, "steps": [{"tool": "append_text", "id": "0.2", "text": "x"}]}));
    assert!(e && t.contains("1. append_text: FAILED error: stopped:") && t.contains("there is no tool to continue"), "{t}");
    assert_eq!(body(&b), "");
    // an action with return_state or expect (which would settle) is refused just as plainly
    let (t, e) = tool(&mut b, "press", json!({"app": "Mail", "id": "0.1", "return_state": true}));
    assert!(e && t.starts_with("error: stopped:"), "{t}");
    let (t, e) = tool(&mut b, "type_text", json!({"app": "Mail", "text": "x", "expect": {"element_exists": {"role": "AXButton"}}}));
    assert!(e && t.starts_with("error: stopped:"), "{t}");
    // reads, waits and a dry run still work, and the dry run says it would be refused
    assert!(!tool(&mut b, "read_tree", json!({"app": "Mail"})).1);
    assert!(!tool(&mut b, "wait_for", json!({"app": "Mail", "condition": "element_appears", "role": "AXButton", "timeout_seconds": 1})).1);
    let (t, e) = tool(&mut b, "press", json!({"app": "Mail", "id": "0.1", "dry_run": true}));
    assert!(!e && t.contains("would be REFUSED (stopped)"), "{t}");
}

// ---- budgets x batch x return_state ----

#[test]
fn the_action_budget_counts_each_step_of_a_batch_and_says_when_to_retry() {
    let clock = ManualClock::new(0);
    let e = Engine::new(FakePlatform::with_tree("Mail", mail()), Policy::deny(vec![])).with_clock(Box::new(clock))
        .with_budgets(Budgets { actions_per_minute: Some(2), ..Budgets::default() });
    let mut b = Local(e);
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "Mail", "steps": [
        {"tool": "append_text", "id": "0.2", "text": "a"}, {"tool": "append_text", "id": "0.2", "text": "b"}, {"tool": "append_text", "id": "0.2", "text": "c"},
    ]}));
    assert!(e && t.contains("3. append_text: FAILED error: rate_limited") && t.contains("retry after"), "{t}");
    assert_eq!(body(&b), "ab");
}

#[test]
fn a_read_budget_in_debt_is_told_with_its_retry_hint_on_every_read_tool() {
    let clock = ManualClock::new(0);
    let e = Engine::new(FakePlatform::with_tree("Mail", mail()), Policy::deny(vec![])).with_clock(Box::new(clock))
        .with_budgets(Budgets { read_bytes_per_minute: Some(10), ..Budgets::default() });
    let mut b = Local(e);
    assert!(!tool(&mut b, "read_tree", json!({"app": "Mail"})).1, "the first read goes through and leaves the session in debt");
    for (name, args) in [
        ("read_tree", json!({"app": "Mail"})), ("find", json!({"app": "Mail", "text": "Send"})), ("read_text", json!({"app": "Mail", "id": "0.2"})),
        ("element_at", json!({"app": "Mail", "x": 1, "y": 1})), ("press", json!({"app": "Mail", "id": "0.1", "dry_run": true})),
        ("wait_for", json!({"app": "Mail", "condition": "element_appears", "role": "AXButton"})),
        ("menu_list", json!({"app": "Mail"})), ("screenshot", json!({"app": "Mail"})),
    ] {
        let (t, e) = tool(&mut b, name, args);
        assert!(e && t.contains("rate_limited") && t.contains("retry after"), "{name}: {t}");
    }
}

#[test]
fn an_action_whose_state_read_is_over_the_read_budget_still_reports_the_action() {
    let e = Engine::new(FakePlatform::with_tree("Mail", mail()), Policy::deny(vec![])).with_budgets(Budgets { read_bytes_per_minute: Some(10), ..Budgets::default() });
    let mut b = Local(e);
    tool(&mut b, "read_tree", json!({"app": "Mail"})); // now in debt
    let (t, e) = tool(&mut b, "append_text", json!({"app": "Mail", "id": "0.2", "text": "hi", "return_state": true}));
    assert!(!e && t.contains("verified") && t.contains("could not re-read") && t.contains("rate_limited"), "{t}");
    assert_eq!(body(&b), "hi");
}

// ---- undo x typing x deltas ----

#[test]
fn undo_restores_what_type_text_wrote_and_a_delta_read_shows_it_going_back() {
    let mut b = backend();
    let (t, _) = tool(&mut b, "read_tree", json!({"app": "Mail"}));
    let v0: u64 = t.lines().next().unwrap().strip_prefix("version ").unwrap().parse().unwrap();
    tool(&mut b, "set_value", json!({"app": "Mail", "id": "0.2", "text": "one"}));
    let (t, e) = tool(&mut b, "type_text", json!({"app": "Mail", "text": " two"}));
    assert!(!e, "{t}");
    assert_eq!(body(&b), "one two");
    let (t, e) = tool(&mut b, "undo", json!({"app": "Mail"}));
    assert!(!e && t.contains("undid"), "{t}");
    assert_eq!(body(&b), "one", "the typing is undone first");
    let (t, _) = tool(&mut b, "read_tree", json!({"app": "Mail", "since": v0}));
    assert!(t.contains("only what changed since") && t.contains("one"), "{t}");
    assert!(!t.contains("two"), "{t}");
    let (t, e) = tool(&mut b, "undo", json!({"app": "Mail"}));
    assert!(!e && body(&b).is_empty(), "{t}");
    let (t, e) = tool(&mut b, "undo", json!({"app": "Mail"}));
    assert!(e && t.contains("nothing to undo"), "{t}");
}

#[test]
fn a_batch_can_write_type_and_undo_and_end_with_a_delta() {
    let mut b = backend();
    tool(&mut b, "read_tree", json!({"app": "Mail"}));
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "Mail", "return_state": true, "state_mode": "delta", "steps": [
        {"tool": "set_value", "id": "0.2", "text": "draft"},
        {"tool": "type_text", "text": "!"},
        {"tool": "undo"},
    ]}));
    assert!(!e && t.contains("ran all 3 steps"), "{t}");
    assert_eq!(body(&b), "draft");
    assert!(t.contains("only what changed since version"), "state_mode delta is honoured at the end of a batch: {t}");
}

#[test]
fn an_undo_is_a_write_so_the_stop_and_the_gate_budget_apply_and_a_dry_run_says_what_it_would_restore() {
    let mut b = backend();
    tool(&mut b, "set_value", json!({"app": "Mail", "id": "0.2", "text": "keep"}));
    let (t, e) = tool(&mut b, "undo", json!({"app": "Mail", "dry_run": true}));
    assert!(!e && t.contains("would restore") && body(&b) == "keep", "{t}");
    b.0.platform.press_escape_twice();
    let (t, e) = tool(&mut b, "undo", json!({"app": "Mail"}));
    assert!(e && t.starts_with("error: stopped:"), "{t}");
    assert_eq!(body(&b), "keep");
}

// ---- expect x every acting tool ----

#[test]
fn expect_is_checked_after_every_tool_that_takes_one_and_refused_where_it_cannot_be() {
    let mut b = backend();
    for (name, args) in [
        ("press", json!({"app": "Mail", "id": "0.1", "expect": {"element_exists": {"role": "AXButton", "title": "Save"}}})),
        ("append_text", json!({"app": "Mail", "id": "0.2", "text": "a", "expect": {"value_contains": {"text": "a"}}})),
        ("set_value", json!({"app": "Mail", "id": "0.2", "text": "b", "expect": {"value_contains": {"text": "b"}}})),
        ("type_text", json!({"app": "Mail", "text": "c", "expect": {"value_contains": {"text": "bc", "role": "AXTextArea"}}})),
        ("press_key", json!({"app": "Mail", "key": "Return", "expect": {"element_exists": {"role": "AXButton"}}})),
        ("perform", json!({"app": "Mail", "id": "0.2", "verb": "focus", "expect": {"element_exists": {"role": "AXTextArea"}}})),
    ] {
        let (t, e) = tool(&mut b, name, args);
        assert!(!e && t.contains("expect: PASS"), "{name}: {t}");
    }
    // an unmet expect fails the call for each of them
    let (t, e) = tool(&mut b, "type_text", json!({"app": "Mail", "text": "d", "expect": {"value_contains": {"text": "zzz", "role": "AXTextArea"}}}));
    assert!(e && t.contains("expect: FAIL"), "{t}");
    // tools that cannot check one say so rather than ignore it
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "Mail", "steps": [{"tool": "menu_action", "path": ["Edit", "Copy"], "expect": {"element_exists": {"role": "AXButton"}}}]}));
    assert!(e && t.contains("`expect` cannot be used with `menu_action`"), "{t}");
}

#[test]
fn an_expect_on_a_tool_that_cannot_check_it_is_refused_not_ignored() {
    // a model that asks for a check and gets none would believe the result was verified
    let mut b = gated();
    b.0.platform.set_frontmost("Mail");
    for (name, args) in [
        ("menu_action", json!({"app": "Mail", "path": ["Edit", "Copy"]})), ("undo", json!({"app": "Mail"})),
        ("launch_app", json!({"app": "Mail"})), ("activate_app", json!({"app": "Mail"})), ("quit_app", json!({"app": "Mail"})),
        ("click_at", json!({"app": "Mail", "id": "0.1"})), ("hover", json!({"app": "Mail", "id": "0.1"})),
        ("scroll", json!({"app": "Mail", "id": "0.1", "dy": 1})), ("drag", json!({"app": "Mail", "id": "0.1", "to_id": "0.1"})),
    ] {
        let mut with = args.clone();
        with["expect"] = json!({"element_exists": {"role": "AXButton"}});
        let (t, e) = tool(&mut b, name, with);
        assert!(e && t.starts_with("error: invalid_input:") && t.contains("`expect` cannot be used with"), "{name}: {t}");
        assert_eq!(b.0.metrics.actions, 0, "{name}: nothing ran");
    }
}


// ---- launch_app waits for a window ----

/// An app with no window yet; a window appears as the second read is served (the app opening it a moment after launch).
fn windowless(opens: bool) -> Local<FakePlatform> {
    let tree = Node::new("", "AXApplication").with_title("Mail");
    let p = FakePlatform::with_tree("Mail", tree);
    let p = if opens { p.drift_on_read(2, |t| { t.children.push(Node::new("", "AXWindow").with_title("Draft")); t.assign_ids(); }) } else { p };
    Local(Engine::new(p, Policy::deny(vec![])))
}

#[test]
fn launch_app_can_wait_for_a_window() {
    let mut b = windowless(true);
    let (t, e) = tool(&mut b, "launch_app", json!({"app": "Mail", "wait_for_window_ms": 1000}));
    assert!(!e, "{t}");
    assert!(t.contains("Mail is running") && t.contains("a window is open"), "{t}");
    assert!(!t.contains("Draft"), "a window's title is the app's text and is not echoed: {t}");
}

#[test]
fn a_window_that_never_appears_is_not_an_error_the_launch_succeeded() {
    let mut b = windowless(false);
    let (t, e) = tool(&mut b, "launch_app", json!({"app": "Mail", "wait_for_window_ms": 50}));
    assert!(!e, "{t}");
    assert!(t.contains("Mail is running") && t.contains("no window appeared"), "{t}");
}

#[test]
fn launch_app_without_wait_for_window_ms_does_not_wait_and_says_nothing_of_windows() {
    for args in [json!({"app": "Mail"}), json!({"app": "Mail", "wait_for_window_ms": 0})] {
        let mut b = windowless(false);
        let (t, e) = tool(&mut b, "launch_app", args.clone());
        assert!(!e && t.contains("Mail is running") && !t.contains("window"), "{args}: {t}");
    }
}

#[test]
fn a_dry_run_of_launch_app_waits_for_nothing() {
    let mut b = windowless(false);
    let (t, e) = tool(&mut b, "launch_app", json!({"app": "Mail", "wait_for_window_ms": 60000, "dry_run": true}));
    assert!(!e && t.contains("would") && !t.contains("window appeared"), "{t}");
    assert_eq!(b.0.metrics.actions, 0);
}

#[test]
fn a_launch_that_fails_is_still_an_error_with_no_wait() {
    let mut b = windowless(false);
    let (t, e) = tool(&mut b, "launch_app", json!({"app": "Nope", "wait_for_window_ms": 50}));
    assert!(e, "{t}");
    assert!(!t.contains("no window appeared"), "{t}");
}

#[test]
fn a_wait_beyond_the_cap_is_accepted_and_returns_as_soon_as_a_window_is_open() {
    // the cap itself (30 s) is pinned by `tools::window_wait_tests`; here an over-long ask is not refused and does not sleep
    let mut b = windowless(true);
    let t0 = std::time::Instant::now();
    let (t, e) = tool(&mut b, "launch_app", json!({"app": "Mail", "wait_for_window_ms": 60000}));
    assert!(!e && t.contains("a window is open"), "{t}");
    assert!(t0.elapsed() < std::time::Duration::from_secs(5), "{:?}", t0.elapsed());
}

#[test]
fn a_batch_may_wait_for_windows_at_most_60_seconds_in_all_and_one_that_would_wait_longer_runs_nothing() {
    // 20 launches of 30 s each would hold the session for ten minutes: the batch is refused before anything runs
    let launch = |ms: u64| json!({"tool": "launch_app", "app": "Mail", "wait_for_window_ms": ms});
    let mut b = windowless(false);
    let (t, e) = tool(&mut b, "run_steps", json!({"steps": [launch(30_000), launch(30_000), launch(30_000)]}));
    assert!(e && t.contains("at most 60 s") && t.contains("Nothing was run"), "{t}");
    assert_eq!(b.0.metrics.actions, 0);
    // a wait over the per-launch cap counts as the cap (30 s), as launch_app itself waits
    let err = deskhand_mcp::check_steps(None, &[launch(90_000), launch(90_000), launch(1)]).unwrap_err();
    assert!(err.contains("up to 60.001 s") && err.contains("at most 60 s"), "{err}");
    assert!(deskhand_mcp::check_steps(None, &[launch(90_000), launch(30_000)]).is_ok(), "60 s in all is allowed");
}
