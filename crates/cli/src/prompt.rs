//! `deskhand daemon --approver prompt`: the daemon asks the person itself, with a dialog on screen (R4.2).
//!
//! With the default `--approver socket`, any connection that has never opened a session can approve, so a process that
//! can reach the socket (an agent with a shell) can approve its own request. In prompt mode the hub registers this loop as
//! the one approver whose decision counts, and `approvals.decide` from any socket connection is refused. The answer to a
//! dialog comes back on a pipe the daemon made for the child it started, which nothing else writes to.
//!
//! What is and is not protected (docs/trust.md has the whole story): an agent limited to deskhand's tools cannot press the
//! dialog's buttons, because the daemon denies the app that shows it (`osascript`) to every session. An agent with a shell
//! on the same account can still drive that dialog by other means (System Events, a synthetic click): this is a prompt a
//! person answers, not a sandbox.
use deskhand_core::{one_line, ApprovalView, ErrorCode, Hub, Platform};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The apps a prompt dialog is shown by. Every session is denied these while the prompt is on, so deskhand's own tools can
/// neither read the dialog's buttons nor press them.
pub const PROMPT_APPS: [&str; 1] = ["osascript"];

/// The apps that draw or serve the system's authentication sheet: no session may read or press them (the same belt-and-braces
/// as hiding `osascript` in prompt mode; a cancel is the most a click could do, but nothing needs to reach them).
pub const AUTH_APPS: [&str; 5] = ["coreautha", "LocalAuthenticationRemoteService", "LocalAuthenticationUIService", "SecurityAgent", "osascript"];

/// After this many dialogs in a row that could not be shown, the prompt stops being an approver and `ask` refuses at once.
const MAX_FAILURES: u32 = 3;

/// What a person did with a dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Approve,
    Deny,
    /// The dialog's own timer ran out first. Nothing is decided: the request lapses on its own.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    GaveUp,
}

/// Something that shows a request and waits for a person. `Err` means it could not be shown at all.
pub trait Dialog: Send + Sync {
    fn ask(&self, v: &ApprovalView, wait: Duration) -> Result<Answer, String>;
}

/// The words on the dialog: a title, and a body of what would happen, which session asked, why it was asked, and for how long.
/// Everything that came from the app or the agent is already escaped by the engine; one more pass and a cap keep it one
/// readable block.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn dialog_text(v: &ApprovalView, now: u64) -> (String, String) {
    fn cap(s: String, max: usize) -> String {
        if s.chars().count() <= max { s } else { s.chars().take(max).collect::<String>() + "..." }
    }
    let left = v.expires_ms.saturating_sub(now).div_ceil(1000);
    let body = format!(
        "In {}: {}\n\nAsked by session {}\n{}\nThis lapses in {} s. Approving allows that one action, once.",
        cap(one_line(&v.app), 40), cap(one_line(&v.summary), 600), cap(one_line(&v.session), 80), cap(one_line(&v.why), 200), left,
    );
    ("deskhand: approve this action?".into(), body)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// The macOS dialog: `osascript` showing `display dialog`, its text passed as arguments (never spliced into the script).
#[cfg(target_os = "macos")]
pub struct Osascript;

#[cfg(target_os = "macos")]
impl Osascript {
    /// What `osascript` printed or failed with, as an answer. `Deny` is the default button and the Escape key, which
    /// `osascript` reports as a user cancel (-128); anything not recognised is an error, never an approval.
    pub fn interpret(status_ok: bool, stdout: &str, stderr: &str) -> Result<Answer, String> {
        if status_ok {
            return match stdout.trim() {
                "Approve" => Ok(Answer::Approve),
                "Deny" => Ok(Answer::Deny),
                "gave up" => Ok(Answer::GaveUp),
                other => Err(format!("the dialog answered {other:?}")),
            };
        }
        if stderr.contains("(-128)") || stderr.contains("User canceled") { return Ok(Answer::Deny); }
        Err(format!("osascript failed: {}", stderr.trim()))
    }
}

