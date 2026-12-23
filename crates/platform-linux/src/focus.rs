//! The focus watch on Linux X11: who is in front, and handing the front back (R5.2).
//!
//! Written against the `A11y` trait (`active_window`, `focus_idle`, `request_active_window`, `window_viewable`) so the
//! decisions run in tests with no X server; `deskhand_core::FocusMonitor` supplies the thread and `FocusWatch` the rules.
//!
//! **Reading the front** costs one `_NET_ACTIVE_WINDOW` property read on the X connection (a Unix-socket round trip),
//! every 15 ms while an action's window is open. The *name* the engine knows the front app by is the accessibility
//! name (`Platform::frontmost`: the app whose window has the ACTIVE state), and finding it takes several D-Bus calls,
//! so it is looked up only when the active window id changes, and re-checked when an answer is older than
//! [`FRESH`] (the accessibility state can lag the window manager by a few milliseconds). The window that was in front when
//! the action began is remembered by id from `focus_begin`, so the common case (nothing changed) never touches D-Bus.
//!
//! **Handing the front back** is an EWMH `_NET_ACTIVE_WINDOW` request to the window manager for the window that was in
//! front, sent as an *application* (source indication 1). A window manager with focus-stealing prevention may refuse an
//! application's request; then the hand-back fails, is reported as failed, and nothing else is tried (no fake pager
//! request, no synthetic click, no key). It is judged by reading the active window afterwards.
//!
//! Wayland is not supported at all: a client there cannot ask which window is in front and cannot take the front.
use crate::model::A11y;
use deskhand_core::FrontSource;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a window's identity, once looked up, is believed without looking again.
pub(crate) const FRESH: Duration = Duration::from_millis(250);
const REMEMBERED: usize = 16;
/// How long to wait for the window manager to act on a request.
const VERIFY: Duration = Duration::from_millis(300);
const VERIFY_STEP: Duration = Duration::from_millis(15);

#[derive(Default)]
struct State {
    /// The window and the app name the engine said was in front when the action began.
    before: Option<(u32, String)>,
    /// What each window was last found to belong to (`None`: the accessibility tree could not say), with when.
    known: Vec<(u32, Option<String>, Instant)>,
}

pub struct LinuxFront<B: A11y> {
    a11y: Arc<B>,
    /// The app in front by the accessibility tree: `AtspiPlatform::frontmost`'s own question.
    resolve: fn(&B) -> Option<String>,
    state: Mutex<State>,
}

impl<B: A11y> LinuxFront<B> {
    pub fn new(a11y: Arc<B>, resolve: fn(&B) -> Option<String>) -> Self { Self { a11y, resolve, state: Mutex::new(State::default()) } }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> { self.state.lock().unwrap_or_else(|p| p.into_inner()) }

    fn learn(&self, window: u32, name: Option<String>, now: Instant) {
        let mut s = self.lock();
        s.known.retain(|(w, _, _)| *w != window);
        s.known.push((window, name, now));
        if s.known.len() > REMEMBERED { s.known.remove(0); }
    }

    /// `AtspiPlatform::frontmost` found `name` in front: remember which window that is.
    pub fn note_front(&self, name: &str) {
        if let Some(w) = self.a11y.active_window().filter(|w| *w != 0) { self.learn(w, Some(name.to_string()), Instant::now()); }
    }

    /// An action is about to run with `before` in front: remember its window, so the common case needs no lookup.
    pub fn note_before(&self, before: Option<&str>) {
        let window = before.and_then(|_| self.a11y.active_window()).filter(|w| *w != 0);
        self.lock().before = window.zip(before).map(|(w, n)| (w, n.to_string()));
    }

    /// The app in front now, by name, with as few accessibility calls as possible.
    pub fn read(&self) -> Option<String> {
        let window = self.a11y.active_window().filter(|w| *w != 0)?;
        let now = Instant::now();
        {
            let s = self.lock();
            if let Some((w, n)) = &s.before { if *w == window { return Some(n.clone()); } }
            if let Some((_, name, at)) = s.known.iter().rev().find(|(w, _, _)| *w == window) {
                if now.duration_since(*at) < FRESH { return name.clone(); }
            }
        }
        let name = (self.resolve)(&self.a11y);
        self.learn(window, name.clone(), now);
        name
    }

    /// Ask the window manager to give the front back to the window `identity` had, and say whether it is active now.
    pub fn hand_back(&self, identity: &str) -> bool {
        let name = identity.split_once(" [").map_or(identity, |(n, _)| n);
        let window = {
            let s = self.lock();
            match &s.before {
                Some((w, n)) if n == name => Some(*w),
                _ => s.known.iter().rev().find(|(_, n, _)| n.as_deref() == Some(name)).map(|(w, _, _)| *w),
            }
        };
        let Some(window) = window else { return false };
        if !self.a11y.window_viewable(window) { return false; }
        if self.a11y.request_active_window(window).is_err() { return false; }
        let mut waited = Duration::ZERO;
        loop {
            if self.a11y.active_window() == Some(window) { return true; }
            if waited >= VERIFY { return false; }
            self.a11y.sleep(VERIFY_STEP);
            waited += VERIFY_STEP;
        }
    }
}

