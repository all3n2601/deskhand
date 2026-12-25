//! The capability matrix (R4.1) through the engine and the hub, on the fake platform: every capability denied, asked about and
//! allowed where the engine judges it, the foreground capability against `--foreground`, and a policy reload (swap, invalid
//! file, waiting requests withdrawn, the audit line). The matrix itself and its precedence pairs are tested in `caps` and
//! `policy`.
//!
//! Mutation checks (each was made by hand and these tests failed; see the PR): drop `refuse_denied_caps` from `read_begin`,
//! from `act_decide`, from `capability_decide`; drop `capability_ask_why` from the act gate; make `fg_rule` return the flag
//! alone; make `recheck_approvals` withdraw nothing; take the screenshot verdict out of `pixels_for`, or call it ungated from the
//! plan prefetch, the act prefetch or the read ticket (each caught at its own step below).
use crate::*;

fn app_tree() -> FakePlatform {
    let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
        Node::new("", "AXButton").with_title("Send"),
        Node::new("", "AXTextArea").with_title("Log").with_value(""),
    ])]);
    t.assign_ids();
    FakePlatform::with_tree("App", t).on_click_named("Send", "Log", "sent;")
}

fn caps(global: &[(Cap, Decision)], apps: &[(&str, &[(Cap, Decision)])]) -> CapRules {
    let set = |v: &[(Cap, Decision)]| v.iter().fold(CapSet::default(), |s, (c, d)| s.with(*c, *d));
    CapRules { global: set(global), apps: apps.iter().map(|(n, v)| (n.to_string(), set(v))).collect() }
}

fn engine(rules: CapRules) -> Engine<FakePlatform> {
    Engine::new(app_tree(), Policy::deny(vec![]).with_capabilities(rules)).with_clock(Box::new(ManualClock::new(1_000_000))).with_approver(true)
}

fn click() -> Action { Action::Click(ElementId("0.0".into())) }
fn typed() -> Action { Action::TypeText("hi".into()) }
fn shot() -> Capability { Capability::Screenshot { app: "App".into(), max_side: None } }

use Decision::{Allow, Ask, Deny};