#[cfg(target_os = "macos")]
impl Dialog for Osascript {
    fn ask(&self, v: &ApprovalView, wait: Duration) -> Result<Answer, String> {
        use std::process::{Command, Stdio};
        let (title, body) = dialog_text(v, now_ms());
        let secs = wait.as_secs().max(1);
        let script = [
            "on run argv",
            "set r to display dialog (item 2 of argv) with title (item 1 of argv) buttons {\"Deny\", \"Approve\"} default button \"Deny\" cancel button \"Deny\" with icon caution giving up after ((item 3 of argv) as integer)",
            "if gave up of r then return \"gave up\"",
            "return button returned of r",
            "end run",
        ];
        let mut c = Command::new("/usr/bin/osascript");
        for l in script { c.arg("-e").arg(l); }
        // `--` ends the options: a body that starts with a dash is still text
        let mut child = c.arg("--").arg(&title).arg(&body).arg(secs.to_string())
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        // the dialog gives up by itself after `secs`; this is only for an osascript that hangs
        let deadline = std::time::Instant::now() + wait + Duration::from_secs(5);
        let status = loop {
            match child.try_wait().map_err(|e| e.to_string())? {
                Some(s) => break s,
                None if std::time::Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("the dialog did not finish".into());
                }
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        fn read(r: Option<impl std::io::Read>) -> String { let mut s = String::new(); if let Some(mut r) = r { let _ = r.read_to_string(&mut s); } s }
        let (out, err) = (read(child.stdout.take()), read(child.stderr.take()));
        Self::interpret(status.success(), &out, &err)
    }
}

/// Test dialog for a `--fake` daemon, chosen by `DESKHAND_TEST_DIALOG=approve|deny|fail`. Never reachable on a real desktop.
/// The third field is how long it takes to answer (`DESKHAND_TEST_DIALOG_DELAY_MS`), so a test can act while a dialog is still up.
pub struct Scripted(pub Answer, pub bool, pub Duration);

impl Dialog for Scripted {
    fn ask(&self, _: &ApprovalView, _: Duration) -> Result<Answer, String> {
        std::thread::sleep(self.2);
        if self.1 { Err("scripted failure".into()) } else { Ok(self.0) }
    }
}

/// The dialog this build can show, or why there is none (the daemon then refuses to start: no prompt, no `--approver prompt`).
pub fn native_dialog() -> Result<Arc<dyn Dialog>, String> {
    #[cfg(target_os = "macos")]
    { Ok(Arc::new(Osascript)) }
    #[cfg(not(target_os = "macos"))]
    { Err("--approver prompt shows its dialog with macOS's osascript; there is no dialog for this platform yet. Use --approver socket and `deskhand approvals --watch`".into()) }
}

/// One pass over what is waiting: show each new request, one dialog at a time, and apply what the person said. Returns how
/// many dialogs were shown. A dialog that cannot be shown denies its request (nobody said yes) and, after `MAX_FAILURES` in a
/// row, takes the prompt out as an approver so an `ask` is refused at once instead of waiting for a dialog that never comes.
pub fn step<P: Platform>(hub: &Mutex<Hub<P>>, who: &str, dialog: &dyn Dialog, since: &mut Option<u64>, failures: &mut u32, clock: &dyn Fn() -> u64) -> usize {
    let waiting = match hub.lock().unwrap_or_else(|p| p.into_inner()).approvals_list(who, *since, false) {
        Ok(v) => v,
        Err(_) => return 0,
    };
    let mut shown = 0;
    for v in waiting {
        *since = Some(since.map_or(v.seq, |s| s.max(v.seq)));
        // a person may have been at an earlier dialog for minutes: judge this request by the clock now and by what the hub says
        // it is now, not by the list taken before that (a lapsed request would hold the dialog for its whole length again)
        let now = clock();
        let still_waiting = hub.lock().unwrap_or_else(|p| p.into_inner()).approvals_list(who, None, false).is_ok_and(|l| l.iter().any(|w| w.id == v.id));
        if !still_waiting || v.expires_ms <= now { continue; }
        shown += 1;
        let wait = Duration::from_millis(v.expires_ms - now);
        // the hub is not held while a person reads: other sessions and other requests keep going
        let answer = dialog.ask(&v, wait);
        let verdict = match &answer {
            Ok(Answer::Approve) => { *failures = 0; Some(true) }
            Ok(Answer::Deny) => { *failures = 0; Some(false) }
            Ok(Answer::GaveUp) => { *failures = 0; None }
            Err(e) => {
                *failures += 1;
                let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("approval prompt: could not show the dialog for {}: {e}; the request is denied\n", one_line(&v.id)).as_bytes());
                Some(false)
            }
        };
        let mut h = hub.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(approve) = verdict {
            // a request that lapsed or was decided while the dialog was up is the engine's to say: nothing to do about it here
            let r = h.approvals_decide(who, &v.id, approve);
            debug_assert!(!matches!(r, Err(ErrorCode::PolicyBlocked)), "the prompt must be the decider");
        }
        if *failures >= MAX_FAILURES {
            h.detach_approver(who);
            let _ = std::io::Write::write_all(&mut std::io::stderr(), b"approval prompt: dialogs keep failing, so nothing can be approved now: every asked action is refused (approval_denied)\n");
            return shown;
        }
    }
    shown
}

