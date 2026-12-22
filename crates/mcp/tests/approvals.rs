//! Approvals (R4.2) through the tools a model calls: every way to act reaches the same ask gate
//! (a single action, `run_steps`, `dry_run`, `expect`, `return_state`, `type_secret`, the clipboard), what the model
//! is told, and the retry with an `approval_id`. Mock backend only.
use deskhand_core::{AskRules, Capability, ClipboardMode, Engine, FakePlatform, Node, Platform, Policy, RiskyMode, Secrets};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};

fn tool<B: deskhand_mcp::Backend>(b: &mut B, name: &str, args: Value) -> (String, bool) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["result"]["isError"].as_bool().unwrap())
}

fn mail() -> Node {
    let mut t = Node::new("", "AXApplication").with_title("Mail").with_children(vec![Node::new("", "AXWindow").with_title("Draft").with_children(vec![
        Node::new("", "AXButton").with_title("Send"),
        Node::new("", "AXButton").with_title("Save"),
        Node::new("", "AXTextArea").with_title("Body").with_value(""),
    ])]);
    t.assign_ids();
    t
}

fn body(b: &Local<FakePlatform>) -> String {
    deskhand_core::Platform::tree(&b.0.platform, "Mail").unwrap().find_by_id("0.2").unwrap().value.clone().unwrap_or_default()
}

fn asking(rules: AskRules) -> Local<FakePlatform> {
    let p = FakePlatform::with_tree("Mail", mail());
    p.set_focus("AXSecureTextField", true);
    let secrets = Secrets::memory(vec![("vault".into(), vec!["Mail".into()])], vec![("vault".into(), "vault-fixture-value-1".into())]);
    Local(Engine::new(p, Policy::deny(vec![]).with_ask(rules)).with_approver(true).with_secrets(secrets).with_clipboard(ClipboardMode::ReadWrite))
}
fn ask_mail() -> Local<FakePlatform> { asking(AskRules { apps: vec!["Mail".into()], ..Default::default() }) }

fn id_in(text: &str) -> String {
    let at = text.find("ap-").unwrap_or_else(|| panic!("no approval id in {text}"));
    text[at..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

fn approve(b: &mut Local<FakePlatform>, id: &str) { b.0.decide_approval(id, true, "approver-1").unwrap(); }

#[test]
fn an_action_that_needs_approval_says_so_plainly_and_runs_after_it_is_given() {
    let mut b = ask_mail();
    let (t, e) = tool(&mut b, "append_text", json!({"app": "Mail", "id": "0.2", "text": "Dear Alex"}));
    assert!(e && t.starts_with("error: approval_required:"), "{t}");
    assert!(t.contains("Nothing was done") && t.contains("a person must grant it") && t.contains("repeat") && t.contains("look for another way"), "{t}");
    // an agent with a shell must not be handed the command that approves its own request
    assert!(!t.to_lowercase().contains("deskhand approvals") && !t.contains("--daemon") && !t.contains("approvals approve"), "{t}");
    assert_eq!(body(&b), "");
    let id = id_in(&t);
    approve(&mut b, &id);
    let (t, e) = tool(&mut b, "append_text", json!({"app": "Mail", "id": "0.2", "text": "Dear Alex"}));
    assert!(!e, "{t}");
    assert_eq!(body(&b), "Dear Alex");
    // asking again is asking again
    let (t, e) = tool(&mut b, "append_text", json!({"app": "Mail", "id": "0.2", "text": "Dear Alex"}));
    assert!(e && t.starts_with("error: approval_required:"), "{t}");
}

#[test]
fn the_model_can_retry_naming_the_approval_and_a_wrong_one_is_refused_for_good() {
    let mut b = ask_mail();
    let (t, _) = tool(&mut b, "press", json!({"app": "Mail", "id": "0.1"}));
    let id = id_in(&t);
    approve(&mut b, &id);
    // another action with that id: refused, and it says why in words a model can act on
    let (t, e) = tool(&mut b, "press", json!({"app": "Mail", "id": "0.0", "approval_id": id}));
    assert!(e && t.starts_with("error: approval_denied:") && t.contains("different action") && t.contains("not retry"), "{t}");
    let (t, e) = tool(&mut b, "press", json!({"app": "Mail", "id": "0.1", "approval_id": id}));
    assert!(!e, "{t}");
    // the id was for one use: it is not left behind on the next call
    let (t, e) = tool(&mut b, "press", json!({"app": "Mail", "id": "0.1"}));
    assert!(e && t.starts_with("error: approval_required:"), "{t}");
    // an id that is not a string is not an id
    let (_, e) = tool(&mut b, "press", json!({"app": "Mail", "id": "0.1", "approval_id": 5}));
    assert!(e);
}

#[test]
fn a_denial_is_a_clear_refusal() {
    let mut b = ask_mail();
    let (t, _) = tool(&mut b, "press", json!({"app": "Mail", "id": "0.1"}));
    let id = id_in(&t);
    b.0.decide_approval(&id, false, "approver-1").unwrap();
    let (t, e) = tool(&mut b, "press", json!({"app": "Mail", "id": "0.1"}));
    assert!(e && t.starts_with("error: approval_denied:") && t.contains("Do not retry") && t.contains("denied"), "{t}");
}

#[test]
fn run_steps_holds_at_the_step_that_asks_and_says_how_to_go_on() {
    let mut b = asking(AskRules { actions: vec!["press".into()], ..Default::default() });
    let steps = json!([
        {"tool": "append_text", "id": "0.2", "text": "Dear Alex"},
        {"tool": "press", "id": "0.1"},
        {"tool": "append_text", "id": "0.2", "text": " never written"},
    ]);
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "Mail", "steps": steps}));
    assert!(e && t.contains("2. press: FAILED") && t.contains("approval_required") && t.contains("stopped at step 2 of 3"), "{t}");
    assert!(t.contains("the 1 step(s) before it ran") && t.contains("from step 2"), "tells it to continue from the step, not repeat the batch: {t}");
    assert_eq!(body(&b), "Dear Alex", "step 1 ran, step 3 did not");
    approve(&mut b, &id_in(&t));
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "Mail", "steps": [{"tool": "press", "id": "0.1"}, {"tool": "append_text", "id": "0.2", "text": "!"}]}));
    assert!(!e, "{t}");
    assert_eq!(body(&b), "Dear Alex!");
}

