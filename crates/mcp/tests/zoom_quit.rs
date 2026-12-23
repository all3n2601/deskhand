//! `zoom`, `quit_app` and the richer `list_apps` through the tools a model calls (R2.5, R3.5): what each says, what
//! it is told when something is wrong, and that every sibling path (`run_steps`, `dry_run`, `expect`, `return_state`)
//! applies the same checks. A fake platform only: no app is photographed or quit. (The rules are tested in the core,
//! `zoom_quit_tests`, `quit` and `zoom`.)
use deskhand_core::{
    AppInfo, Budgets, Engine, FakePlatform, FakeQuit, ManualClock, Policy, RiskyMode,
};
use deskhand_mcp::{handle, Backend, Local};
use serde_json::{json, Value};

fn call<B: Backend>(b: &mut B, name: &str, args: Value) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap()
}

fn tool<B: Backend>(b: &mut B, name: &str, args: Value) -> (String, bool) {
    let r = call(b, name, args);
    (
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        r["result"]["isError"].as_bool().unwrap(),
    )
}

fn backend() -> Local<FakePlatform> {
    Local(Engine::new(
        FakePlatform::new("TextEdit"),
        Policy::deny(vec![]),
    ))
}

// ---------------------------------------------------------------- zoom

#[test]
fn a_zoom_is_text_with_geometry_that_maps_back_to_the_screen_and_a_picture() {
    let mut b = backend();
    let r = call(
        &mut b,
        "zoom",
        json!({"app": "TextEdit", "x": 100, "y": 50, "w": 200, "h": 100}),
    );
    let c = r["result"]["content"].as_array().unwrap();
    assert_eq!(c.len(), 2, "{r}");
    let t = c[0]["text"].as_str().unwrap();
    // the fake window is 400x300 points at (10, 20), photographed at 2 pixels a point
    assert!(
        t.contains("zoom of window")
            && t.contains("rectangle (100, 50) 200x100 points of the window"),
        "{t}"
    );
    assert!(
        t.contains("the part is at (110, 70) and 200x100 points") && t.contains("pixels per point"),
        "{t}"
    );
    assert_eq!(
        (c[1]["type"].as_str(), c[1]["mimeType"].as_str()),
        (Some("image"), Some("image/png"))
    );
    assert!(c[1]["data"].as_str().unwrap().starts_with("iVBOR"));
    assert_eq!(r["result"]["isError"], false);
    assert_eq!(
        *b.0.platform.zoom_requests.borrow(),
        vec![(100.0, 50.0, 200.0, 100.0)]
    );
}

#[test]
fn numbers_a_model_sends_as_whole_or_fractional_points_both_work() {
    let mut b = backend();
    for (x, w) in [(json!(10), json!(40)), (json!(10.5), json!(40.25))] {
        let (t, e) = tool(
            &mut b,
            "zoom",
            json!({"app": "TextEdit", "x": x, "y": 5, "w": w, "h": 40}),
        );
        assert!(!e, "{t}");
    }
}

#[test]
fn a_rectangle_that_is_wrong_is_refused_in_words_and_nothing_is_photographed() {
    let mut b = backend();
    for (why, args) in [
        (
            "negative",
            json!({"app": "TextEdit", "x": -5, "y": 0, "w": 50, "h": 50}),
        ),
        (
            "zero size",
            json!({"app": "TextEdit", "x": 0, "y": 0, "w": 0, "h": 50}),
        ),
        (
            "huge",
            json!({"app": "TextEdit", "x": 0, "y": 0, "w": 1e9, "h": 50}),
        ),
        (
            "a missing number",
            json!({"app": "TextEdit", "x": 0, "y": 0, "w": 50}),
        ),
        (
            "not a number",
            json!({"app": "TextEdit", "x": "left", "y": 0, "w": 50, "h": 50}),
        ),
    ] {
        let (t, e) = tool(&mut b, "zoom", args);
        assert!(e && t.starts_with("error: invalid_input"), "{why}: {t}");
    }
    assert!(b.0.platform.zoom_requests.borrow().is_empty());
    // what is wrong is said
    let (t, _) = tool(
        &mut b,
        "zoom",
        json!({"app": "TextEdit", "x": -5, "y": 0, "w": 50, "h": 50}),
    );
    assert!(
        t.contains("Detail: zoom:") && t.contains("cannot be negative"),
        "{t}"
    );
}