#[test]
fn read_denied_refuses_every_read_of_that_app_and_says_which_rule() {
    let mut e = engine(caps(&[], &[("App", &[(Cap::Read, Deny)])]));
    assert_eq!(e.tree("App").unwrap_err(), ErrorCode::PolicyBlocked);
    let d = e.take_detail().unwrap();
    assert!(d.contains("read capability") && d.contains("capabilities.apps[App].read = deny"), "{d}");
    assert_eq!(e.capability(&Capability::MenuList { app: "App".into(), path: vec![] }).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(e.capability(&Capability::Windows { app: "App".into() }).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(e.check_read("App").unwrap_err(), ErrorCode::PolicyBlocked, "a watch is a read");
    assert!(e.metrics.policy_blocks >= 4);
    // reading is all it denies: an action that needs only `act` is not refused by it
    assert!(e.act("App", &click()).is_ok());
    // read allowed (the default): the read goes through
    assert!(engine(CapRules::default()).tree("App").is_ok());
}

#[test]
fn act_and_input_are_separate_and_each_refuses_only_its_own_actions() {
    let mut e = engine(caps(&[(Cap::Act, Deny)], &[]));
    assert_eq!(e.act("App", &click()).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(e.take_detail().unwrap().contains("act capability"));
    assert_eq!(e.metrics.actions, 0, "refused before it is an action");
    assert_ne!(e.act("App", &typed()).err(), Some(ErrorCode::PolicyBlocked), "typing is input, not act");
    let mut e = engine(caps(&[(Cap::Input, Deny)], &[]));
    for a in [typed(), Action::Key("return".into()), Action::Pointer(Pointer::Click { at: Spot::Point { x: 1, y: 1 }, button: Button::Left, count: 1 })] {
        assert_eq!(e.act("App", &a).unwrap_err(), ErrorCode::PolicyBlocked, "{a:?}");
    }
    assert!(e.act("App", &click()).is_ok(), "a press is act, not input");
    // a dry run says the same as the call would
    let p = e.plan("App", &typed()).unwrap();
    assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("policy_blocked")));
}

#[test]
fn ask_parks_the_action_and_a_per_app_allow_replaces_a_global_ask() {
    let mut e = engine(caps(&[(Cap::Input, Ask)], &[("Other", &[(Cap::Input, Allow)])]));
    assert_eq!(e.act("App", &typed()).unwrap_err(), ErrorCode::ApprovalRequired);
    let d = e.take_detail().unwrap();
    assert!(d.contains("capabilities.input = ask") && d.contains("input capability"), "{d}");
    assert_eq!(e.approvals_list(None, false).len(), 1);
    // a dry run says it would ask (and parks nothing more)
    let p = e.plan("App", &typed()).unwrap();
    assert!(p.notes.iter().chain(std::iter::once(&p.summary)).any(|n| n.contains("input")), "{p:?}");
    let mut e = engine(caps(&[(Cap::Input, Ask)], &[("App", &[(Cap::Input, Allow)])]));
    assert_ne!(e.act("App", &typed()).err(), Some(ErrorCode::ApprovalRequired), "specific beats general");
    // with nobody to approve, ask fails closed
    let mut e = engine(caps(&[(Cap::Input, Ask)], &[])).with_approver(false);
    assert_eq!(e.act("App", &typed()).unwrap_err(), ErrorCode::ApprovalDenied);
}

#[test]
fn screenshot_clipboard_and_files_are_judged_on_the_request() {
    let mut e = engine(caps(&[(Cap::Screenshot, Deny)], &[]));
    assert_eq!(e.capability(&shot()).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(e.capability(&Capability::Ocr { app: "App".into() }).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(e.tree("App").is_ok(), "a picture is not a read of the tree");
    let mut e = engine(caps(&[(Cap::Screenshot, Ask)], &[]));
    assert_eq!(e.capability(&shot()).unwrap_err(), ErrorCode::ApprovalRequired, "a screenshot can be asked about");
    // the clipboard: the capability and --clipboard both apply, the stricter wins
    let mut e = engine(caps(&[(Cap::Clipboard, Deny)], &[])).with_clipboard(ClipboardMode::ReadWrite);
    assert_eq!(e.capability(&Capability::ClipboardRead).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(e.take_detail().unwrap().contains("clipboard capability"));
    let mut e = engine(caps(&[(Cap::Clipboard, Allow)], &[]));
    assert_eq!(e.capability(&Capability::ClipboardRead).unwrap_err(), ErrorCode::PolicyBlocked, "a capability allow never turns --clipboard on");
    let mut e = engine(caps(&[(Cap::Clipboard, Ask)], &[])).with_clipboard(ClipboardMode::ReadWrite);
    assert_eq!(e.capability(&Capability::ClipboardWrite { text: "x".into() }).unwrap_err(), ErrorCode::ApprovalRequired);
    // a per-app clipboard entry is refused when the file loads (`caps::tests`); built by hand it still does not reach the clipboard
    let mut e = engine(caps(&[(Cap::Clipboard, Deny)], &[("App", &[(Cap::Clipboard, Allow)])])).with_clipboard(ClipboardMode::ReadWrite);
    assert_eq!(e.capability(&Capability::ClipboardRead).unwrap_err(), ErrorCode::PolicyBlocked);
    // files: the picker of an app
    let mut e = engine(caps(&[], &[("App", &[(Cap::Files, Deny)])]));
    assert_eq!(e.capability(&Capability::FilePickerState { app: "App".into(), window: None }).unwrap_err(), ErrorCode::PolicyBlocked);
    assert!(e.take_detail().unwrap().contains("files capability"));
}

const FG: &str = "TextEdit";

fn front_engine(rule: ForegroundRule, rules: CapRules) -> Engine<FakePlatform> {
    let mut p = FakePlatform::new(FG);
    p.enforce_front = true;
    Engine::new(p, Policy::deny(vec![]).with_capabilities(rules)).with_foreground(rule).with_clock(Box::new(ManualClock::new(1_000_000))).with_approver(true)
}

fn click_at() -> Action { Action::Pointer(Pointer::Click { at: Spot::Point { x: 10, y: 20 }, button: Button::Left, count: 1 }) }

#[test]
fn the_foreground_capability_is_the_stricter_of_it_and_the_foreground_rule() {
    // --foreground allow, foreground denied for this app: nothing is brought forward (as block)
    let mut e = front_engine(ForegroundRule::Allow, caps(&[], &[(FG, &[(Cap::Foreground, Deny)])]));
    assert_eq!(e.act(FG, &click_at()).unwrap_err(), ErrorCode::ForegroundRequired);
    assert!(e.platform.sent.borrow().is_empty(), "nothing went out: {:?}", e.platform.sent.borrow());
    assert_eq!(e.platform.frontmost().as_deref(), Some("Terminal"));
    // and activate_app, which is act + foreground, is refused by the policy
    assert_eq!(e.act(FG, &Action::Activate).unwrap_err(), ErrorCode::PolicyBlocked);
    // --foreground allow, foreground asked about: the bring-forward waits for a person
    let mut e = front_engine(ForegroundRule::Allow, caps(&[(Cap::Foreground, Ask)], &[]));
    assert_eq!(e.act(FG, &click_at()).unwrap_err(), ErrorCode::ApprovalRequired);
    let d = e.take_detail().unwrap();
    assert!(d.contains("foreground capability"), "{d}");
    assert_eq!(e.act(FG, &Action::Activate).unwrap_err(), ErrorCode::ApprovalRequired);
    // --foreground block, foreground allowed: allow never widens the rule
    let mut e = front_engine(ForegroundRule::Block, caps(&[(Cap::Foreground, Allow)], &[]));
    assert_eq!(e.act(FG, &click_at()).unwrap_err(), ErrorCode::ForegroundRequired);
    // --foreground allow, foreground allowed: as before the matrix existed
    let mut e = front_engine(ForegroundRule::Allow, caps(&[(Cap::Foreground, Allow)], &[]));
    assert!(e.act(FG, &click_at()).is_ok());
}

#[test]
fn a_sessions_own_policy_is_judged_too_and_the_stricter_wins() {
    let mut e = engine(caps(&[(Cap::Input, Ask)], &[]));
    e.set_actor_policy(Some(Policy::deny(vec![]).with_capabilities(caps(&[(Cap::Input, Deny)], &[]))));
    assert_eq!(e.act("App", &typed()).unwrap_err(), ErrorCode::PolicyBlocked, "the session's deny beats the daemon's ask");
    assert!(e.take_detail().unwrap().contains("this session's policy"));
}

// ---------------------------------------------------------------- hot reload

fn eff(file: &str) -> Effective { PolicyFlags::default().with_file(Some(PolicyFile::parse(file).unwrap())).unwrap() }

#[test]
fn a_reload_swaps_the_policy_whole_and_an_invalid_one_blocks_everything() {
    let mut e = engine(CapRules::default());
    assert!(e.tree("App").is_ok());
    e.apply_policy(Some(&eff(r#"{"deny":["App"]}"#)), "v2".into());
    assert_eq!(e.tree("App").unwrap_err(), ErrorCode::PolicyBlocked, "the new deny holds at once");
    e.apply_policy(Some(&eff(r#"{"version":2,"capabilities":{"screenshot":"deny"}}"#)), "v3".into());
    assert!(e.tree("App").is_ok(), "the old deny is gone: the file replaced it whole");
    assert_eq!(e.capability(&shot()).unwrap_err(), ErrorCode::PolicyBlocked);
    // an invalid file: broken, every app and capability blocked, and doctor says so
    e.apply_policy(None, "policy file p sha256:ab is not valid (x)".into());
    assert_eq!(e.tree("App").unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(e.act("App", &click()).unwrap_err(), ErrorCode::PolicyBlocked);
    let d = e.diagnostics_now();
    let c = d.iter().find(|c| c.name == "policy").expect("a policy check");
    assert!(!c.ok && c.detail.contains("not valid") && c.detail.contains("blocked"), "{c:?}");
    // fixed: back to work
    e.apply_policy(Some(&eff("{}")), "ok".into());
    assert!(e.tree("App").is_ok());
    assert!(e.diagnostics_now().iter().any(|c| c.name == "policy" && c.ok));
    // the reload carries the rest of the file: risky and foreground
    e.apply_policy(Some(&eff(r#"{"ask":{"risky":true},"foreground":"ask"}"#)), "ok".into());
    assert_eq!((e.risky_mode(), e.foreground_rule()), (RiskyMode::Ask, ForegroundRule::Ask));
}

#[test]
fn waiting_requests_are_judged_again_and_only_ever_withdrawn() {
    let mut e = engine(caps(&[(Cap::Input, Ask), (Cap::Screenshot, Ask)], &[]));
    assert_eq!(e.act("App", &typed()).unwrap_err(), ErrorCode::ApprovalRequired);
    assert_eq!(e.capability(&shot()).unwrap_err(), ErrorCode::ApprovalRequired);
    assert_eq!(e.approvals_list(None, false).len(), 2);
    // the new policy no longer asks about anything: nothing is approved by it, both still wait for the person
    assert_eq!(e.apply_policy(Some(&eff("{}")), "n".into()), 0);
    assert_eq!(e.approvals_list(None, false).len(), 2, "a reload never approves");
    // input is now denied: that request is withdrawn, the screenshot still waits
    assert_eq!(e.apply_policy(Some(&eff(r#"{"version":2,"capabilities":{"input":"deny"}}"#)), "n".into()), 1);
    let all = e.approvals_list(None, true);
    let typed_req = all.iter().find(|v| v.summary.contains("type")).unwrap();
    assert_eq!(typed_req.state, ApprovalState::Denied);
    assert!(typed_req.decided_by.as_deref().unwrap().starts_with("policy reload: the policy now denies it"), "{typed_req:?}");
    assert_eq!(e.approvals_list(None, false).len(), 1);
    let ev = e.take_approval_events();
    assert!(ev.iter().any(|x| matches!(x, approvals::ApprovalEvent::Withdrawn(v) if v.id == typed_req.id)), "{ev:?}");
    // the app is now denied: the rest is withdrawn
    assert_eq!(e.apply_policy(Some(&eff(r#"{"deny":["App"]}"#)), "n".into()), 1);
    assert!(e.approvals_list(None, false).is_empty());
    // an approval granted but not used is withdrawn too when the policy turns broken
    let mut e = engine(caps(&[(Cap::Input, Ask)], &[]));
    e.act("App", &typed()).unwrap_err();
    let id = e.take_approval_notice().unwrap().id;
    e.decide_approval(&id, true, "person").unwrap();
    assert_eq!(e.apply_policy(None, "bad".into()), 1);
    assert_eq!(e.approvals_list(None, true).iter().find(|v| v.id == id).unwrap().state, ApprovalState::Denied);
}

#[test]
fn the_hub_writes_every_reload_with_both_hashes_and_every_withdrawal() {
    let log = MemoryLog::new();
    let mut h = Hub::new(engine(caps(&[(Cap::Input, Ask)], &[])), Box::new(ManualClock::new(1_000_000)), Box::new(log.clone()));
    let _who = h.attach_approver("test").unwrap();
    let sid = h.open_session("agent", Policy::deny(vec![])).unwrap();
    h.lease(&sid, "App", None).unwrap();
    assert_eq!(h.act(&sid, "App", &typed()).unwrap_err(), ErrorCode::ApprovalRequired);
    let ok = Reload { path: "/p.json".into(), old_hash: "sha256:aa".into(), new_hash: "sha256:bb".into(), outcome: ReloadOutcome::Applied(eff(r#"{"version":2,"capabilities":{"input":"deny"}}"#)) };
    assert_eq!(h.apply_policy_reload(&ok), 1);
    let bad = Reload { path: "/p.json".into(), old_hash: "sha256:bb".into(), new_hash: "sha256:cc".into(), outcome: ReloadOutcome::Invalid("not json".into()) };
    h.apply_policy_reload(&bad);
    let r = log.records();
    let reloads: Vec<_> = r.iter().filter(|x| x.event == "policy.reload").collect();
    assert_eq!(reloads.len(), 2);
    let d0 = reloads[0].detail.as_deref().unwrap();
    assert!(d0.contains("old=sha256:aa") && d0.contains("new=sha256:bb") && d0.contains("applied") && d0.contains("1 waiting approval(s) withdrawn"), "{d0}");
    assert_eq!(reloads[0].result, "ok");
    let d1 = reloads[1].detail.as_deref().unwrap();
    assert!(d1.contains("old=sha256:bb") && d1.contains("new=sha256:cc") && d1.contains("invalid"), "{d1}");
    assert_eq!(reloads[1].result, "policy_blocked");
    assert!(r.iter().any(|x| x.event == "approval.withdrawn" && x.session == sid), "{r:?}");
    // and the session is now blocked everywhere
    assert_eq!(h.tree(&sid, "App").unwrap_err(), ErrorCode::PolicyBlocked);
}

#[test]
fn a_watch_through_the_hub_is_a_read_and_an_unknown_opener_cannot_pass_a_per_app_rule() {
    // mutation check: put `engine.check` back in `Hub::subscribe` and the watch is let through
    let mut h = Hub::new(engine(caps(&[], &[("App", &[(Cap::Read, Deny)])])), Box::new(ManualClock::new(1)), Box::new(MemoryLog::new()));
    let sid = h.open_session("agent", Policy::deny(vec![])).unwrap();
    let sink: EventSink = std::sync::Arc::new(|_| {});
    assert_eq!(h.subscribe(&sid, "App", sink).err(), Some(ErrorCode::PolicyBlocked));
    // open_resource with no app named and no default opener known: a per-app capability entry names apps, so it is refused
    let dir = std::env::temp_dir().join(format!("deskhand-caps-open-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("notes.txt");
    std::fs::write(&f, "x").unwrap();
    let mut e = engine(caps(&[], &[("Other", &[(Cap::Files, Deny)])]));
    let r = e.capability(&Capability::OpenResource { resource: f.display().to_string(), app: None, activate: false });
    assert_eq!(r.err(), Some(ErrorCode::PolicyBlocked), "{:?}", e.take_detail());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_policy_file_cannot_be_opened_or_chosen_by_the_agent() {
    // mutation check: drop `refuse_protected` from `resolve_open_resource` and the policy file is opened in an editor
    let dir = std::env::temp_dir().join(format!("deskhand-caps-protected-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("policy.json");
    std::fs::write(&f, "{}").unwrap();
    let path = f.display().to_string();
    let mut e = engine(CapRules::default()).with_protected_file(&path);
    let r = e.capability(&Capability::OpenResource { resource: path.clone(), app: Some("App".into()), activate: false });
    assert_eq!(r.err(), Some(ErrorCode::PolicyBlocked));
    assert!(e.take_detail().unwrap().contains("policy file"));
    // through another spelling of the same file too
    let other = format!("{}/./policy.json", dir.display());
    assert_eq!(e.capability(&Capability::OpenResource { resource: other, app: Some("App".into()), activate: false }).err(), Some(ErrorCode::PolicyBlocked));
    #[cfg(any(unix, windows))]
    {
        let link = dir.join("innocent.txt");
        std::fs::hard_link(&f, &link).unwrap();
        assert_eq!(e.capability(&Capability::OpenResource { resource: link.display().to_string(), app: Some("App".into()), activate: false }).err(), Some(ErrorCode::PolicyBlocked), "a hard link is the same file");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A platform whose Open panels and uploads take any file (the platform's own file policy says yes), so only the engine's check stands.
struct AnyFile(FakePlatform);
impl Platform for AnyFile {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.0.tree(app) }
    fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.0.act(app, a) }
    fn judge_file(&self, path: &str) -> Result<String, ErrorCode> { std::fs::canonicalize(path).map(|p| p.display().to_string()).map_err(|_| ErrorCode::NotFound) }
}

/// Audit (D): with `--secrets-file` set, `open_resource` on the secrets file and on the audit log passed every gate, so an agent could
/// open the secret values in an editor and read them back with read_tree. Now the secrets file, the audit log (rotated files and lock
/// too) and the recording folder are refused like the policy file, by open_resource, file_picker_choose and browser_upload_file.
/// Mutation check: drop the `UploadFile` arm from `capability_decide`, or the `SecretsFile` entry from the set, and this fails.
#[test]
fn deskhands_own_files_cannot_be_opened_chosen_or_uploaded_by_the_agent() {
    let dir = scratch("own-files");
    for f in ["vault.json", "audit.jsonl", "audit.jsonl.1", ".audit.jsonl.lock", "notes.txt"] { std::fs::write(dir.join(f), "{}").unwrap(); }
    std::fs::create_dir_all(dir.join("rec")).unwrap();
    std::fs::write(dir.join("rec/s1.jsonl"), "{}").unwrap();
    let p = |f: &str| dir.join(f).display().to_string();
    let mut e = Engine::new(AnyFile(app_tree()), Policy::deny(vec![])).with_clock(Box::new(ManualClock::new(1_000_000))).with_approver(true)
        .with_protected(ProtectedKind::SecretsFile, Some(&p("vault.json")))
        .with_protected(ProtectedKind::AuditLog, Some(&p("audit.jsonl")))
        .with_protected(ProtectedKind::RecordDir, Some(&p("rec")));
    let open = |f: String| Capability::OpenResource { resource: f, app: Some("App".into()), activate: false };
    let pick = |f: String| Capability::FilePickerChoose { app: "App".into(), picker_id: "p1".into(), path: Some(f), timeout_ms: 1_000 };
    let upload = |f: String| Capability::Browser { app: "App".into(), op: BrowserOp::UploadFile { id: "1".into(), paths: vec![p("notes.txt"), f] } };
    for (f, what) in [("vault.json", "secrets file"), ("audit.jsonl", "audit log"), ("audit.jsonl.1", "audit log"), (".audit.jsonl.lock", "audit log"), ("rec/s1.jsonl", "recording folder")] {
        for (tool, req) in [("open_resource", open(p(f))), ("file_picker_choose", pick(p(f))), ("browser_upload_file", upload(p(f)))] {
            assert_eq!(e.capability(&req).err(), Some(ErrorCode::PolicyBlocked), "{tool} {f}");
            let d = e.take_detail().unwrap_or_default();
            assert!(d.starts_with(tool) && d.contains(what), "{tool} {f}: {d}");
            assert!(!d.contains(&dir.display().to_string()), "the refusal names no path: {d}");
        }
    }
    // a protected path that does not exist (a rotation to come, a recording to come) gets the very same answer as one that does: no
    // oracle for which exist (mutation check: put `judge_file` back before `refuse_protected` in `resolve_file_picker` and this fails)
    for (f, what) in [("audit.jsonl.9", "audit log"), ("rec/new.jsonl", "recording folder")] {
        assert!(!dir.join(f).exists());
        for (tool, req) in [("open_resource", open(p(f))), ("file_picker_choose", pick(p(f))), ("browser_upload_file", upload(p(f)))] {
            assert_eq!(e.capability(&req).err(), Some(ErrorCode::PolicyBlocked), "{tool} {f} (missing)");
            let d = e.take_detail().unwrap_or_default();
            assert!(d.starts_with(tool) && d.contains(what), "{tool} {f}: {d}");
        }
    }
    // a hard link made outside the recording folder to a recording in it, and one to the secrets file, on every platform with hard
    // links (#181 caught neither the first anywhere nor the second on Windows)
    #[cfg(any(unix, windows))]
    {
        std::fs::hard_link(dir.join("rec/s1.jsonl"), dir.join("trace-copy.txt")).unwrap();
        std::fs::hard_link(dir.join("vault.json"), dir.join("vault-copy.txt")).unwrap();
        for (f, what) in [("trace-copy.txt", "recording folder"), ("vault-copy.txt", "secrets file")] {
            for (tool, req) in [("open_resource", open(p(f))), ("file_picker_choose", pick(p(f))), ("browser_upload_file", upload(p(f)))] {
                assert_eq!(e.capability(&req).err(), Some(ErrorCode::PolicyBlocked), "{tool} {f} (a hard link)");
                let d = e.take_detail().unwrap_or_default();
                assert!(d.starts_with(tool) && d.contains(what), "{tool} {f}: {d}");
            }
        }
    }
    // an ordinary file is not refused by this check (whatever the fake does with it after)
    for req in [open(p("notes.txt")), pick(p("notes.txt"))] {
        let _ = e.capability(&req);
        assert!(!e.take_detail().unwrap_or_default().contains("which the agent may not open"), "{req:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- explain says what the engine does

/// What the engine answered, as a decision: refused by policy, held for a person, or let through (whatever happened after).
fn verdict<T>(r: Result<T, ErrorCode>) -> Decision {
    match r { Err(ErrorCode::PolicyBlocked) => Deny, Err(ErrorCode::ApprovalRequired) => Ask, _ => Allow }
}

/// The app goes by another name (`Application`) and has its own bundle name (`AppOwn`), so the parity covers name resolution.
fn named_platform() -> FakePlatform { app_tree().with_alias("Application").with_own_name("AppOwn") }

fn grid_engine(policy: &Policy) -> Engine<FakePlatform> {
    Engine::new(named_platform(), policy.clone()).with_clock(Box::new(ManualClock::new(1_000_000))).with_approver(true).with_clipboard(ClipboardMode::ReadWrite)
}

/// One call of a capability on a fresh engine, and the engine's answer.
type Call = Box<dyn Fn(&mut Engine<FakePlatform>) -> Decision>;

/// The strictest answer the engine gives to the calls of one capability, each on a fresh engine.
fn engine_answer(policy: &Policy, cap: Cap, file: &str) -> Decision {
    let app = || "App".to_string();
    let calls: Vec<Call> = match cap {
        Cap::Read => vec![Box::new(|e| verdict(e.tree("App"))), Box::new(move |e| verdict(e.capability(&Capability::MenuList { app: app(), path: vec![] }))), Box::new(move |e| verdict(e.check_read("App")))],
        Cap::Act => vec![Box::new(|e| verdict(e.act("App", &click()))), Box::new(|e| verdict(e.act("App", &Action::SetValue(ElementId("0.1".into()), "x".into()))))],
        Cap::Input => vec![Box::new(|e| verdict(e.act("App", &typed()))), Box::new(|e| verdict(e.act("App", &Action::Key("return".into()))))],
        Cap::Screenshot => vec![Box::new(|e| verdict(e.capability(&shot()))), Box::new(move |e| verdict(e.capability(&Capability::Zoom { app: app(), x: 0.0, y: 0.0, w: 10.0, h: 10.0, max_side: None }))), Box::new(move |e| verdict(e.capability(&Capability::Ocr { app: app() })))],
        Cap::Clipboard => vec![Box::new(|e| verdict(e.capability(&Capability::ClipboardRead))), Box::new(|e| verdict(e.capability(&Capability::ClipboardWrite { text: "x".into() })))],
        Cap::Files => {
            let f = file.to_string();
            vec![Box::new(move |e| verdict(e.capability(&Capability::FilePickerState { app: app(), window: None }))),
                 Box::new(move |e| verdict(e.capability(&Capability::FilePickerChoose { app: app(), picker_id: "p1".into(), path: None, timeout_ms: 1_000 }))),
                 Box::new(move |e| verdict(e.capability(&Capability::OpenResource { resource: f.clone(), app: Some(app()), activate: false })))]
        }
        Cap::Foreground => vec![Box::new(|e| verdict(e.act("App", &Action::Activate)))],
    };
    calls.iter().map(|c| c(&mut grid_engine(policy))).fold(Allow, Decision::stricter)
}

/// What the hub answers to a window lease on the app under `policy` (the session's own policy allows everything).
fn hub_lease_answer(policy: &Policy) -> Decision {
    let e = Engine::new(named_platform().with_windows(vec![FakeWindow::new("Main")]), policy.clone()).with_clock(Box::new(ManualClock::new(1_000_000))).with_approver(true);
    let mut h = Hub::new(e, Box::new(ManualClock::new(1)), Box::new(MemoryLog::new()));
    let sid = h.open_session("grid", Policy::deny(vec![])).unwrap();
    verdict(h.lease_scoped(&sid, "App", Some("0"), None))
}

#[test]
fn explain_gives_the_engines_own_answer_over_a_grid_of_policies() {
    // mutation check: make `Engine::explain` ignore `ask.actions` (or the platform's names) and this grid finds the difference
    let dir = std::env::temp_dir().join(format!("deskhand-caps-grid-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("notes.txt");
    std::fs::write(&file, "x").unwrap();
    let file = file.display().to_string();
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let app_rules: Vec<Policy> = vec![
        Policy::deny(vec![]), Policy::deny(s(&["App"])), Policy::deny(s(&["application"])), Policy::deny(s(&["App#412"])),
        Policy::allow_only(s(&["App"])), Policy::allow_only(s(&["AppOwn"])), Policy::allow_only(s(&["Application"])), Policy::allow_only(s(&["Other"])),
    ];
    let asks: Vec<AskRules> = vec![
        AskRules::default(), AskRules { apps: s(&["App"]), ..Default::default() }, AskRules { apps: s(&["application.app"]), ..Default::default() },
        AskRules { actions: s(&["type_text"]), ..Default::default() }, AskRules { actions: s(&["zoom"]), ..Default::default() },
        AskRules { actions: s(&["clipboard_write"]), ..Default::default() }, AskRules { actions: s(&["file_picker_choose"]), ..Default::default() },
        AskRules { actions: s(&["press"]), ..Default::default() }, AskRules { actions: s(&["activate_app"]), ..Default::default() },
    ];
    let mut matrices = vec![CapRules::default()];
    for c in CAPS { for d in [Allow, Ask, Deny] {
        if c == Cap::Read && d == Ask { continue; }
        matrices.push(caps(&[(c, d)], &[]));
        if c != Cap::Clipboard {
            for who in ["App", "Application", "AppOwn"] { matrices.push(caps(&[], &[(who, &[(c, d)])])); }
            matrices.push(caps(&[(c, Deny)], &[("App", &[(c, d)])]));
        }
    } }
    let mut checked = 0;
    for base in &app_rules { for ask in &asks { for m in &matrices {
        let policy = base.clone().with_ask(ask.clone()).with_capabilities(m.clone());
        for cap in CAPS {
            // an ask on activate_app is foreground's row (the act row's calls have no activation in them)
            if cap == Cap::Act && ask.actions == ["activate_app"] { continue; }
            let e = grid_engine(&policy);
            let said = match cap {
                Cap::Clipboard => e.explain(None, cap).decision,
                // activate_app needs the act capability as well as foreground (its own ask kind is foreground's too)
                Cap::Foreground => e.explain(Some("App"), Cap::Foreground).decision.stricter(e.capability_verdict(Some("App"), Cap::Act).0),
                _ => e.explain(Some("App"), cap).decision,
            };
            let did = engine_answer(&policy, cap, &file);
            assert_eq!(said, did, "{cap}: explain said {said}, the engine did {did}, under {base:?} {ask:?} {m:?}\n{:?}", e.explain(Some("App"), cap).steps);
            // a window lease reads the app's windows (and answers a title), so the hub judges it as a read: on its own, not folded into the
            // strictest answer above, where a lease let through would hide behind the read tools' refusal (audit fix to
            // `lease_window_inner`; mutation check: take `check_lease_read` out of it and this fails)
            if cap == Cap::Read {
                let leased = hub_lease_answer(&policy);
                assert_eq!(said, leased, "a window lease: explain said {said}, the hub did {leased}, under {base:?} {ask:?} {m:?}");
            }
            checked += 1;
        }
    } } }
    assert!(checked > 10_000, "{checked}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn explain_names_the_rule_and_resolves_the_apps_names() {
    let p = Policy::deny(s2(&["Terminal"])).with_ask(AskRules { actions: s2(&["type_text"]), ..Default::default() })
        .with_capabilities(caps(&[(Cap::Input, Ask), (Cap::Screenshot, Deny)], &[("App", &[(Cap::Input, Deny)]), ("Other", &[(Cap::Screenshot, Allow)])]));
    let e = grid_engine(&p);
    let x = e.explain(Some("App"), Cap::Input);
    assert_eq!(x.decision, Deny);
    assert!(x.steps.iter().any(|l| l.contains("capabilities.apps[App].input = deny")), "{:?}", x.steps);
    assert!(x.steps.iter().any(|l| l.contains("type_text")), "the asked kinds are named: {:?}", x.steps);
    assert!(x.steps.last().unwrap().starts_with("result: deny"));
    // the app's own bundle name reaches an allow-list, as the engine lets it
    let own = grid_engine(&Policy::allow_only(s2(&["AppOwn"])));
    assert_eq!(own.explain(Some("App"), Cap::Read).decision, Allow);
    assert!(own.explain(Some("App"), Cap::Read).steps.iter().any(|l| l.contains("on the allow-list (as AppOwn)")));
    assert_eq!(grid_engine(&Policy::broken()).explain(Some("App"), Cap::Read).decision, Deny);
    // a session's own policy counts
    let mut s = grid_engine(&Policy::deny(vec![]));
    s.set_actor_policy(Some(Policy::deny(s2(&["App"]))));
    assert_eq!(s.explain(Some("App"), Cap::Act).decision, Deny);
}

fn s2(v: &[&str]) -> Vec<String> { v.iter().map(|x| x.to_string()).collect() }

#[test]
fn a_per_app_entry_for_one_instance_holds_that_instance_and_a_bare_request_never_another_instance() {
    // mutation check: drop `bare &&` in `CapRules::decide` and App#901 is denied by the entry written for App#412
    for d in [Deny, Ask] {
        let e = engine(caps(&[], &[("App#412", &[(Cap::Input, d)])]));
        assert_eq!(e.capability_verdict(Some("App#412"), Cap::Input).0, d, "the instance it names");
        assert_eq!(e.capability_verdict(Some("App#901"), Cap::Input).0, Allow, "another instance of the same app");
        assert_eq!(e.capability_verdict(Some("App"), Cap::Input).0, d, "the bare name reaches whichever instance runs");
        // the same as the app rules: a deny of App#412 does not reach App#901, and does reach the bare name
        let p = Policy::deny(vec!["App#412".into()]);
        assert!(!e.permits(&p, "App#412") && e.permits(&p, "App#901") && !e.permits(&p, "App"));
    }
    // one spelling per instance: `App#0412` is no instance (a deny of App#412 cannot be dodged by it), so nothing is reached
    let mut e = engine(caps(&[], &[("App#412", &[(Cap::Act, Deny)])]));
    assert!(e.act("App#0412", &click()).is_err());
    // a bare entry holds every instance
    let e = engine(caps(&[], &[("App", &[(Cap::Input, Deny)])]));
    assert_eq!(e.capability_verdict(Some("App#901"), Cap::Input).0, Deny);
}

#[test]
fn a_files_deny_refuses_an_open_before_the_path_is_looked_for_so_it_never_says_whether_it_exists() {
    // mutation check: drop `refuse_open_before_resolving` from `capability_decide` and the missing path says not_found
    let here = std::env::current_dir().unwrap().join("Cargo.toml").display().to_string();
    let missing = std::env::current_dir().unwrap().join("no-such-file-deskhand-r41.txt").display().to_string();
    assert!(std::path::Path::new(&here).exists() && !std::path::Path::new(&missing).exists());
    let open = |r: &str, app: Option<&str>| Capability::OpenResource { resource: r.into(), app: app.map(String::from), activate: false };
    // a per-app deny, the app named
    let mut e = engine(caps(&[], &[("App", &[(Cap::Files, Deny)])]));
    for r in [&here, &missing] { assert_eq!(e.capability(&open(r, Some("App"))).err(), Some(ErrorCode::PolicyBlocked), "{r}"); }
    // and a file chosen in an Open panel (mutation check: drop the files check in `resolve_file_picker`)
    for r in [&here, &missing] {
        let pick = Capability::FilePickerChoose { app: "App".into(), picker_id: "p1".into(), path: Some(r.clone()), timeout_ms: 1_000 };
        assert_eq!(e.capability(&pick).err(), Some(ErrorCode::PolicyBlocked), "{r}");
        assert!(e.take_detail().unwrap_or_default().contains("files capability"), "the capability refused it, not the file: {r}");
    }
    // a global deny, no app named and no per-app entry that could change it
    let mut e = engine(caps(&[(Cap::Files, Deny)], &[]));
    for r in [&here, &missing] { assert_eq!(e.capability(&open(r, None)).err(), Some(ErrorCode::PolicyBlocked), "{r}"); }
    // a global deny with a per-app entry about another capability only: that entry cannot decide `files` for the default app,
    // so the global value refuses up front (mutation check: skip on any per-app entry, as before, and the missing path says
    // not_found)
    let mut e = engine(caps(&[(Cap::Files, Deny)], &[("Mail", &[(Cap::Input, Deny)])]));
    for r in [&here, &missing] { assert_eq!(e.capability(&open(r, None)).err(), Some(ErrorCode::PolicyBlocked), "{r}"); }
    // a per-app `files` entry could decide for the default app, so nothing is refused up front: the path is resolved, and a
    // missing one is then judged as an existing one would be (here: the default app is unknown, so both are refused alike)
    let rules = caps(&[(Cap::Files, Deny)], &[("Mail", &[(Cap::Files, Allow)])]);
    let answer = |r: &str| engine(rules.clone()).capability(&open(r, None)).err();
    assert_eq!(answer(&here), answer(&missing));
    // an app the app rules deny: refused the same way, before the path is looked for
    let mut e = Engine::new(app_tree(), Policy::deny(vec!["App".into()]).with_capabilities(caps(&[(Cap::Read, Allow)], &[]))).with_approver(true);
    for r in [&here, &missing] { assert_eq!(e.capability(&open(r, Some("App"))).err(), Some(ErrorCode::PolicyBlocked), "{r}"); }
    // allowed: a missing path is still not_found
    let mut e = engine(caps(&[(Cap::Files, Allow)], &[]));
    assert_eq!(e.capability(&open(&missing, Some("App"))).err(), Some(ErrorCode::NotFound));
}

#[test]
fn a_launch_under_another_name_is_judged_by_the_capabilities_of_the_name_it_runs_under() {
    // mutation check: drop the capability recheck after a launch and the launch returns Ok
    let mk = |rules: CapRules| Engine::new(FakePlatform::new("Visual Studio Code").with_launch_alias("Code"), Policy::deny(vec![]).with_capabilities(rules)).with_approver(true);
    let mut e = mk(caps(&[], &[("Code", &[(Cap::Act, Deny)])]));
    assert_eq!(e.act("Visual Studio Code", &Action::Launch { activate: false }).unwrap_err(), ErrorCode::PolicyBlocked);
    let d = e.take_detail().unwrap();
    assert!(d.contains("act capability") && d.contains("capabilities.apps[Code].act = deny"), "{d}");
    // asked about by the name it runs under: not left looking approved
    let mut e = mk(caps(&[], &[("Code", &[(Cap::Act, Ask)])]));
    assert_eq!(e.act("Visual Studio Code", &Action::Launch { activate: false }).unwrap_err(), ErrorCode::ApprovalDenied);
    assert!(e.take_detail().unwrap().contains("capabilities.apps[Code].act = ask"));
    // another app's entry: the launch goes through
    let mut e = mk(caps(&[], &[("Mail", &[(Cap::Act, Deny)])]));
    assert!(e.act("Visual Studio Code", &Action::Launch { activate: false }).is_ok());
}

#[test]
fn an_open_that_starts_an_app_under_another_name_is_judged_again_by_that_name() {
    // mutation check: drop the recheck after a successful open_resource in `capability_record` and the open returns Ok
    let here = std::env::current_dir().unwrap().join("Cargo.toml").display().to_string();
    let open = Capability::OpenResource { resource: here, app: Some("Visual Studio Code".into()), activate: false };
    let mk = |rules: CapRules, deny: Vec<String>| Engine::new(FakePlatform::new("Visual Studio Code").with_launch_alias("Code"), Policy::deny(deny).with_capabilities(rules)).with_approver(true);
    let mut e = mk(caps(&[], &[("Code", &[(Cap::Files, Deny)])]), vec![]);
    assert_eq!(e.capability(&open).err(), Some(ErrorCode::PolicyBlocked));
    assert!(e.take_detail().unwrap().contains("capabilities.apps[Code].files = deny"));
    let mut e = mk(CapRules::default(), vec!["Code".into()]);
    assert_eq!(e.capability(&open).err(), Some(ErrorCode::PolicyBlocked), "the app rules too");
    // asked about by the name it runs under (a capability ask, an ask.apps entry): not left looking approved
    let mut e = mk(caps(&[], &[("Code", &[(Cap::Files, Ask)])]), vec![]);
    assert_eq!(e.capability(&open).err(), Some(ErrorCode::ApprovalDenied));
    assert!(e.take_detail().unwrap().contains("capabilities.apps[Code].files = ask"));
    let p = FakePlatform::new("Visual Studio Code").with_launch_alias("Code");
    let mut e = Engine::new(p, Policy::deny(vec![]).with_ask(AskRules { apps: vec!["Code".into()], ..Default::default() })).with_approver(true);
    assert_eq!(e.capability(&open).err(), Some(ErrorCode::ApprovalDenied));
    let mut e = mk(caps(&[], &[("Mail", &[(Cap::Files, Deny)])]), vec![]);
    assert!(e.capability(&open).is_ok());
}

#[test]
fn an_ask_on_files_answers_a_missing_path_as_it_answers_an_existing_one() {
    // mutation check: let `resolve_open_resource`'s not_found through before the ask gate and the missing path says not_found
    let here = std::env::current_dir().unwrap().join("Cargo.toml").display().to_string();
    let missing = std::env::current_dir().unwrap().join("no-such-file-deskhand-r41-ask.txt").display().to_string();
    let open = |r: &str, app: Option<&str>| Capability::OpenResource { resource: r.into(), app: app.map(String::from), activate: false };
    for (rules, app) in [(caps(&[(Cap::Files, Ask)], &[]), Some("App")), (caps(&[], &[("App", &[(Cap::Files, Ask)])]), Some("App"))] {
        for r in [&here, &missing] {
            let mut e = engine(rules.clone());
            assert_eq!(e.capability(&open(r, app)).err(), Some(ErrorCode::ApprovalRequired), "{app:?} {r}");
        }
    }
    // no app named (the fake knows no default app): whatever the answer is, it is the same for both paths
    for rules in [caps(&[(Cap::Files, Ask)], &[]), caps(&[(Cap::Files, Ask)], &[("Mail", &[(Cap::Input, Deny)])]), caps(&[], &[("Mail", &[(Cap::Files, Ask)])])] {
        let answer = |r: &str| engine(rules.clone()).capability(&open(r, None)).err();
        assert_eq!(answer(&here), answer(&missing), "{rules:?}");
    }
    // an ask.actions entry for open_resource: the same
    for r in [&here, &missing] {
        let mut e = Engine::new(app_tree(), Policy::deny(vec![]).with_ask(AskRules { actions: vec!["open_resource".into()], ..Default::default() })).with_approver(true);
        assert_eq!(e.capability(&open(r, Some("App"))).err(), Some(ErrorCode::ApprovalRequired), "{r}");
    }
    // approved, a missing path is then not_found (the person was asked first)
    let mut e = engine(caps(&[(Cap::Files, Ask)], &[]));
    assert_eq!(e.capability(&open(&missing, Some("App"))).err(), Some(ErrorCode::ApprovalRequired));
    let n = e.take_approval_notice().unwrap();
    e.decide_approval(&n.id, true, "approver-1").unwrap();
    assert_eq!(e.capability(&open(&missing, Some("App"))).err(), Some(ErrorCode::NotFound));
}

#[test]
fn the_up_front_refusal_of_an_open_is_per_capability() {
    // mutation check: defer every capability when any of them has a per-app entry and the missing path says not_found
    let here = std::env::current_dir().unwrap().join("Cargo.toml").display().to_string();
    let missing = std::env::current_dir().unwrap().join("no-such-file-deskhand-r41-cap.txt").display().to_string();
    // activate: true needs files and foreground; a per-app foreground entry does not defer the global files deny
    let mut e = engine(caps(&[(Cap::Files, Deny)], &[("App", &[(Cap::Foreground, Allow)])]));
    for r in [&here, &missing] {
        assert_eq!(e.capability(&Capability::OpenResource { resource: r.clone(), app: None, activate: true }).err(), Some(ErrorCode::PolicyBlocked), "{r}");
        let d = e.take_detail().unwrap_or_default();
        assert!(d.contains("files capability") && d.contains("capabilities.files = deny"), "refused by the global files value, up front: {r}: {d}");
    }
}


/// A platform that knows the default app of a kind of file (`.pdf`: Preview) but, like Launch Services, none for the path of a
/// file that is not there.
struct KindOpener(FakePlatform);
impl Platform for KindOpener {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.0.tree(app) }
    fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.0.act(app, a) }
    fn default_opener(&self, argument: &str) -> Option<String> { std::path::Path::new(argument).exists().then(|| "Preview".into()).filter(|_| argument.ends_with(".pdf")) }
    fn default_opener_for_type(&self, argument: &str) -> Option<String> { argument.ends_with(".pdf").then(|| "Preview".into()) }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("deskhand-r41-open-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[cfg(unix)]
#[test]
fn a_missing_path_is_shown_as_the_place_it_would_be_like_an_existing_one() {
    // mutation check: hand a missing path on as written (not `real_place`) and the person sees `link/` for it, `real/` for the other
    let d = scratch("shown");
    std::fs::create_dir_all(d.join("real")).unwrap();
    std::os::unix::fs::symlink(d.join("real"), d.join("link")).unwrap();
    std::fs::write(d.join("real/a.txt"), "x").unwrap();
    let real = std::fs::canonicalize(d.join("real")).unwrap().display().to_string();
    let summary = |file: &str| {
        let mut e = engine(caps(&[(Cap::Files, Ask)], &[]));
        let r = d.join("link").join(file).display().to_string();
        assert_eq!(e.capability(&Capability::OpenResource { resource: r, app: Some("App".into()), activate: false }).err(), Some(ErrorCode::ApprovalRequired));
        e.take_approval_notice().unwrap().summary
    };
    let (there, missing) = (summary("a.txt"), summary("b.txt"));
    assert!(there.contains(&format!("{real}/a.txt")), "{there}");
    assert!(missing.contains(&format!("{real}/b.txt")) && !missing.contains("/link/"), "the missing one too, its folder's link followed: {missing}");
    assert_eq!(there.replace("a.txt", "X"), missing.replace("b.txt", "X"), "both read alike");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_default_app_of_a_missing_file_is_the_default_app_of_its_kind() {
    // mutation check: look the default app up for the path only (no `default_opener_for_type`) and the missing file is refused as
    // "default app not known" while the existing one is asked about
    let d = scratch("kind");
    std::fs::write(d.join("there.pdf"), "x").unwrap();
    let policy = || Policy::deny(vec!["Terminal".into()]).with_capabilities(caps(&[(Cap::Files, Ask)], &[]));
    let answer = |f: &str| Engine::new(KindOpener(app_tree()), policy()).with_approver(true)
        .capability(&Capability::OpenResource { resource: d.join(f).display().to_string(), app: None, activate: false }).err();
    assert_eq!(answer("there.pdf"), Some(ErrorCode::ApprovalRequired));
    assert_eq!(answer("missing.pdf"), Some(ErrorCode::ApprovalRequired));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_missing_path_costs_an_action_token_and_is_held_by_the_budget_like_an_existing_one() {
    // mutation check: answer not_found as soon as the path is resolved (before the budget) and the missing probe is free
    let here = std::env::current_dir().unwrap().join("Cargo.toml").display().to_string();
    let missing = std::env::current_dir().unwrap().join("no-such-file-deskhand-r41-budget.txt").display().to_string();
    for (first, second) in [(&here, &missing), (&missing, &here), (&missing, &missing)] {
        let mut e = Engine::new(app_tree(), Policy::deny(vec![])).with_budgets(Budgets { actions_per_minute: Some(1), ..Budgets::default() }).with_clock(Box::new(ManualClock::new(0)));
        let _ = e.capability(&Capability::OpenResource { resource: first.clone(), app: Some("App".into()), activate: false });
        assert_eq!(e.capability(&Capability::OpenResource { resource: second.clone(), app: Some("App".into()), activate: false }).err(), Some(ErrorCode::RateLimited), "{first} then {second}");
    }
}

#[test]
fn what_a_files_name_says_it_is_is_judged_for_a_missing_path_too() {
    // mutation check: judge the name (a program, a link file, a page) on existing paths only and the missing one says not_found
    let d = scratch("names");
    for f in ["run.command", "go.webloc", "page.html"] {
        std::fs::write(d.join(format!("there-{f}")), "x").unwrap();
        let answer = |name: &str| engine(CapRules::default()).capability(&Capability::OpenResource { resource: d.join(name).display().to_string(), app: None, activate: false }).err();
        let (there, missing) = (answer(&format!("there-{f}")), answer(&format!("missing-{f}")));
        assert_eq!(there, Some(ErrorCode::PolicyBlocked), "{f}");
        assert_eq!(missing, there, "{f}: a missing one is refused for its name as the existing one is");
    }
    let _ = std::fs::remove_dir_all(&d);
}

// ---------------------------------------------------------------- the reads made before the hub lock (R5.5) and the screenshot capability

/// A recogniser that counts how often it runs.
#[derive(Clone, Default)]
struct CountedPixels(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl CountedPixels {
    fn runs(&self) -> usize { self.0.load(std::sync::atomic::Ordering::SeqCst) }
}

impl PixelProvider for CountedPixels {
    fn read(&self, _: &str) -> Result<Vec<Node>, ErrorCode> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(vec![Node::new("", "AXPixelText").with_title("Archive")])
    }
}

fn pixel_click() -> Action { Action::Pointer(Pointer::Click { at: Spot::Element(ElementId("0.0".into())), button: Button::Left, count: 1 }) }

#[test]
fn the_recogniser_never_runs_on_the_read_plan_or_act_path_when_screenshots_are_denied_or_ask() {
    // `pixels_for` is what every read of pixels made before the hub lock goes through (the read's ticket, the plan's and the action's
    // prefetch): with `screenshot` denied or asked about it gives nothing, so the window is never photographed and nothing recognised
    for verdict in [Deny, Ask] {
        let runs = CountedPixels::default();
        let desk = FakeDesktop::new().with("Blank", FakePlatform::with_tree("Blank", Node::new("", "AXApplication")));
        let engine = Engine::new(SharedDesktop::new(desk), Policy::deny(vec![])).with_clock(Box::new(ManualClock::new(1_000_000))).with_pixels(Box::new(runs.clone()));
        let clock = ManualClock::new(1_000_000);
        let hub = std::sync::Mutex::new(Hub::new(engine, Box::new(clock), Box::new(MemoryLog::new())));
        let sid = hub.lock().unwrap().open_session("a", Policy::deny(vec![])).unwrap();
        assert!(hub.lock().unwrap().lease(&sid, "Blank", None).is_ok());
        let read = || read_shared(&hub, &sid, "Blank", false, ReadMode::View, |_| {}, |_, r| r.map(|a| format!("{a:?}")).unwrap_or_default());
        // under no rule the blank app is read from its pixels, which gives the pixel id `0.0`
        assert!(read().contains("Archive"));
        assert_eq!(runs.runs(), 1);
        // the rules now say `screenshot: <verdict>`, set directly: a reload also forgets the pixel ids, and the gate is what is under test
        hub.lock().unwrap().engine_mut().policy = Policy::deny(vec![]).with_capabilities(caps(&[(Cap::Screenshot, verdict)], &[]));
        let plan = plan_shared(&hub, &sid, "Blank", &pixel_click(), |_| {}, |_, r| r.map(|p| p.verdict));
        assert!(!matches!(plan, Ok(crate::plan::Verdict::Would | crate::plan::Verdict::Doubtful)), "{verdict:?}: {plan:?}");
        assert_eq!(runs.runs(), 1, "{verdict:?}: plan");
        let acted = act_shared(&hub, &sid, "Blank", &pixel_click(), |_| {}, |_, r| r);
        assert!(acted.is_err(), "{verdict:?}: {acted:?}");
        assert_eq!(runs.runs(), 1, "{verdict:?}: act");
        assert!(!read().contains("Archive"), "{verdict:?}: read");
        assert_eq!(runs.runs(), 1, "{verdict:?}: read");
    }
}