#[test]
fn a_dry_run_says_it_would_ask_for_a_single_action_and_for_a_batch_and_parks_nothing() {
    let mut b = ask_mail();
    let (t, e) = tool(&mut b, "append_text", json!({"app": "Mail", "id": "0.2", "text": "hello", "dry_run": true}));
    assert!(!e && t.contains("would ask the person for approval") && t.contains("the policy asks about Mail"), "{t}");
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "Mail", "dry_run": true, "steps": [
        {"tool": "append_text", "id": "0.2", "text": "hello"}, {"tool": "press", "id": "0.1"},
    ]}));
    assert!(!e, "{t}");
    assert!(t.contains("1. append_text: would ask the person for approval") && t.contains("0 of 2 steps would run as asked") && t.contains("2 would ask the person"), "{t}");
    assert!(b.0.approvals_list(None, true).is_empty(), "nothing was parked");
    assert_eq!((b.0.metrics.approvals_requested, b.0.metrics.actions, body(&b).as_str()), (0, 0, ""));
}

#[test]
fn expect_and_return_state_cannot_be_used_to_get_around_the_gate() {
    let mut b = ask_mail();
    for args in [
        json!({"app": "Mail", "id": "0.2", "text": "x", "return_state": true}),
        json!({"app": "Mail", "id": "0.2", "text": "x", "expect": {"value_contains": {"text": "x"}}}),
        json!({"app": "Mail", "id": "0.2", "text": "x", "return_state": true, "state_mode": "delta", "settle_ms": 50}),
    ] {
        let (t, e) = tool(&mut b, "append_text", args.clone());
        assert!(e && t.starts_with("error: approval_required:"), "{args}: {t}");
    }
    assert_eq!(body(&b), "", "nothing ran, and no state was returned");
    let (t, e) = tool(&mut b, "type_text", json!({"app": "Mail", "text": "x", "expect": {"element_exists": {"role": "AXButton"}}}));
    assert!(e && t.starts_with("error: approval_required:"), "{t}");
}