#[test]
fn a_rectangle_outside_the_window_says_where_the_window_is_measured_from() {
    let mut b = backend();
    let (t, e) = tool(
        &mut b,
        "zoom",
        json!({"app": "TextEdit", "x": 380, "y": 0, "w": 100, "h": 100}),
    );
    assert!(
        e && t.starts_with("error: invalid_input")
            && t.contains("top-left corner")
            && t.contains("screenshot"),
        "{t}"
    );
}

#[test]
fn a_blocked_app_cannot_be_zoomed_into_and_is_never_photographed() {
    let mut denied = Local(Engine::new(
        FakePlatform::new("Mail"),
        Policy::deny(vec!["Mail".into()]),
    ));
    let (t, e) = tool(
        &mut denied,
        "zoom",
        json!({"app": "Mail", "x": 0, "y": 0, "w": 50, "h": 50}),
    );
    assert!(e && t.starts_with("error: policy_blocked"), "{t}");
    assert!(denied.0.platform.zoom_requests.borrow().is_empty());
    // not a whole-display capture either: the tool has no way to name a display or a screen point
    let (t, e) = tool(
        &mut backend(),
        "zoom",
        json!({"display": 1, "x": 0, "y": 0, "w": 50, "h": 50}),
    );
    assert!(
        e && t.starts_with("error: invalid_input"),
        "an app is required: {t}"
    );
}

#[test]
fn a_zoom_is_a_read_charged_to_the_same_budget_as_a_screenshot() {
    let mut b = Local(
        Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]))
            .with_clock(Box::new(ManualClock::new(0)))
            .with_budgets(Budgets {
                read_bytes_per_minute: Some(10),
                ..Budgets::default()
            }),
    );
    assert!(
        !tool(
            &mut b,
            "zoom",
            json!({"app": "TextEdit", "x": 0, "y": 0, "w": 50, "h": 50})
        )
        .1
    );
    let (t, e) = tool(
        &mut b,
        "zoom",
        json!({"app": "TextEdit", "x": 0, "y": 0, "w": 50, "h": 50}),
    );
    assert!(e && t.starts_with("error: rate_limited"), "{t}");
}

// ---------------------------------------------------------------- quit_app

#[test]
fn a_quit_says_the_app_exited_and_it_is_gone_from_the_list() {
    let mut b = backend();
    assert_eq!(tool(&mut b, "list_apps", json!({})).0, "TextEdit");
    let (t, e) = tool(&mut b, "quit_app", json!({"app": "TextEdit"}));
    assert!(!e && t.contains("quit") && t.contains("verified"), "{t}");
    assert_eq!(
        tool(&mut b, "list_apps", json!({})).0,
        "no apps are available to this session"
    );
}

#[test]
fn an_app_that_will_not_quit_is_still_running_and_the_error_says_so() {
    let mut b = Local(Engine::new(
        FakePlatform::new("TextEdit").with_quit(FakeQuit::Stays),
        Policy::deny(vec![]),
    ));
    let (t, e) = tool(&mut b, "quit_app", json!({"app": "TextEdit"}));
    assert!(
        e && t.starts_with("error: still_running:")
            && t.contains("never forces")
            && t.contains("still running after 5 s"),
        "{t}"
    );
    assert!(!t.contains("verified"), "{t}");
    // it is still there
    assert_eq!(tool(&mut b, "list_apps", json!({})).0, "TextEdit");
}

