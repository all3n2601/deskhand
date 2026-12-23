//! The thread that runs a [`FocusWatch`] against a real desktop, for the backends that read the front app
//! cheaply (Windows and Linux X11). macOS has its own copy of this loop in its crate; the rules are all in
//! `focus.rs`, this file only gives them a clock, a thread and a way to ask the platform three questions.
//!
//! The thread sleeps until an action begins, samples the front every [`SAMPLE`] while the action's window
//! is open, and goes back to sleep when the window closes, so an idle process spends nothing on it. A
//! backend that cannot read the front (no X11, no window manager) never starts one.
//!
//! The hand-back is the one place this file adds a rule of its own: **the person is looked for again right
//! before the front is touched.** `FocusWatch::sample` judged idleness a moment earlier, and the answer can
//! be stale by the time the platform call is made (a typist's next keystroke would land in the wrong app).
//! If the person is no longer idle, nothing is sent and the window closes as `UserTookOver`.
use crate::focus::{FocusCommand, FocusEvent, FocusWatch};
use crate::input::idle_enough;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How often the front is read while an action's window is open.
pub const SAMPLE: Duration = Duration::from_millis(15);

/// What a backend tells the monitor. Every call must be cheap (the front is read ~65 times a second while an
/// action's window is open) and must not block on the application being watched.
pub trait FrontSource: Send + Sync + 'static {
    /// The front app, spelled exactly as `Platform::frontmost` spells it (the engine hands the monitor that
    /// spelling as the "before" app and the two are compared as strings). `None`: cannot tell.
    fn front(&self) -> Option<String>;
    /// How long the *person* has been away from the keyboard and mouse. Input the backend itself sent must
    /// not count as theirs. `None`: cannot tell (then a steal is reported but never handed back).
    fn idle(&self) -> Option<Duration>;
    /// Bring the app named by `identity` (a value `front` gave) back to the front by the means the OS allows,
    /// and say whether it is in front now: judged by reading the front afterwards, not by what the call
    /// returned. A backend refuses (returns `false`) rather than use a trick the OS does not sanction.
    fn hand_back(&self, identity: &str) -> bool;
}

struct Inner {
    watch: Mutex<FocusWatch>,
    cv: Condvar,
    closed: AtomicBool,
    src: Arc<dyn FrontSource>,
}

pub struct FocusMonitor {
    inner: Arc<Inner>,
}

impl FocusMonitor {
    /// A monitor over `src`, with its thread running (asleep until `begin`).
    pub fn spawn(src: Arc<dyn FrontSource>) -> Self {
        let m = Self::new_idle(src);
        let inner = Arc::clone(&m.inner);
        if std::thread::Builder::new().name("deskhand-focus".into()).spawn(move || run(inner)).is_err() {
            // no thread: the monitor still answers, it just never samples (events stay empty)
            m.inner.closed.store(true, Ordering::SeqCst);
        }
        m
    }

    /// A monitor without a thread: the caller drives it with [`FocusMonitor::tick`]. For tests.
    pub fn new_idle(src: Arc<dyn FrontSource>) -> Self {
        Self { inner: Arc::new(Inner { watch: Mutex::new(FocusWatch::new(false)), cv: Condvar::new(), closed: AtomicBool::new(false), src }) }
    }

    fn lock(&self) -> MutexGuard<'_, FocusWatch> { self.inner.watch.lock().unwrap_or_else(|p| p.into_inner()) }

    /// An action on `app` is about to run with `before` in front.
    pub fn begin(&self, app: &str, seq: u64, before: Option<&str>) {
        self.lock().begin(seq, app, before, Instant::now());
        self.inner.cv.notify_all();
    }

    /// The action returned.
    pub fn end(&self) { self.lock().end(Instant::now()); }

    /// Action `seq` returned: its window and no other runs on for the grace period (actions on different apps overlap, F5).
    pub fn end_seq(&self, seq: u64) { self.lock().end_seq(seq, Instant::now()); }

    /// The open windows as (action number, returned), for a test.
    pub fn open_windows(&self) -> Vec<(u64, bool)> { self.lock().open_windows() }

    pub fn take_events(&self) -> Vec<FocusEvent> { self.lock().take_events() }

    pub fn set_restore(&self, on: bool) { self.lock().set_restore(on); }

    /// One sample at `now`, the work the thread does every [`SAMPLE`]. Public so a test can run it with a
    /// made-up clock.
    pub fn tick(&self, now: Instant) { step(&self.inner, now) }
}