#[test]
fn a_secret_the_clipboard_and_the_risky_gate_all_ask() {
    let mut b = ask_mail();
    let (t, e) = tool(&mut b, "type_secret", json!({"app": "Mail", "name": "vault"}));
    assert!(e && t.starts_with("error: approval_required:") && t.contains("\"vault\"") && !t.contains("fixture-value"), "{t}");
    assert_eq!(b.0.secret_loads(), 0);
    let mut b = asking(AskRules { actions: vec!["clipboard_write".into()], ..Default::default() });
    let (t, e) = tool(&mut b, "clipboard_write", json!({"text": "plan"}));
    assert!(e && t.starts_with("error: approval_required:"), "{t}");
    assert_eq!(b.0.platform.capability(&Capability::ClipboardRead).ok(), Some(deskhand_core::CapResult::Text { text: String::new() }));
    // --risky ask: Send asks, Save does not
    let mut b = Local(Engine::new(FakePlatform::with_tree("Mail", mail()), Policy::deny(vec![])).with_approver(true).with_risky(RiskyMode::Ask));
    assert!(!tool(&mut b, "press", json!({"app": "Mail", "id": "0.1"})).1);
    let (t, e) = tool(&mut b, "press", json!({"app": "Mail", "id": "0.0"}));
    assert!(e && t.starts_with("error: approval_required:") && t.contains("Send"), "{t}");
}

#[test]
fn with_nobody_connected_the_model_is_told_there_is_nobody_to_ask() {
    let mut b = Local(Engine::new(FakePlatform::with_tree("Mail", mail()), Policy::deny(vec![]).with_ask(AskRules { apps: vec!["Mail".into()], ..Default::default() })));
    let (t, e) = tool(&mut b, "press", json!({"app": "Mail", "id": "0.1"}));
    assert!(e && t.starts_with("error: approval_denied:") && t.contains("nobody is connected") && t.contains("not retry"), "{t}");
}

#[test]
fn no_tool_result_hands_the_model_a_command_that_approves() {
    let mut b = ask_mail();
    let mut seen = vec![];
    seen.push(tool(&mut b, "press", json!({"app": "Mail", "id": "0.1"})).0);
    seen.push(tool(&mut b, "press", json!({"app": "Mail", "id": "0.1", "dry_run": true})).0);
    seen.push(tool(&mut b, "run_steps", json!({"app": "Mail", "steps": [{"tool": "press", "id": "0.1"}]})).0);
    let id = id_in(&seen[0]);
    b.0.decide_approval(&id, false, "approver-1").unwrap();
    seen.push(tool(&mut b, "press", json!({"app": "Mail", "id": "0.1"})).0);
    seen.push(tool(&mut b, "press", json!({"app": "Mail", "id": "0.1", "approval_id": "ap-77-000000"})).0);
    let mut lone = Local(Engine::new(FakePlatform::with_tree("Mail", mail()), Policy::deny(vec![]).with_ask(AskRules { apps: vec!["Mail".into()], ..Default::default() })));
    seen.push(tool(&mut lone, "press", json!({"app": "Mail", "id": "0.1"})).0);
    seen.push(tool(&mut lone, "press", json!({"app": "Mail", "id": "0.1", "dry_run": true})).0);
    for t in seen {
        let l = t.to_lowercase();
        assert!(!l.contains("deskhand approvals") && !l.contains("approvals approve") && !l.contains("--watch") && !l.contains("--daemon"), "{t}");
    }
}

#[test]
fn quit_app_and_zoom_are_held_by_ask_rules_and_say_what_they_would_do() {
    let mut b = asking(AskRules { actions: vec!["quit_app".into(), "zoom".into()], ..Default::default() });
    let (t, e) = tool(&mut b, "quit_app", json!({"app": "Mail"}));
    assert!(e && t.starts_with("error: approval_required:") && t.contains("ask Mail to quit") && t.contains("unsaved work"), "{t}");
    assert!(!b.0.platform.has_quit());
    let (t, e) = tool(&mut b, "quit_app", json!({"app": "Mail", "dry_run": true}));
    assert!(!e && t.contains("would ask the person for approval"), "{t}");
    // inside run_steps it holds at the step like any other
    let (t, e) = tool(&mut b, "run_steps", json!({"app": "Mail", "steps": [{"tool": "quit_app"}]}));
    assert!(e && t.contains("1. quit_app: FAILED") && t.contains("approval_required"), "{t}");
    let (t, e) = tool(&mut b, "zoom", json!({"app": "Mail", "x": 0, "y": 0, "w": 40, "h": 40}));
    assert!(e && t.starts_with("error: approval_required:") && t.contains("close-up picture"), "{t}");
    approve(&mut b, &id_in(&t));
    let (t, _) = tool(&mut b, "zoom", json!({"app": "Mail", "x": 0, "y": 0, "w": 40, "h": 40}));
    assert!(!t.starts_with("error: approval_required"), "{t}");
}