#[test]
fn the_app_running_the_agent_and_a_blocked_app_are_refused_and_nothing_is_asked() {
    let mut b = Local(Engine::new(
        FakePlatform::new("Terminal").with_quit_protected("that app is running this agent"),
        Policy::deny(vec![]),
    ));
    let (t, e) = tool(&mut b, "quit_app", json!({"app": "Terminal"}));
    assert!(
        e && t.starts_with("error: policy_blocked") && t.contains("never quits itself"),
        "{t}"
    );
    assert_eq!(b.0.platform.quit_requests.get(), 0);
    let mut b = Local(Engine::new(
        FakePlatform::new("Mail"),
        Policy::deny(vec!["mail.app".into()]),
    ));
    assert!(tool(&mut b, "quit_app", json!({"app": "Mail"})).1);
    assert_eq!(b.0.platform.quit_requests.get(), 0);
}

#[test]
fn a_dry_run_forecasts_and_asks_nothing_and_expect_is_refused() {
    let mut b = backend();
    let (t, e) = tool(
        &mut b,
        "quit_app",
        json!({"app": "TextEdit", "dry_run": true}),
    );
    assert!(
        !e && t.starts_with("dry run, nothing was changed: would ask TextEdit to quit")
            && t.contains("never a force"),
        "{t}"
    );
    assert_eq!(b.0.platform.quit_requests.get(), 0);
    let (t, e) = tool(
        &mut b,
        "quit_app",
        json!({"app": "TextEdit", "expect": {"element_absent": {"role": "AXWindow"}}}),
    );
    assert!(
        e && t.starts_with("error: invalid_input")
            && t.contains("`expect` cannot be used with `quit_app`"),
        "{t}"
    );
    assert_eq!(b.0.platform.quit_requests.get(), 0);
    // a dry run is refused where the act would be
    let mut p = Local(Engine::new(
        FakePlatform::new("Terminal").with_quit_protected("that is deskhand's own process"),
        Policy::deny(vec![]),
    ));
    let (t, _) = tool(
        &mut p,
        "quit_app",
        json!({"app": "Terminal", "dry_run": true}),
    );
    assert!(t.contains("would be REFUSED (policy_blocked)"), "{t}");
    let mut r = Local(
        Engine::new(FakePlatform::new("Send Money"), Policy::deny(vec![]))
            .with_risky(RiskyMode::Deny),
    );
    assert!(tool(
        &mut r,
        "quit_app",
        json!({"app": "Send Money", "dry_run": true})
    )
    .0
    .contains("would be REFUSED (risky_blocked)"));
}

#[test]
fn the_risky_gate_the_budget_and_the_stop_apply_to_the_tool() {
    let mut r = Local(
        Engine::new(FakePlatform::new("Send Money"), Policy::deny(vec![]))
            .with_risky(RiskyMode::Deny),
    );
    let (t, e) = tool(&mut r, "quit_app", json!({"app": "Send Money"}));
    assert!(e && t.starts_with("error: risky_blocked"), "{t}");
    assert_eq!(r.0.platform.quit_requests.get(), 0);
    let mut b = Local(
        Engine::new(
            FakePlatform::new("TextEdit").with_quit(FakeQuit::Stays),
            Policy::deny(vec![]),
        )
        .with_budgets(Budgets {
            actions_per_minute: Some(1),
            ..Budgets::default()
        })
        .with_clock(Box::new(ManualClock::new(0))),
    );
    assert!(tool(&mut b, "quit_app", json!({"app": "TextEdit"}))
        .0
        .starts_with("error: still_running"));
    assert!(tool(&mut b, "quit_app", json!({"app": "TextEdit"}))
        .0
        .starts_with("error: rate_limited"));
    let mut s = backend();
    s.0.platform.press_escape_twice();
    let (t, e) = tool(&mut s, "quit_app", json!({"app": "TextEdit"}));
    assert!(e && t.starts_with("error: stopped"), "{t}");
    assert_eq!(s.0.platform.quit_requests.get(), 0);
}