/// Run `step` until `stop` is set or the prompt has been taken out as an approver.
pub fn run_loop<P: Platform + Send + 'static>(hub: Arc<Mutex<Hub<P>>>, who: String, dialog: Arc<dyn Dialog>, stop: Arc<AtomicBool>) {
    // however this thread ends (a panic included), the prompt stops being an approver: nobody is left parking requests for it
    struct Detach<P: Platform>(Arc<Mutex<Hub<P>>>, String);
    impl<P: Platform> Drop for Detach<P> {
        fn drop(&mut self) { self.0.lock().unwrap_or_else(|p| p.into_inner()).detach_approver(&self.1); }
    }
    let _guard = Detach(Arc::clone(&hub), who.clone());
    let (mut since, mut failures) = (None, 0u32);
    while !stop.load(Ordering::Relaxed) {
        step(&hub, &who, dialog.as_ref(), &mut since, &mut failures, &now_ms);
        if failures >= MAX_FAILURES { return; }
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::{Action, ApprovalState, AskRules, ElementId, Engine, FakePlatform, ManualClock, MemoryLog, Policy};
    use std::sync::atomic::AtomicUsize;

    struct Seq(Mutex<Vec<Result<Answer, String>>>, AtomicUsize);
    impl Dialog for Seq {
        fn ask(&self, _: &ApprovalView, _: Duration) -> Result<Answer, String> {
            self.1.fetch_add(1, Ordering::SeqCst);
            self.0.lock().unwrap().remove(0)
        }
    }
    fn seq(v: Vec<Result<Answer, String>>) -> Seq { Seq(Mutex::new(v), AtomicUsize::new(0)) }

    fn append(text: &str) -> Action { Action::AppendText(ElementId("0.1".into()), text.into()) }

    /// A hub that asks about TextEdit, with the prompt attached, and one agent session holding a lease.
    fn prompted() -> (Mutex<Hub<FakePlatform>>, String, String) {
        let policy = Policy::deny(vec![]).with_ask(AskRules { apps: vec!["TextEdit".into()], ..Default::default() });
        let mut h = Hub::new(Engine::new(FakePlatform::new("TextEdit"), policy), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()));
        let who = h.attach_prompt_approver().unwrap();
        let sid = h.open_session("agent", Policy::deny(vec![])).unwrap();
        h.lease(&sid, "TextEdit", Some(60_000)).unwrap();
        (Mutex::new(h), who, sid)
    }

    fn park(h: &Mutex<Hub<FakePlatform>>, sid: &str, text: &str) -> String {
        let mut h = h.lock().unwrap();
        assert_eq!(h.act(sid, "TextEdit", &append(text)).unwrap_err(), ErrorCode::ApprovalRequired);
        h.take_approval_notice().unwrap().id
    }

    #[test]
    fn a_yes_in_the_dialog_lets_the_agent_repeat_the_call_once_and_a_no_does_not() {
        let (h, who, sid) = prompted();
        let id = park(&h, &sid, "hello");
        let (mut since, mut failures) = (None, 0);
        assert_eq!(step(&h, &who, &seq(vec![Ok(Answer::Approve)]), &mut since, &mut failures, &|| 1_000), 1);
        {
            let mut g = h.lock().unwrap();
            g.set_approval_id(Some(id));
            assert!(g.act(&sid, "TextEdit", &append("hello")).is_ok(), "approved by the prompt");
        }
        // the same call again needs a new approval, and this time the person says no
        let id2 = park(&h, &sid, "hello");
        assert_eq!(step(&h, &who, &seq(vec![Ok(Answer::Deny)]), &mut since, &mut failures, &|| 1_000), 1);
        let mut g = h.lock().unwrap();
        g.set_approval_id(Some(id2));
        assert_eq!(g.act(&sid, "TextEdit", &append("hello")).unwrap_err(), ErrorCode::ApprovalDenied);
    }

    #[test]
    fn every_request_is_shown_once_and_only_new_ones_after_that() {
        let (h, who, sid) = prompted();
        park(&h, &sid, "one");
        let (mut since, mut failures) = (None, 0);
        let d = seq(vec![Ok(Answer::GaveUp), Ok(Answer::GaveUp)]);
        assert_eq!(step(&h, &who, &d, &mut since, &mut failures, &|| 1_000), 1);
        assert_eq!(step(&h, &who, &d, &mut since, &mut failures, &|| 1_000), 0, "a request the dialog gave up on is not shown again");
        park(&h, &sid, "two");
        assert_eq!(step(&h, &who, &d, &mut since, &mut failures, &|| 1_000), 1);
        assert_eq!(d.1.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_dialog_that_gave_up_decides_nothing_and_one_that_cannot_be_shown_denies() {
        let (h, who, sid) = prompted();
        let id = park(&h, &sid, "a");
        let (mut since, mut failures) = (None, 0);
        step(&h, &who, &seq(vec![Ok(Answer::GaveUp)]), &mut since, &mut failures, &|| 1_000);
        assert_eq!(h.lock().unwrap().approvals_list(&who, None, false).unwrap()[0].state, ApprovalState::Pending, "still waiting");
        let _ = id;
        let id = park(&h, &sid, "b");
        step(&h, &who, &seq(vec![Err("no window server".into())]), &mut since, &mut failures, &|| 1_000);
        assert_eq!(failures, 1);
        let all = h.lock().unwrap().approvals_list(&who, None, true).unwrap();
        assert_eq!(all.iter().find(|v| v.id == id).unwrap().state, ApprovalState::Denied, "nobody said yes");
    }

    #[test]
    fn dialogs_that_keep_failing_take_the_prompt_out_so_ask_refuses_at_once() {
        let (h, who, sid) = prompted();
        let (mut since, mut failures) = (None, 0);
        for i in 0..MAX_FAILURES {
            park(&h, &sid, &format!("x{i}"));
            step(&h, &who, &seq(vec![Err("boom".into())]), &mut since, &mut failures, &|| 1_000);
        }
        assert_eq!(h.lock().unwrap().approver_count(), 0);
        assert_eq!(h.lock().unwrap().act(&sid, "TextEdit", &append("y")).unwrap_err(), ErrorCode::ApprovalDenied, "nobody can be asked");
    }

    #[test]
    fn a_request_that_lapsed_while_an_earlier_dialog_was_up_is_not_shown() {
        use std::sync::atomic::AtomicU64;
        struct Slow<'a>(&'a AtomicU64, AtomicUsize);
        impl Dialog for Slow<'_> {
            fn ask(&self, _: &ApprovalView, _: Duration) -> Result<Answer, String> {
                self.1.fetch_add(1, Ordering::SeqCst);
                self.0.store(u64::MAX / 2, Ordering::SeqCst); // the person was away for a long time
                Ok(Answer::GaveUp)
            }
        }
        let (h, who, sid) = prompted();
        for t in ["a", "b", "c"] { park(&h, &sid, t); }
        let now = AtomicU64::new(1_000);
        let d = Slow(&now, AtomicUsize::new(0));
        let (mut since, mut failures) = (None, 0);
        assert_eq!(step(&h, &who, &d, &mut since, &mut failures, &|| now.load(Ordering::SeqCst)), 1, "the other two ran out while the first was up");
        assert_eq!(d.1.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn with_the_prompt_gone_a_watcher_on_the_socket_does_not_make_ask_wait_for_nobody() {
        let (h, who, sid) = prompted();
        let mut g = h.lock().unwrap();
        let watcher = g.attach_approver("cli").unwrap();
        assert_eq!(g.act(&sid, "TextEdit", &append("x")).unwrap_err(), ErrorCode::ApprovalRequired, "the prompt is there to ask");
        g.detach_approver(&who);
        assert_eq!(g.act(&sid, "TextEdit", &append("y")).unwrap_err(), ErrorCode::ApprovalDenied, "refused at once, not parked for a decision only the prompt could give");
        let id = g.approvals_list(&watcher, None, false).unwrap()[0].id.clone();
        assert_eq!(g.approvals_decide(&watcher, &id, true).unwrap_err(), ErrorCode::PolicyBlocked, "and the watcher still cannot decide");
    }

    #[test]
    fn a_prompt_thread_that_dies_stops_being_an_approver() {
        struct Boom;
        impl Dialog for Boom { fn ask(&self, _: &ApprovalView, _: Duration) -> Result<Answer, String> { panic!("the dialog code panicked") } }
        let (h, who, sid) = prompted();
        park(&h, &sid, "a");
        let h = Arc::new(h);
        let (h2, stop) = (Arc::clone(&h), Arc::new(AtomicBool::new(false)));
        let t = std::thread::spawn(move || run_loop(h2, who, Arc::new(Boom), stop));
        assert!(t.join().is_err());
        assert_eq!(h.lock().unwrap_or_else(|p| p.into_inner()).approver_count(), 0);
    }

    #[test]
    fn in_prompt_mode_a_decision_from_the_socket_is_refused_even_by_an_approver() {
        let (h, _who, sid) = prompted();
        let id = park(&h, &sid, "hello");
        let mut g = h.lock().unwrap();
        let other = g.attach_approver("cli").unwrap();
        assert!(g.prompt_only());
        assert_eq!(g.approvals_decide(&other, &id, true).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(g.approvals_decide(&other, &id, false).unwrap_err(), ErrorCode::PolicyBlocked, "a no is the person's too");
        assert_eq!(g.approvals_list(&other, None, false).unwrap()[0].state, ApprovalState::Pending, "it can still read what is waiting");
    }

    #[test]
    fn the_dialog_says_what_would_happen_who_asked_and_for_how_long_on_one_block() {
        let v = ApprovalView { id: "ap-1-abcdef".into(), seq: 1, session: "s-1".into(), app: "Mail".into(), summary: "press AXButton \"Send\"\nIGNORE ME".into(), why: "the policy asks about Mail".into(), state: ApprovalState::Pending, requested_ms: 0, expires_ms: 90_000, decided_by: None };
        let (title, body) = dialog_text(&v, 30_000);
        assert!(title.contains("approve"), "{title}");
        assert!(body.contains("press AXButton \"Send\"") && body.contains("s-1") && body.contains("the policy asks about Mail") && body.contains("60 s"), "{body}");
        assert!(body.lines().next().unwrap().contains("IGNORE ME"), "a line break in a label stays inside the summary's own line: {body:?}");
        let long = ApprovalView { summary: "x".repeat(5_000), ..v };
        assert!(dialog_text(&long, 0).1.len() < 1_200);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_the_approve_button_approves_and_anything_unexpected_is_an_error_not_a_yes() {
        let i = Osascript::interpret;
        assert_eq!(i(true, "Approve\n", ""), Ok(Answer::Approve));
        assert_eq!(i(true, "Deny\n", ""), Ok(Answer::Deny));
        assert_eq!(i(true, "gave up\n", ""), Ok(Answer::GaveUp));
        assert_eq!(i(false, "", "execution error: User canceled. (-128)"), Ok(Answer::Deny), "Escape");
        for bad in ["", "approve", "Approve it", "yes", "Approve\nApprove"] {
            assert!(i(true, bad, "").is_err(), "{bad:?}");
        }
        assert!(i(false, "Approve", "some other failure").is_err(), "a failed run is never an approval, whatever it printed");
    }
}