#[test]
fn browser_press_key_with_an_id_is_refused_whole_when_a_rule_asks_about_either_of_its_two_actions() {
    for kind in ["press_key", "perform"] {
        let mut b = asking(AskRules { actions: vec![kind.into()], ..Default::default() });
        let (t, e) = tool(&mut b, "browser_press_key", json!({"app": "Mail", "id": "0.2", "key": "Enter"}));
        assert!(e && t.contains("two actions") && t.contains("neither was done"), "{kind}: {t}");
        assert_eq!(b.0.metrics.actions, 0, "{kind}: the focus did not run on its own");
        assert!(b.0.approvals_list(None, true).is_empty(), "{kind}: nothing was parked");
    }
    // with no rule about either it is the two actions it always was
    let mut b = asking(AskRules { actions: vec!["type_text".into()], ..Default::default() });
    let (t, e) = tool(&mut b, "browser_press_key", json!({"app": "Mail", "id": "0.2", "key": "Enter"}));
    assert!(!t.contains("two actions"), "{t}");
    let _ = e;
    assert_eq!(b.0.metrics.actions, 2);
}

fn player() -> Node {
    let mut t = Node::new("", "AXApplication").with_title("Player").with_children(vec![
        Node::new("", "AXButton").with_title("Play"),
        Node::new("", "AXButton").with_title("Mute"),
        Node::new("", "AXSlider").with_title("Volume").with_value("70"),
        Node::new("", "AXStaticText").with_title("1:05 / 3:30"),
    ]);
    t.assign_ids();
    t
}

fn pending(b: &mut Local<FakePlatform>) -> usize { b.0.approvals_list(None, true).len() }

#[test]
fn media_control_keeps_the_approval_id_for_its_inner_press() {
    let mut b = Local(Engine::new(FakePlatform::with_tree("Player", player()), Policy::deny(vec![]).with_ask(AskRules { actions: vec!["press".into()], ..Default::default() })).with_approver(true));
    let (t, e) = tool(&mut b, "media_control", json!({"app": "Player", "action": "play"}));
    assert!(e && t.starts_with("error: approval_required:"), "{t}");
    let id = id_in(&t);
    assert_eq!(pending(&mut b), 1);
    approve(&mut b, &id);
    // the SAME call again, naming the approval: the press inside it is the approved one, so nothing new is asked
    let (t, _) = tool(&mut b, "media_control", json!({"app": "Player", "action": "play", "approval_id": id}));
    assert!(!t.contains("approval_required"), "{t}");
    assert_eq!(pending(&mut b), 1, "no new approval was parked: {t}");
    // the id really reaches the inner press: one asked about another control cannot be used for this one
    let (t, _) = tool(&mut b, "media_control", json!({"app": "Player", "action": "mute"}));
    let other = id_in(&t);
    approve(&mut b, &other);
    let (t, e) = tool(&mut b, "media_control", json!({"app": "Player", "action": "play", "approval_id": other}));
    assert!(e && t.starts_with("error: approval_denied:") && t.contains("different action"), "{t}");
}

#[test]
fn scroll_by_id_keeps_the_approval_id_for_the_scroll_bar_route() {
    let mut b = asking(AskRules { actions: vec!["scroll".into()], ..Default::default() });
    let call = json!({"app": "Mail", "id": "0.2", "dy": 3, "unit": "lines"});
    let (t, e) = tool(&mut b, "scroll", call.clone());
    assert!(e && t.starts_with("error: approval_required:"), "{t}");
    let id = id_in(&t);
    assert_eq!(pending(&mut b), 1);
    approve(&mut b, &id);
    let mut retry = call;
    retry["approval_id"] = json!(id);
    let (t, e) = tool(&mut b, "scroll", retry);
    assert!(!e && t.contains("scroll bars"), "{t}");
    assert_eq!(pending(&mut b), 1, "no new approval was parked: {t}");
    // the id really reaches the nested perform: one asked about another scroll cannot be used for this one
    let (t, _) = tool(&mut b, "scroll", json!({"app": "Mail", "id": "0.2", "dy": 5, "unit": "lines"}));
    let other = id_in(&t);
    approve(&mut b, &other);
    let (t, e) = tool(&mut b, "scroll", json!({"app": "Mail", "id": "0.2", "dy": 3, "unit": "lines", "approval_id": other}));
    assert!(e && t.starts_with("error: approval_denied:") && t.contains("different action"), "{t}");
}