#[test]
fn run_steps_applies_every_check_a_single_quit_does() {
    // a quit in a batch is the same action: refused where the tool is, and the batch stops there
    let mut b = Local(Engine::new(
        FakePlatform::new("Terminal").with_quit_protected("that app is running this agent"),
        Policy::deny(vec![]),
    ));
    let (t, e) = tool(
        &mut b,
        "run_steps",
        json!({"app": "Terminal", "steps": [{"tool": "quit_app"}, {"tool": "press", "id": "0.0"}]}),
    );
    assert!(
        e && t.contains("1. quit_app: FAILED error: policy_blocked")
            && t.contains("stopped at step 1 of 2"),
        "{t}"
    );
    assert_eq!(b.0.platform.quit_requests.get(), 0);
    // still_running stops it too
    let mut b = Local(Engine::new(
        FakePlatform::new("TextEdit").with_quit(FakeQuit::Stays),
        Policy::deny(vec![]),
    ));
    let (t, e) = tool(
        &mut b,
        "run_steps",
        json!({"app": "TextEdit", "steps": [{"tool": "quit_app"}, {"tool": "press", "id": "0.0"}]}),
    );
    assert!(
        e && t.contains("FAILED error: still_running") && t.contains("stopped at step 1 of 2"),
        "{t}"
    );
    // risky gate, budget, stop, policy: through a batch as through the tool
    let mut r = Local(
        Engine::new(FakePlatform::new("Send Money"), Policy::deny(vec![]))
            .with_risky(RiskyMode::Deny),
    );
    assert!(tool(
        &mut r,
        "run_steps",
        json!({"app": "Send Money", "steps": [{"tool": "quit_app"}]})
    )
    .0
    .contains("risky_blocked"));
    let mut p = Local(Engine::new(
        FakePlatform::new("Mail"),
        Policy::deny(vec!["Mail".into()]),
    ));
    assert!(tool(
        &mut p,
        "run_steps",
        json!({"app": "Mail", "steps": [{"tool": "quit_app"}]})
    )
    .0
    .contains("policy_blocked"));
    let mut s = backend();
    s.0.platform.press_escape_twice();
    assert!(tool(
        &mut s,
        "run_steps",
        json!({"app": "TextEdit", "steps": [{"tool": "quit_app"}]})
    )
    .0
    .contains("stopped"));
    assert_eq!(s.0.platform.quit_requests.get(), 0);
    let mut b = Local(
        Engine::new(
            FakePlatform::new("TextEdit").with_quit(FakeQuit::Stays),
            Policy::deny(vec![]),
        )
        .with_budgets(Budgets {
            actions_per_minute: Some(1),
            ..Budgets::default()
        })
        .with_clock(Box::new(ManualClock::new(0))),
    );
    let (t, e) = tool(
        &mut b,
        "run_steps",
        json!({"app": "TextEdit", "steps": [{"tool": "quit_app"}, {"tool": "quit_app"}]}),
    );
    assert!(
        e && t.contains("1. quit_app: FAILED error: still_running"),
        "the first one is judged first: {t}"
    );
}

#[test]
fn run_steps_dry_run_plans_a_quit_and_runs_nothing_and_a_step_expect_is_refused_up_front() {
    let mut b = backend();
    let (t, e) = tool(
        &mut b,
        "run_steps",
        json!({"app": "TextEdit", "steps": [{"tool": "quit_app"}], "dry_run": true}),
    );
    assert!(
        !e && t.contains("1. quit_app: would ask TextEdit to quit")
            && t.contains("all 1 steps would run"),
        "{t}"
    );
    assert_eq!(b.0.platform.quit_requests.get(), 0);
    let mut p = Local(Engine::new(
        FakePlatform::new("Terminal").with_quit_protected("that is deskhand's own process"),
        Policy::deny(vec![]),
    ));
    let (t, _) = tool(
        &mut p,
        "run_steps",
        json!({"app": "Terminal", "steps": [{"tool": "quit_app"}], "dry_run": true}),
    );
    assert!(
        t.contains("1. quit_app: would be REFUSED (policy_blocked)")
            && t.contains("1 would be refused"),
        "{t}"
    );
    let (t, e) = tool(
        &mut b,
        "run_steps",
        json!({"app": "TextEdit", "steps": [{"tool": "quit_app", "expect": {"element_absent": {"role": "AXWindow"}}}]}),
    );
    assert!(
        e && t.contains("step 1")
            && t.contains("`expect` cannot be used with `quit_app`")
            && t.contains("Nothing was run"),
        "{t}"
    );
    assert_eq!(b.0.platform.quit_requests.get(), 0);
}