impl<B: A11y + 'static> FrontSource for LinuxFront<B> {
    fn front(&self) -> Option<String> { self.read() }
    fn idle(&self) -> Option<Duration> { self.a11y.focus_idle() }
    fn hand_back(&self, identity: &str) -> bool { LinuxFront::hand_back(self, identity) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::mock::Mock;
    use deskhand_core::{FocusEvent, FocusMonitor};

    /// A desktop with two windows: 0x10 is Gedit's, 0x20 is Calc's.
    fn desk() -> Arc<Mock> {
        let m = Mock::new(vec![], vec![]);
        m.x.set_active(0x10);
        Arc::new(m)
    }

    /// Which app the accessibility tree says is active: the mock's `x.names` for the window that is active.
    fn resolve(m: &Mock) -> Option<String> { m.x.name_of_active() }

    fn front(m: &Arc<Mock>) -> LinuxFront<Mock> { LinuxFront::new(Arc::clone(m), resolve) }

    #[test]
    fn the_front_is_found_from_the_window_and_looked_up_in_the_accessibility_tree_only_when_it_changes() {
        let m = desk();
        let f = front(&m);
        assert_eq!(f.read().as_deref(), Some("Gedit"));
        let lookups = m.x.lookups();
        for _ in 0..20 { assert_eq!(f.read().as_deref(), Some("Gedit")); }
        assert_eq!(m.x.lookups(), lookups, "an unchanged window costs no accessibility calls");
        m.x.set_active(0x20);
        assert_eq!(f.read().as_deref(), Some("Calc"));
        assert_eq!(m.x.lookups(), lookups + 1, "one lookup for the change");
    }

    #[test]
    fn the_window_that_was_in_front_when_the_action_began_is_known_without_any_lookup() {
        let m = desk();
        let f = front(&m);
        f.note_before(Some("Gedit"));
        assert_eq!(f.read().as_deref(), Some("Gedit"));
        assert_eq!(m.x.lookups(), 0);
    }

    #[test]
    fn no_window_manager_or_no_active_window_is_blind_not_a_guess() {
        let m = desk();
        let f = front(&m);
        m.x.set_active(0);
        assert_eq!(f.read(), None);
        m.x.unreadable.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(f.read(), None);
    }

    #[test]
    fn an_answer_that_lags_the_window_manager_is_looked_up_again_after_it_goes_stale() {
        let m = desk();
        let f = front(&m);
        assert_eq!(f.read().as_deref(), Some("Gedit"));
        // the tree still says Gedit for a moment after the window manager moved to window 0x20
        m.x.set_active(0x20);
        m.x.stale_names.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(f.read().as_deref(), Some("Gedit"), "the tree has not caught up yet");
        m.x.stale_names.store(false, std::sync::atomic::Ordering::SeqCst);
        // within the freshness window the old answer stands; after it, the front is asked again
        f.lock().known.iter_mut().for_each(|k| k.2 -= FRESH * 2);
        assert_eq!(f.read().as_deref(), Some("Calc"));
    }

    #[test]
    fn a_hand_back_asks_the_window_manager_for_the_old_window_and_is_judged_by_the_active_window() {
        let m = desk();
        let f = front(&m);
        f.note_before(Some("Gedit"));
        m.x.set_active(0x20);
        assert!(f.hand_back("Gedit"));
        assert_eq!(*m.x.requests.lock().unwrap(), vec![0x10]);
        assert_eq!(m.x.active(), 0x10);
    }

    #[test]
    fn a_window_manager_that_refuses_an_application_is_a_refusal_and_nothing_else_is_tried() {
        let m = desk();
        let f = front(&m);
        f.note_before(Some("Gedit"));
        m.x.set_active(0x20);
        m.x.ignore_requests.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!f.hand_back("Gedit"), "focus-stealing prevention: the request is accepted and nothing happens");
        assert_eq!(m.x.requests.lock().unwrap().len(), 1, "one request, no second method");
        assert_eq!(m.x.active(), 0x20);
    }

    #[test]
    fn nothing_is_asked_for_a_window_that_is_gone_or_never_seen() {
        let m = desk();
        let f = front(&m);
        assert!(!f.hand_back("Gedit"), "never seen in front");
        f.note_before(Some("Gedit"));
        m.x.close(0x10);
        assert!(!f.hand_back("Gedit"));
        assert!(m.x.requests.lock().unwrap().is_empty());
    }

    #[test]
    fn the_monitor_over_this_desktop_hands_back_leaves_the_persons_own_switch_and_reports_a_third_app() {
        let t0 = Instant::now();
        let run = |act: &dyn Fn(&Mock)| {
            let m = desk();
            let f = Arc::new(front(&m));
            let mon = FocusMonitor::new_idle(f.clone());
            mon.set_restore(true);
            f.note_before(Some("Gedit"));
            mon.begin("Calc", 4, Some("Gedit"));
            mon.end();
            act(&m);
            mon.tick(t0 + Duration::from_millis(300));
            let out = (mon.take_events(), m.x.active(), m.x.requests.lock().unwrap().len());
            out
        };
        // the app the action was aimed at comes forward: given back
        let (ev, active, asks) = run(&|m| m.x.set_active(0x20));
        assert!(matches!(ev[0], FocusEvent::Stolen { .. }) && ev[1] == FocusEvent::Restored { seq: 4, to: "Gedit".into() }, "{ev:?}");
        assert_eq!((active, asks), (0x10, 1));
        // the person switched: not counted, not undone
        let (ev, active, asks) = run(&|m| { m.x.set_active(0x20); m.x.set_idle(Some(Duration::from_millis(30))); });
        assert_eq!(ev, vec![FocusEvent::UserTookOver { seq: 4 }]);
        assert_eq!((active, asks), (0x20, 0));
        // a third app: reported, left
        let (ev, active, asks) = run(&|m| m.x.set_active(0x30));
        assert!(matches!(ev.as_slice(), [FocusEvent::Stolen { to, .. }] if to == "Mail"), "{ev:?}");
        assert_eq!((active, asks), (0x30, 0));
    }
}
