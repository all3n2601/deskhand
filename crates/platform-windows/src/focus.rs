//! The focus watch on Windows: who is in front, and handing the front back.
//!
//! Written against the `Uia` trait (`foreground_window`, `set_foreground`, `idle_secs`) so the decisions run
//! in tests with no desktop; `deskhand_core::FocusMonitor` supplies the thread and `FocusWatch` the rules.
//!
//! **Reading the front** is `GetForegroundWindow` plus the owning process's image name: two user32 calls and
//! one process query, no UI Automation and no COM, so it is cheap enough to do every 15 ms while an action's
//! window is open (the same rhythm macOS uses). A WinEvent hook (`EVENT_SYSTEM_FOREGROUND`) would deliver the
//! change without polling, at the price of a thread with a message pump; it is not used until a measurement
//! says the reads are too dear (`docs/focus.md`).
//!
//! **Handing the front back** is `SetForegroundWindow` on the window that was in front when the action began,
//! and nothing else. Windows allows that call only to a process that, among other things, is the foreground
//! process, was started by it, or received the last input event (the *foreground lock*). A background
//! deskhand usually is none of those, so the call is expected to fail often: then the hand-back is reported
//! as failed and the taskbar button of the old app flashes, which is Windows saying no. This file does not
//! get around the lock (no `AttachThreadInput`, no synthetic Alt key, no changing the lock timeout, no
//! minimise and restore): a refusal is the answer.
use crate::model::Uia;
use deskhand_core::FrontSource;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Windows remembered by app name, so the app that had the front can be given it back (a name is not a window).
const REMEMBERED: usize = 16;
/// How long to look for the front after asking for it: `SetForegroundWindow` is synchronous when it is allowed
/// to act, so a short wait is enough and a refusal does not cost long.
const VERIFY_POLLS: u32 = 5;
const VERIFY_STEP: Duration = Duration::from_millis(12);

pub struct WinFront<B: Uia> {
    uia: Arc<B>,
    /// The last window seen in front for each app (name, handle), newest last.
    seen: Mutex<Vec<(String, u64)>>,
}

impl<B: Uia> WinFront<B> {
    pub fn new(uia: Arc<B>) -> Self { Self { uia, seen: Mutex::new(Vec::new()) } }

    /// The app in front, remembering its window for a later hand-back. This is also what `frontmost` answers, so
    /// the window of the app that is in front when an action starts is known by the time the action ends.
    pub fn read(&self) -> Option<String> {
        let (name, handle) = self.uia.foreground_window()?;
        if name.is_empty() { return None; }
        if handle != 0 {
            let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
            seen.retain(|(n, _)| *n != name);
            seen.push((name.clone(), handle));
            if seen.len() > REMEMBERED { seen.remove(0); }
        }
        Some(name)
    }

    fn window_of(&self, name: &str) -> Option<u64> {
        self.seen.lock().unwrap_or_else(|p| p.into_inner()).iter().rev().find(|(n, _)| n == name).map(|(_, h)| *h)
    }

    /// Ask Windows to give the front back to `identity`'s window and say whether it did, judged by reading the
    /// front afterwards. `false` when there is no window to give it to (never seen in front, or gone) and when
    /// Windows refuses.
    pub fn hand_back(&self, identity: &str) -> bool {
        let name = identity.split_once(" [").map_or(identity, |(n, _)| n);
        let Some(handle) = self.window_of(name) else { return false };
        if self.uia.set_foreground(handle, name).is_err() { return false; }
        for i in 0..VERIFY_POLLS {
            if self.uia.foreground_window().is_some_and(|(n, _)| n == name) { return true; }
            if i + 1 < VERIFY_POLLS { self.uia.sleep(VERIFY_STEP); }
        }
        false
    }
}