#[test]
fn return_state_after_a_batch_that_ends_in_a_quit_does_not_try_to_read_a_dead_app() {
    let mut b = backend();
    let (t, e) = tool(
        &mut b,
        "run_steps",
        json!({"app": "TextEdit", "steps": [{"tool": "quit_app"}], "return_state": true}),
    );
    assert!(!e && t.starts_with("ran all 1 steps"), "{t}");
    assert!(
        !t.contains("could not re-read") && t.contains("quit_app") && t.contains("has quit"),
        "it says there is nothing to read: {t}"
    );
    // a batch that quits one app and then ends in another still reads the last
    let mut d = Local(Engine::new(
        deskhand_core::FakeDesktop::new()
            .with("A", FakePlatform::new("A"))
            .with("B", FakePlatform::new("B")),
        Policy::deny(vec![]),
    ));
    let (t, e) = tool(
        &mut d,
        "run_steps",
        json!({"steps": [{"tool": "quit_app", "app": "A"}, {"tool": "press", "app": "B", "id": "0.0"}], "return_state": true}),
    );
    assert!(!e && t.contains("Application \"B\""), "{t}");
}

#[test]
fn quit_app_is_offered_in_run_steps_and_listed_with_its_hints() {
    let b = backend();
    let list = b.tool_list();
    let tools = list.as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(
        names.contains(&"zoom") && names.contains(&"quit_app"),
        "{names:?}"
    );
    let steps = tools.iter().find(|t| t["name"] == "run_steps").unwrap();
    assert!(
        steps["inputSchema"]["properties"]["steps"]["items"]["properties"]["tool"]["enum"]
            .as_array()
            .unwrap()
            .contains(&json!("quit_app"))
    );
    let q = tools.iter().find(|t| t["name"] == "quit_app").unwrap();
    assert_eq!(
        (
            q["annotations"]["readOnlyHint"].as_bool(),
            q["annotations"]["destructiveHint"].as_bool()
        ),
        (Some(false), Some(true))
    );
    let z = tools.iter().find(|t| t["name"] == "zoom").unwrap();
    assert_eq!(
        (
            z["annotations"]["readOnlyHint"].as_bool(),
            z["inputSchema"]["required"].clone()
        ),
        (Some(true), json!(["app", "x", "y", "w", "h"]))
    );
    assert!(
        !q["description"].as_str().unwrap().contains("force: true")
            && q["inputSchema"]["properties"].get("force").is_none(),
        "there is no force"
    );
}

// ---------------------------------------------------------------- list_apps

#[test]
fn list_apps_gives_the_exact_name_first_and_adds_what_is_known_after_it() {
    let info = AppInfo::named("TextEdit")
        .with_bundle_id("com.apple.TextEdit")
        .with_pid(412)
        .with_windows(2);
    let mut b = Local(Engine::new(
        FakePlatform::new("TextEdit").with_info(info),
        Policy::deny(vec![]),
    ));
    let (t, e) = tool(&mut b, "list_apps", json!({}));
    assert!(
        !e && t == "TextEdit  (com.apple.TextEdit, pid 412, 2 windows)",
        "{t}"
    );
    // a backend that knows only names gives them as before
    assert_eq!(tool(&mut backend(), "list_apps", json!({})).0, "TextEdit");
}

fn two_textedits() -> Local<FakePlatform> {
    Local(Engine::new(
        FakePlatform::new("TextEdit")
            .with_info(AppInfo::named("TextEdit").with_bundle_id("com.apple.TextEdit").with_windows(1))
            .with_instances(&[412, 901])
            .with_front_instance(901),
        Policy::deny(vec![]),
    ))
}