impl Drop for FocusMonitor {
    fn drop(&mut self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        self.inner.cv.notify_all();
    }
}

fn step(inner: &Inner, now: Instant) {
    let front = inner.src.front();
    let idle = inner.src.idle();
    let cmd = inner.watch.lock().unwrap_or_else(|p| p.into_inner()).sample(now, front.as_deref(), idle);
    let Some(FocusCommand::Restore(who)) = cmd else { return };
    // the person is looked for once more, right before the front is touched (an unreadable idle time is not "idle")
    match inner.src.idle() {
        Some(d) if idle_enough(Some(d.as_secs_f64())) => {}
        _ => {
            inner.watch.lock().unwrap_or_else(|p| p.into_inner()).abandon_restore();
            return;
        }
    }
    let ok = inner.src.hand_back(&who);
    inner.watch.lock().unwrap_or_else(|p| p.into_inner()).restore_result(ok);
}

fn run(inner: Arc<Inner>) {
    loop {
        {
            let mut g = inner.watch.lock().unwrap_or_else(|p| p.into_inner());
            while !g.is_active(Instant::now()) {
                if inner.closed.load(Ordering::SeqCst) { return; }
                g = inner.cv.wait(g).unwrap_or_else(|p| p.into_inner());
            }
        }
        if inner.closed.load(Ordering::SeqCst) { return; }
        std::thread::sleep(SAMPLE);
        step(&inner, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::focus::GRACE;

    /// A desktop in a box: who is in front, how long the person has been idle, whether the OS lets us hand the
    /// front back, and every hand-back we were asked for.
    struct Desk {
        front: Mutex<Option<String>>,
        idle: Mutex<Option<Duration>>,
        allows_hand_back: AtomicBool,
        asked: Mutex<Vec<String>>,
    }

    impl Desk {
        fn new(front: &str) -> Arc<Self> {
            Arc::new(Self { front: Mutex::new(Some(front.into())), idle: Mutex::new(Some(Duration::from_secs(60))), allows_hand_back: AtomicBool::new(true), asked: Mutex::new(vec![]) })
        }
        fn set_front(&self, f: &str) { *self.front.lock().unwrap() = Some(f.into()); }
        fn set_idle(&self, i: Option<Duration>) { *self.idle.lock().unwrap() = i; }
    }

    impl FrontSource for Desk {
        fn front(&self) -> Option<String> { self.front.lock().unwrap().clone() }
        fn idle(&self) -> Option<Duration> { *self.idle.lock().unwrap() }
        fn hand_back(&self, identity: &str) -> bool {
            self.asked.lock().unwrap().push(identity.into());
            if self.allows_hand_back.load(Ordering::SeqCst) { self.set_front(identity); true } else { false }
        }
    }

    const MS: fn(u64) -> Duration = Duration::from_millis;

    fn monitor(desk: &Arc<Desk>, restore: bool) -> (FocusMonitor, Instant) {
        let m = FocusMonitor::new_idle(desk.clone());
        m.set_restore(restore);
        let t0 = Instant::now();
        m.begin("Zen", 3, desk.front().as_deref());
        (m, t0)
    }

    #[test]
    fn an_app_that_comes_forward_after_the_action_is_a_steal_and_the_front_goes_back() {
        let desk = Desk::new("Notes");
        let (m, t0) = monitor(&desk, true);
        m.end();
        m.tick(t0 + MS(10));
        desk.set_front("Zen");
        m.tick(t0 + MS(30));
        assert_eq!(*desk.asked.lock().unwrap(), vec!["Notes".to_string()]);
        m.tick(t0 + MS(45));
        let ev = m.take_events();
        assert!(matches!(ev[0], FocusEvent::Stolen { seq: 3, .. }), "{ev:?}");
        assert_eq!(ev[1], FocusEvent::Restored { seq: 3, to: "Notes".into() });
        assert_eq!(ev.len(), 2, "{ev:?}");
    }

    #[test]
    fn a_change_of_front_the_person_made_is_neither_counted_nor_undone() {
        let desk = Desk::new("Notes");
        let (m, t0) = monitor(&desk, true);
        m.end();
        // they clicked Zen themselves: the input idle time is only 40 ms, long after the action began
        desk.set_front("Zen");
        desk.set_idle(Some(MS(40)));
        m.tick(t0 + MS(400));
        assert_eq!(m.take_events(), vec![FocusEvent::UserTookOver { seq: 3 }]);
        assert!(desk.asked.lock().unwrap().is_empty(), "never handed back to someone who just switched on purpose");
    }

    #[test]
    fn a_third_app_is_reported_but_left_alone() {
        let desk = Desk::new("Notes");
        let (m, t0) = monitor(&desk, true);
        m.end();
        desk.set_front("Calendar");
        m.tick(t0 + MS(200));
        let ev = m.take_events();
        assert!(matches!(ev.as_slice(), [FocusEvent::Stolen { to, .. }] if to == "Calendar"), "{ev:?}");
        assert!(desk.asked.lock().unwrap().is_empty(), "only the action's own app is handed back");
    }

    #[test]
    fn a_hand_back_the_os_refuses_is_a_failure_not_a_retry_loop() {
        let desk = Desk::new("Notes");
        desk.allows_hand_back.store(false, Ordering::SeqCst);
        let (m, t0) = monitor(&desk, true);
        m.end();
        desk.set_front("Zen");
        for i in 1..20 { m.tick(t0 + MS(100 + i * 15)); }
        let ev = m.take_events();
        assert!(ev.contains(&FocusEvent::RestoreFailed { seq: 3, to: "Notes".into() }), "{ev:?}");
        assert_eq!(desk.asked.lock().unwrap().len(), 1, "one attempt per steal: a refused app is not fought");
    }

    #[test]
    fn the_person_is_looked_for_again_right_before_the_front_is_touched() {
        let desk = Desk::new("Notes");
        // the person's idle time reads 60 s on the sample and 20 ms by the time the hand-back is about to be sent
        struct Typist { desk: Arc<Desk>, reads: Mutex<u32> }
        impl FrontSource for Typist {
            fn front(&self) -> Option<String> { self.desk.front() }
            fn idle(&self) -> Option<Duration> {
                let mut r = self.reads.lock().unwrap();
                *r += 1;
                Some(if *r <= 1 { Duration::from_secs(60) } else { MS(20) })
            }
            fn hand_back(&self, i: &str) -> bool { self.desk.hand_back(i) }
        }
        let src = Arc::new(Typist { desk: desk.clone(), reads: Mutex::new(0) });
        let m = FocusMonitor::new_idle(src);
        m.set_restore(true);
        let t0 = Instant::now();
        m.begin("Zen", 3, Some("Notes"));
        m.end();
        desk.set_front("Zen");
        m.tick(t0 + MS(100));
        assert!(desk.asked.lock().unwrap().is_empty(), "they started typing between the sample and the hand-back: nothing is sent");
        let ev = m.take_events();
        assert!(matches!(ev[0], FocusEvent::Stolen { .. }), "{ev:?}");
        assert_eq!(ev[1], FocusEvent::UserTookOver { seq: 3 }, "{ev:?}");
        assert_eq!(ev.len(), 2, "{ev:?}");
    }

    #[test]
    fn an_idle_time_that_cannot_be_read_never_hands_back() {
        let desk = Desk::new("Notes");
        desk.set_idle(None);
        let (m, t0) = monitor(&desk, true);
        m.end();
        desk.set_front("Zen");
        m.tick(t0 + MS(100));
        assert!(desk.asked.lock().unwrap().is_empty());
        assert!(matches!(m.take_events()[0], FocusEvent::Stolen { .. }), "still reported");
    }

    #[test]
    fn with_restore_off_a_steal_is_only_reported() {
        let desk = Desk::new("Notes");
        let (m, t0) = monitor(&desk, false);
        m.end();
        desk.set_front("Zen");
        m.tick(t0 + MS(100));
        assert!(desk.asked.lock().unwrap().is_empty());
        assert_eq!(m.take_events().len(), 1);
    }

    #[test]
    fn nothing_happens_after_the_window_closes() {
        let desk = Desk::new("Notes");
        let (m, t0) = monitor(&desk, true);
        m.end();
        desk.set_front("Zen");
        m.tick(t0 + GRACE + MS(500));
        assert!(m.take_events().is_empty());
        assert!(desk.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn the_thread_samples_while_a_window_is_open_and_stops_with_the_monitor() {
        let desk = Desk::new("Notes");
        let m = FocusMonitor::spawn(desk.clone());
        m.set_restore(true);
        m.begin("Zen", 9, Some("Notes"));
        desk.set_front("Zen");
        m.end();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !desk.asked.lock().unwrap().contains(&"Notes".to_string()) { std::thread::sleep(MS(5)); }
        assert_eq!(*desk.asked.lock().unwrap(), vec!["Notes".to_string()], "the real thread noticed and handed the front back");
        drop(m); // must not hang or leave the thread spinning
    }
}