impl<B: Uia + 'static> FrontSource for WinFront<B> {
    fn front(&self) -> Option<String> { self.read() }
    fn idle(&self) -> Option<Duration> { self.uia.idle_secs().map(|s| Duration::from_secs_f64(s.max(0.0))) }
    fn hand_back(&self, identity: &str) -> bool { WinFront::hand_back(self, identity) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::mock::Mock;
    use deskhand_core::{FocusEvent, FocusMonitor};
    use std::time::Instant;

    fn desk() -> Arc<Mock> {
        let m = Mock::new(vec![], vec![]);
        *m.foreground.lock().unwrap() = Some("notepad".into());
        m.windows_by_app.lock().unwrap().insert("notepad".into(), 0x100);
        m.windows_by_app.lock().unwrap().insert("deskhand-fixture".into(), 0x200);
        Arc::new(m)
    }

    #[test]
    fn the_front_is_read_with_its_window_and_the_window_is_remembered() {
        let m = desk();
        let f = WinFront::new(Arc::clone(&m));
        assert_eq!(f.read().as_deref(), Some("notepad"));
        *m.foreground.lock().unwrap() = Some("deskhand-fixture".into());
        assert_eq!(f.read().as_deref(), Some("deskhand-fixture"));
        assert_eq!(f.window_of("notepad"), Some(0x100));
        *m.foreground.lock().unwrap() = None;
        assert_eq!(f.read(), None, "no foreground window: blind, not a guess");
    }

    #[test]
    fn a_hand_back_goes_to_the_window_that_had_the_front_and_is_judged_by_reading_the_front() {
        let m = desk();
        let f = WinFront::new(Arc::clone(&m));
        f.read(); // notepad in front
        *m.foreground.lock().unwrap() = Some("deskhand-fixture".into());
        f.read();
        assert!(f.hand_back("notepad"));
        assert_eq!(*m.set_foreground_calls.lock().unwrap(), vec![0x100]);
        assert_eq!(m.foreground.lock().unwrap().as_deref(), Some("notepad"));
    }

    #[test]
    fn windows_saying_no_is_a_refusal_and_nothing_else_is_tried() {
        let m = desk();
        let f = WinFront::new(Arc::clone(&m));
        f.read();
        *m.foreground.lock().unwrap() = Some("deskhand-fixture".into());
        f.read();
        m.refuse_set_foreground.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!f.hand_back("notepad"), "the foreground lock: the answer is no");
        assert_eq!(m.set_foreground_calls.lock().unwrap().len(), 1, "one ask, no workaround");
        assert_eq!(m.foreground.lock().unwrap().as_deref(), Some("deskhand-fixture"));
        // a call that was accepted but did nothing (what a foreground lock often looks like) is not a success either
        m.refuse_set_foreground.store(false, std::sync::atomic::Ordering::SeqCst);
        m.ignore_set_foreground.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!f.hand_back("notepad"), "accepted and ignored is judged by the front, not by the return value");
    }

    #[test]
    fn an_app_never_seen_in_front_or_whose_window_is_gone_gets_nothing() {
        let m = desk();
        let f = WinFront::new(Arc::clone(&m));
        assert!(!f.hand_back("never-seen"));
        f.read();
        *m.foreground.lock().unwrap() = Some("deskhand-fixture".into());
        f.read();
        m.gone.lock().unwrap().push(0x100);
        assert!(!f.hand_back("notepad"));
    }

    #[test]
    fn a_window_number_that_now_belongs_to_another_app_is_not_touched() {
        let m = desk();
        let f = WinFront::new(Arc::clone(&m));
        f.read();
        *m.foreground.lock().unwrap() = Some("deskhand-fixture".into());
        f.read();
        // notepad's window closed and its number went to another process
        m.windows_by_app.lock().unwrap().insert("notepad".into(), 0x999);
        assert!(!f.hand_back("notepad"));
        assert_eq!(m.foreground.lock().unwrap().as_deref(), Some("deskhand-fixture"), "nothing was brought forward");
    }

    #[test]
    fn the_idle_time_is_the_persons_and_none_when_it_cannot_be_told() {
        let m = desk();
        let f = WinFront::new(Arc::clone(&m));
        assert_eq!(FrontSource::idle(&f), Some(Duration::from_secs(60)));
        *m.idle.lock().unwrap() = None;
        assert_eq!(FrontSource::idle(&f), None);
    }

    /// The whole path through the real monitor with a Windows desk: a steal, the person typing, a third app.
    #[test]
    fn the_monitor_hands_the_front_back_on_a_steal_and_leaves_the_persons_own_switch_alone() {
        let t0 = Instant::now();
        let run = |person_switched: bool, third_app: bool| {
            let m = desk();
            let f = Arc::new(WinFront::new(Arc::clone(&m)));
            let mon = FocusMonitor::new_idle(f.clone());
            mon.set_restore(true);
            let before = f.read();
            mon.begin("deskhand-fixture", 5, before.as_deref());
            mon.end();
            *m.foreground.lock().unwrap() = Some(if third_app { "calc".into() } else { "deskhand-fixture".into() });
            if person_switched { *m.idle.lock().unwrap() = Some(0.03); }
            mon.tick(t0 + Duration::from_millis(400));
            let out = (mon.take_events(), m.foreground.lock().unwrap().clone(), m.set_foreground_calls.lock().unwrap().len());
            out
        };
        let (ev, front, asks) = run(false, false);
        assert!(matches!(ev[0], FocusEvent::Stolen { .. }), "{ev:?}");
        assert_eq!(ev[1], FocusEvent::Restored { seq: 5, to: "notepad".into() });
        assert_eq!((front.as_deref(), asks), (Some("notepad"), 1));
        let (ev, front, asks) = run(true, false);
        assert_eq!(ev, vec![FocusEvent::UserTookOver { seq: 5 }]);
        assert_eq!((front.as_deref(), asks), (Some("deskhand-fixture"), 0), "the person's switch stands");
        let (ev, front, asks) = run(false, true);
        assert!(matches!(ev.as_slice(), [FocusEvent::Stolen { to, .. }] if to == "calc"), "{ev:?}");
        assert_eq!((front.as_deref(), asks), (Some("calc"), 0), "a third app is reported and left");
    }
}
