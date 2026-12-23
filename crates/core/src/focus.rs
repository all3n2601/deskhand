//! Deciding whether an action pulled an app to the front, and when to hand the front back.
//!
//! This is a state machine with no clock, no OS calls and no threads: the backend feeds it what it
//! sees (the frontmost app, how long the user has been idle) and does what it says. That keeps the
//! rules, which are what matters here, testable with made-up time.
//!
//! The rules:
//! - An action opens a window that stays open for `grace` after the action returns, because apps
//!   often come forward a moment after the press that caused it.
//! - If a *different* app is in front during that window and the user has not touched the keyboard or
//!   mouse since the action started, the action did it: that is a steal.
//! - If the user *has* touched the input since the action started, a change of front is theirs. It is
//!   never counted against the action and never undone. (Handing the front back to someone who just
//!   switched on purpose would be worse than the steal.)
//! - With restore on, a steal is undone by bringing the previous app back, at most twice per action,
//!   and only when the app that came forward is the one the action was aimed at. Any other app coming
//!   forward is reported but left alone: a calendar reminder or an unrelated popup is not ours to hide.
use std::time::{Duration, Instant};

/// How long after an action returns an app that comes forward is still blamed on it.
pub const GRACE: Duration = Duration::from_millis(1500);
/// Input this soon after the action started is not told apart from the action itself.
const IDLE_SLACK: Duration = Duration::from_millis(150);
const MAX_RESTORES: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusEvent {
    /// `to` came to the front `after_ms` after the action returned (0 = while it ran), pushing out `from`.
    Stolen { seq: u64, app: String, from: String, to: String, after_ms: u64 },
    /// `to` was brought back to the front.
    Restored { seq: u64, to: String },
    /// Bringing `to` back did not work.
    RestoreFailed { seq: u64, to: String },
    /// The user used the keyboard or mouse during the window: whatever happened to the front is theirs.
    UserTookOver { seq: u64 },
}

/// Whether a frontmost identity (`Zen [pid 9]` or just `Zen`) names this app.
fn is_app(identity: &str, app: &str) -> bool {
    identity.split_once(" [").map_or(identity, |(n, _)| n) == app
}

/// Whether the person used the keyboard or mouse during the `since` that has passed since something started, given how
/// long they have been idle now (`None`: cannot tell, which is not taken for use). Input this soon after the start
/// (`IDLE_SLACK`) is not told apart from the start itself.
pub fn used_input_since(idle: Option<Duration>, since: Duration) -> bool {
    idle.is_some_and(|i| i + IDLE_SLACK < since)
}

/// What the backend should do now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusCommand {
    Restore(String),
}

struct Active {
    seq: u64,
    app: String,
    /// Who was in front when the action began. Unknown = nothing can be judged.
    before: Option<String>,
    started: Instant,
    returned: Option<Instant>,
    /// The app last reported as a steal, so one steal is one event however long it stays in front.
    reported: Option<String>,
    restores: u8,
    restoring: bool,
}

pub struct FocusWatch {
    restore: bool,
    grace: Duration,
    active: Option<Active>,
    events: Vec<FocusEvent>,
}

impl Default for FocusWatch {
    fn default() -> Self { Self::new(false) }
}

impl FocusWatch {
    pub fn new(restore: bool) -> Self {
        Self { restore, grace: GRACE, active: None, events: vec![] }
    }

    pub fn with_grace(mut self, grace: Duration) -> Self { self.grace = grace; self }
    pub fn set_restore(&mut self, on: bool) { self.restore = on; }

    /// An action on `app` is about to run, and `before` is in front.
    pub fn begin(&mut self, seq: u64, app: &str, before: Option<&str>, now: Instant) {
        self.finish(); // an earlier action's window ends when the next one starts
        self.active = Some(Active {
            seq, app: app.to_string(), before: before.map(String::from), started: now,
            returned: None, reported: None, restores: 0, restoring: false,
        });
    }

    /// The action returned: from here the window runs for `grace`.
    pub fn end(&mut self, now: Instant) {
        if let Some(a) = self.active.as_mut() { a.returned = Some(now); }
    }