#[test]
fn list_apps_says_which_app_is_in_front_and_gives_each_instance_its_own_line_and_name() {
    let mut b = two_textedits();
    let (t, e) = tool(&mut b, "list_apps", json!({}));
    assert!(!e, "{t}");
    assert_eq!(
        t,
        "TextEdit#412  (com.apple.TextEdit, pid 412, instance 1, 1 window)\nTextEdit#901  (com.apple.TextEdit, pid 901, instance 2, 1 window, frontmost)",
        "the name on each line is the one that reaches that process"
    );
    // a sole instance in front: the same line as before plus the flag
    let mut b = Local(Engine::new(
        FakePlatform::new("TextEdit").with_info(AppInfo::named("TextEdit").with_pid(412).with_frontmost(true)),
        Policy::deny(vec![]),
    ));
    assert_eq!(tool(&mut b, "list_apps", json!({})).0, "TextEdit  (pid 412, frontmost)");
}

#[test]
fn a_name_for_two_running_instances_is_an_error_that_lists_the_pids_in_every_tool_that_takes_app() {
    let mut b = two_textedits();
    for (name, args) in [
        ("read_tree", json!({"app": "TextEdit"})),
        ("screenshot", json!({"app": "TextEdit"})),
        ("activate_app", json!({"app": "TextEdit"})),
        ("zoom", json!({"app": "TextEdit", "x": 0, "y": 0, "w": 10, "h": 10})),
        ("list_windows", json!({"app": "TextEdit"})),
        ("press", json!({"app": "TextEdit", "id": "0.0"})),
        ("type_text", json!({"app": "TextEdit", "text": "x"})),
        ("quit_app", json!({"app": "TextEdit"})),
    ] {
        let (t, e) = tool(&mut b, name, args);
        assert!(e, "{name}: {t}");
        assert!(t.contains("ambiguous_app") && t.contains("412") && t.contains("901") && t.contains("TextEdit#412"), "{name}: {t}");
    }
    // a run of steps stops at it and says which
    let (t, e) = tool(&mut b, "run_steps", json!({"steps": [{"tool": "activate_app", "app": "TextEdit"}]}));
    assert!(e && t.contains("901"), "{t}");
    assert!(!b.0.platform.has_quit(), "nothing was quit");
}

#[test]
fn naming_the_instance_by_its_pid_reaches_it_and_a_stale_pid_reaches_nothing() {
    let mut b = two_textedits();
    let (t, e) = tool(&mut b, "read_tree", json!({"app": "TextEdit#901"}));
    assert!(!e, "{t}");
    assert!(!tool(&mut b, "screenshot", json!({"app": "TextEdit#412"})).1);
    let (t, e) = tool(&mut b, "read_tree", json!({"app": "TextEdit#7"}));
    assert!(e && t.contains("not_found"), "{t}");
}

#[test]
fn a_policy_that_denies_the_app_denies_every_instance_of_it() {
    let mut b = Local(Engine::new(
        FakePlatform::new("TextEdit").with_instances(&[412, 901]),
        Policy::deny(vec!["TextEdit".into()]),
    ));
    for app in ["TextEdit", "TextEdit#412", "TextEdit#1"] {
        let (t, e) = tool(&mut b, "read_tree", json!({"app": app}));
        assert!(e && t.contains("policy_blocked"), "{app}: {t}");
    }
    assert_eq!(tool(&mut b, "list_apps", json!({})).0, "no apps are available to this session", "none is offered");
}

#[test]
fn a_hostile_bundle_id_is_left_out_and_a_hostile_name_stays_on_one_line() {
    // (a name with a line break in it is already refused by the policy and never listed; the bundle id is what an app
    // writes in its own Info.plist, so it is judged here)
    let name = "Evil (com.apple.finder, pid 1)";
    let info = AppInfo::named(name)
        .with_bundle_id("com.x (pid 1)")
        .with_pid(5)
        .with_windows(1);
    let mut b = Local(Engine::new(
        FakePlatform::new(name).with_info(info),
        Policy::deny(vec![]),
    ));
    let (t, _) = tool(&mut b, "list_apps", json!({}));
    assert_eq!(t.lines().count(), 1, "{t:?}");
    assert!(
        t.starts_with(name) && t.ends_with("  (pid 5, 1 window)") && !t.contains("com.x"),
        "the odd bundle id is left out: {t}"
    );
}
