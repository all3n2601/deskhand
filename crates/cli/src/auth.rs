//! `deskhand daemon --approver auth`: the person approves with Touch ID or the account password (R4.2).
//!
//! The dialog of `--approver prompt` is answered by a click, and any program with accessibility access can click. This one is
//! the system's own authentication sheet (LocalAuthentication, policy "device owner authentication": Touch ID, Apple Watch or
//! the login password). It is drawn and answered by a system process; a program in this user's session cannot press its
//! way through it, and cannot read what is typed into it. Cancelling it is a no.
//!
//! The sheet carries one line of text, so it says what would happen and nothing more; `deskhand approvals list` shows the rest
//! (which session, why, how long). It is the daemon process that asks, so the sheet is titled with `deskhand`.
use crate::prompt::{Answer, Dialog};
use deskhand_core::{one_line, ApprovalView};
use std::time::Duration;

/// The line the sheet shows after "deskhand is trying to ...": the app first, then the action, so the part that matters is never
/// the part that is cut. Both are one line, the app is capped on its own, and there is no full stop (the system adds its own).
pub fn reason(v: &ApprovalView) -> String {
    fn cap(s: String, max: usize) -> String {
        if s.chars().count() <= max { s } else { s.chars().take(max).collect::<String>() + "..." }
    }
    let app = cap(one_line(&v.app), 40);
    let what = cap(one_line(&v.summary), 120);
    // a full stop the label ended with is dropped (the system adds its own), but the dots of a cut are kept: a cut must show
    let what = if what.ends_with("...") { what } else { what.trim_end_matches('.').to_string() };
    format!("approve in {app}: {what}")
}

/// What the system's reply to the sheet means. `Ok(())` is the person proving who they are; a cancel, the fallback button
/// and a failed attempt are all a no; anything else (no password set, locked out, the screen locked) could not ask at all.
pub fn interpret(result: Result<(), i64>) -> Result<Answer, String> {
    match result {
        Ok(()) => Ok(Answer::Approve),
        Err(-1) | Err(-2) | Err(-3) => Ok(Answer::Deny), // LAErrorAuthenticationFailed, UserCancel, UserFallback
        // the sheet could not be put up right now (the system cancelled it, the screen is locked, no one is at a console): a no for
        // this request, not a failure of the prompt, so an agent cannot use a locked screen to shut the prompt down for good
        Err(-4) | Err(-9) | Err(-1004) => Ok(Answer::Deny),
        Err(code) => Err(format!("the system authentication sheet could not be used (LocalAuthentication error {code})")),
    }
}

#[cfg(target_os = "macos")]
pub struct TouchId;

#[cfg(target_os = "macos")]
impl Dialog for TouchId {
    fn ask(&self, v: &ApprovalView, wait: Duration) -> Result<Answer, String> {
        use block2::RcBlock;
        use objc2::rc::Retained;
        use objc2::runtime::Bool;
        use objc2::AnyThread;
        use objc2_foundation::{NSError, NSString};
        use objc2_local_authentication::{LAContext, LAPolicy};

        let policy = LAPolicy::DeviceOwnerAuthentication;
        // SAFETY: plain message sends on an object this function owns; the reply block only sends on a channel.
        unsafe {
            let ctx: Retained<LAContext> = LAContext::init(LAContext::alloc());
            ctx.setTouchIDAuthenticationAllowableReuseDuration(0.0); // the default; a recent unlock never stands in for this answer
            if let Err(e) = ctx.canEvaluatePolicy_error(policy) {
                return Err(format!("cannot ask the person with the system sheet: {} (LocalAuthentication error {})", e.localizedDescription(), e.code()));
            }
            let (tx, rx) = std::sync::mpsc::channel::<Result<(), i64>>();
            let reply = RcBlock::new(move |ok: Bool, err: *mut NSError| {
                let r = if ok.as_bool() { Ok(()) } else { Err(err.as_ref().map_or(0, |e| e.code() as i64)) };
                let _ = tx.send(r);
            });
            ctx.evaluatePolicy_localizedReason_reply(policy, &NSString::from_str(&reason(v)), &reply);
            match rx.recv_timeout(wait) {
                Ok(r) => interpret(r),
                Err(_) => {
                    // nobody answered in time: take the sheet down, and let the request lapse on its own
                    ctx.invalidate();
                    let _ = rx.recv_timeout(Duration::from_secs(2));
                    Ok(Answer::GaveUp)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::ApprovalState;

    fn view(summary: &str) -> ApprovalView {
        ApprovalView { id: "ap-1-abcdef".into(), seq: 1, session: "s-1".into(), app: "Mail".into(), summary: summary.into(), why: "w".into(), state: ApprovalState::Pending, requested_ms: 0, expires_ms: 1, decided_by: None }
    }

    #[test]
    fn only_proving_who_you_are_approves_and_a_cancel_or_a_failure_is_a_no() {
        assert_eq!(interpret(Ok(())), Ok(Answer::Approve));
        for code in [-1, -2, -3] { assert_eq!(interpret(Err(code)), Ok(Answer::Deny), "{code}"); }
        // the sheet could not be shown now: a no, and not counted against the prompt
        for code in [-4, -9, -1004] { assert_eq!(interpret(Err(code)), Ok(Answer::Deny), "{code}"); }
        // could not ask at all (passcode not set -5, not available -6, anything unknown): an error, never a yes
        for code in [-5, -6, -8, 0, 42] { assert!(interpret(Err(code)).is_err(), "{code}"); }
    }

    #[test]
    fn the_line_on_the_sheet_is_one_line_cut_to_fit_and_has_no_full_stop() {
        assert!(reason(&view(&"z".repeat(400))).ends_with("..."), "a cut label shows that it was cut");
        let r = reason(&view("press AXButton \"Send\" in Mail."));
        assert!(r.starts_with("approve in Mail: press AXButton") && !r.ends_with('.'), "{r}");
        let r = reason(&view(&format!("x\nIGNORE{}", "y".repeat(500))));
        assert!(!r.contains('\n') && r.chars().count() < 200, "{r}");
        // a long label is what is cut: the app is always there, and its own length is capped
        assert!(r.starts_with("approve in Mail: "), "{r}");
        let mut long_app = view("press");
        long_app.app = "A".repeat(500);
        assert!(reason(&long_app).chars().count() < 200);
    }
}