    /// Whether looking at the front is still worth doing.
    pub fn is_active(&self, now: Instant) -> bool {
        self.active.as_ref().is_some_and(|a| a.returned.is_none_or(|r| now <= r + self.grace))
    }

    /// Time left in the window, for a caller that wants to wait it out.
    pub fn remaining(&self, now: Instant) -> Duration {
        match self.active.as_ref().and_then(|a| a.returned) {
            Some(r) => (r + self.grace).saturating_duration_since(now),
            None => Duration::ZERO,
        }
    }

    /// One look at the world. `front` is the frontmost app (None = could not tell) and `idle` is how long
    /// the user has been away from keyboard and mouse (None = could not tell).
    pub fn sample(&mut self, now: Instant, front: Option<&str>, idle: Option<Duration>) -> Option<FocusCommand> {
        let grace = self.grace;
        let a = self.active.as_mut()?;
        if a.returned.is_some_and(|r| now > r + grace) {
            self.finish();
            return None;
        }
        // The user used the input after the action started: the front is theirs from here on.
        let since_start = now.saturating_duration_since(a.started);
        if used_input_since(idle, since_start) {
            let seq = a.seq;
            self.active = None;
            self.events.push(FocusEvent::UserTookOver { seq });
            return None;
        }
        let front = front?;
        let before = a.before.clone()?;
        if front == before {
            if a.restoring {
                a.restoring = false;
                a.reported = None;
                self.events.push(FocusEvent::Restored { seq: a.seq, to: before });
            }
            return None;
        }
        if a.reported.as_deref() == Some(front) {
            return None; // already reported; waiting for a restore to take effect, or it stays
        }
        a.reported = Some(front.to_string());
        let after_ms = a.returned.map_or(0, |r| now.saturating_duration_since(r).as_millis() as u64);
        self.events.push(FocusEvent::Stolen { seq: a.seq, app: a.app.clone(), from: before.clone(), to: front.to_string(), after_ms });
        // Only undo what is known to be the action's doing: the user's idleness must have been read.
        if self.restore && idle.is_some() && a.restores < MAX_RESTORES && is_app(front, &a.app) {
            a.restores += 1;
            a.restoring = true;
            return Some(FocusCommand::Restore(before));
        }
        None
    }

    /// The backend tried the restore and says whether the old app is now in front (it must check, not just
    /// report that the request was accepted). Reported at once either way: a restore can take longer than
    /// the window, and must not then be called a failure.
    pub fn restore_result(&mut self, ok: bool) {
        if let Some(a) = self.active.as_mut() {
            if a.restoring {
                a.restoring = false;
                let Some(to) = a.before.clone() else { return };
                if ok {
                    a.reported = None; // a second steal after this one is a new event
                    self.events.push(FocusEvent::Restored { seq: a.seq, to });
                } else {
                    self.events.push(FocusEvent::RestoreFailed { seq: a.seq, to });
                }
            }
        }
    }

    /// The backend was about to hand the front back and found the person using the keyboard or mouse (idle time read
    /// again right before the call): nothing was sent, the window closes and the front is theirs.
    pub fn abandon_restore(&mut self) {
        if let Some(a) = self.active.take() { self.events.push(FocusEvent::UserTookOver { seq: a.seq }); }
    }

    fn finish(&mut self) {
        if let Some(a) = self.active.take() {
            if a.restoring {
                // asked, and the front never came back before the window closed
                if let Some(b) = a.before { self.events.push(FocusEvent::RestoreFailed { seq: a.seq, to: b }); }
            }
        }
    }

    /// Events since the last call.
    pub fn take_events(&mut self) -> Vec<FocusEvent> { std::mem::take(&mut self.events) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn input_counts_as_the_persons_only_when_it_came_after_the_start_and_the_idle_time_is_known() {
        // the hand-back after `--foreground allow` asks this too: one rule for both
        assert!(used_input_since(Some(MS(10)), MS(1000)), "they typed 10 ms ago, well after the start");
        assert!(!used_input_since(Some(MS(2000)), MS(1000)), "idle since before the start");
        assert!(!used_input_since(Some(MS(900)), MS(1000)), "within the slack of the start");
        assert!(!used_input_since(None, MS(1000)), "cannot tell: not taken for use");
    }

    /// A watch for an action on "Zen" with "Notes" in front, `t0` being the start.
    fn watch(restore: bool) -> (FocusWatch, Instant) {
        let t0 = Instant::now();
        let mut w = FocusWatch::new(restore);
        w.begin(7, "Zen", Some("Notes"), t0);
        (w, t0)
    }

    #[test]
    fn an_app_that_comes_forward_after_the_action_returned_is_a_steal_with_its_delay() {
        let (mut w, t0) = watch(false);
        w.end(t0 + MS(20));
        assert_eq!(w.sample(t0 + MS(40), Some("Notes"), Some(MS(60_000))), None);
        assert_eq!(w.sample(t0 + MS(170), Some("Zen"), Some(MS(60_000))), None, "no restore asked for");
        assert_eq!(w.take_events(), vec![FocusEvent::Stolen { seq: 7, app: "Zen".into(), from: "Notes".into(), to: "Zen".into(), after_ms: 150 }]);
        // staying in front is still the one steal
        w.sample(t0 + MS(300), Some("Zen"), Some(MS(60_000)));
        assert!(w.take_events().is_empty());
    }

    #[test]
    fn restore_hands_the_front_back_once_and_records_the_result_the_backend_verified() {
        let (mut w, t0) = watch(true);
        w.end(t0 + MS(20));
        let cmd = w.sample(t0 + MS(100), Some("Zen"), Some(MS(60_000)));
        assert_eq!(cmd, Some(FocusCommand::Restore("Notes".into())));
        // until it takes effect, no second command and no second event
        assert_eq!(w.sample(t0 + MS(115), Some("Zen"), Some(MS(60_000))), None);
        w.restore_result(true);
        assert_eq!(w.sample(t0 + MS(130), Some("Notes"), Some(MS(60_000))), None);
        let ev = w.take_events();
        assert!(matches!(ev[0], FocusEvent::Stolen { after_ms: 80, .. }), "{ev:?}");
        assert_eq!(ev[1], FocusEvent::Restored { seq: 7, to: "Notes".into() });
        assert_eq!(ev.len(), 2, "one steal, one restore, nothing counted twice: {ev:?}");
    }

    #[test]
    fn an_unrelated_app_coming_forward_is_reported_but_never_pushed_back() {
        let (mut w, t0) = watch(true); // the action was aimed at Zen
        w.end(t0 + MS(20));
        // a calendar reminder pops up while the user is away
        let cmd = w.sample(t0 + MS(200), Some("Calendar [pid 31]"), Some(MS(60_000)));
        assert_eq!(cmd, None, "not the app the action was aimed at: leave it");
        assert!(matches!(w.take_events()[0], FocusEvent::Stolen { ref to, .. } if to == "Calendar [pid 31]"));
        // the target app itself, named with its pid, is handed back
        let (mut w, t0) = watch(true);
        w.end(t0 + MS(20));
        assert_eq!(w.sample(t0 + MS(200), Some("Zen [pid 9]"), Some(MS(60_000))), Some(FocusCommand::Restore("Notes".into())));
    }

    #[test]
    fn if_the_user_touched_the_input_since_the_action_started_the_front_is_not_touched() {
        let (mut w, t0) = watch(true);
        w.end(t0 + MS(20));
        // the user clicked Zen themselves 300 ms in: idle is only 50 ms
        let cmd = w.sample(t0 + MS(350), Some("Zen"), Some(MS(50)));
        assert_eq!(cmd, None, "never undo what the user just did");
        assert_eq!(w.take_events(), vec![FocusEvent::UserTookOver { seq: 7 }]);
        assert!(!w.is_active(t0 + MS(360)), "and the window is closed");
    }

    #[test]
    fn input_from_before_the_action_does_not_count() {
        let (mut w, t0) = watch(true);
        w.end(t0 + MS(20));
        // idle 10 s: the last input was long before the action began
        assert!(w.sample(t0 + MS(100), Some("Zen"), Some(MS(10_000))).is_some());
    }

    #[test]
    fn an_unreadable_idle_time_never_restores() {
        let (mut w, t0) = watch(true);
        w.end(t0 + MS(20));
        assert_eq!(w.sample(t0 + MS(100), Some("Zen"), None), None, "cannot rule out that the user did it");
        assert!(matches!(w.take_events()[0], FocusEvent::Stolen { .. }), "but it is still reported");
    }

    #[test]
    fn it_gives_up_after_two_restores_instead_of_fighting_the_app() {
        let (mut w, t0) = watch(true);
        w.end(t0 + MS(20));
        let idle = Some(MS(60_000));
        assert!(w.sample(t0 + MS(100), Some("Zen"), idle).is_some());
        w.sample(t0 + MS(120), Some("Notes"), idle); // restored
        assert!(w.sample(t0 + MS(200), Some("Zen"), idle).is_some(), "second steal, second restore");
        w.sample(t0 + MS(220), Some("Notes"), idle);
        assert_eq!(w.sample(t0 + MS(300), Some("Zen"), idle), None, "third time: leave it");
        let stolen = w.take_events().iter().filter(|e| matches!(e, FocusEvent::Stolen { .. })).count();
        assert_eq!(stolen, 3, "every steal is still reported");
    }

    #[test]
    fn a_refused_restore_is_reported_at_once_and_one_that_never_lands_when_the_window_closes() {
        let (mut w, t0) = watch(true);
        w.end(t0 + MS(20));
        let idle = Some(MS(60_000));
        assert!(w.sample(t0 + MS(100), Some("Zen"), idle).is_some());
        w.restore_result(false);
        assert!(w.take_events().contains(&FocusEvent::RestoreFailed { seq: 7, to: "Notes".into() }));
        // asked, and the backend never answered (its thread died): when the window closes it is a failure
        let (mut w, t0) = watch(true);
        w.end(t0 + MS(20));
        assert!(w.sample(t0 + MS(100), Some("Zen"), idle).is_some());
        w.sample(t0 + MS(20) + GRACE + MS(10), Some("Zen"), idle);
        assert!(w.take_events().contains(&FocusEvent::RestoreFailed { seq: 7, to: "Notes".into() }));
    }

    #[test]
    fn a_restore_that_succeeds_after_the_window_closed_is_still_a_success() {
        let (mut w, t0) = watch(true);
        w.end(t0 + MS(20));
        let idle = Some(MS(60_000));
        assert!(w.sample(t0 + MS(400), Some("Zen"), idle).is_some());
        // the backend took 1.2 s to bring it back, so the window has closed by the time it answers
        w.restore_result(true);
        let ev = w.take_events();
        assert_eq!(ev.last(), Some(&FocusEvent::Restored { seq: 7, to: "Notes".into() }), "{ev:?}");
        assert!(!ev.iter().any(|e| matches!(e, FocusEvent::RestoreFailed { .. })));
    }

    #[test]
    fn the_window_closes_after_the_grace_and_an_unknown_front_judges_nothing() {
        let (mut w, t0) = watch(true);
        let idle = Some(MS(60_000));
        assert_eq!(w.sample(t0 + MS(10), None, idle), None, "cannot tell who is in front");
        w.end(t0 + MS(20));
        assert!(w.is_active(t0 + MS(20) + GRACE));
        assert!(!w.is_active(t0 + MS(21) + GRACE));
        assert_eq!(w.sample(t0 + MS(30) + GRACE, Some("Zen"), idle), None, "too late to blame the action");
        assert!(w.take_events().is_empty());
        // no known starting app: nothing to compare with
        let mut w = FocusWatch::new(true);
        w.begin(1, "Zen", None, t0);
        w.end(t0);
        assert_eq!(w.sample(t0 + MS(5), Some("Zen"), idle), None);
    }

    #[test]
    fn a_new_action_closes_the_previous_window() {
        let (mut w, t0) = watch(false);
        w.end(t0 + MS(20));
        w.begin(8, "Zen", Some("Notes"), t0 + MS(50));
        w.end(t0 + MS(60));
        w.sample(t0 + MS(100), Some("Zen"), Some(MS(60_000)));
        assert!(matches!(w.take_events()[0], FocusEvent::Stolen { seq: 8, .. }), "blamed on the latest action");
    }
}
