//! Settle: after an action, wait for the app to go quiet.
//!
//! Built on the accessibility event stream (`Platform::subscribe`). Before the action the settler listens
//! for a short baseline window and remembers which *sources* fire (a clock, a blinking caret, a spinner):
//! those are noise and never count afterwards. After the action it waits until nothing but noise has
//! happened for the quiet period, or gives up at the cap. A backend that cannot subscribe does not wait,
//! and the report says so.
//!
//! The state machine takes its time and its events from the caller, so tests run on fake time.

use crate::{Event, EventKind};
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Silence that counts as "quiet".
pub const DEFAULT_QUIET_MS: u64 = 250;
/// Longest a settle may wait, however busy the app stays.
pub const DEFAULT_CAP_MS: u64 = 3000;
/// The most quiet time a caller can ask for.
pub const MAX_QUIET_MS: u64 = 2000;
/// Longest baseline window, however long the quiet period is.
const MAX_BASELINE_MS: u64 = 100;
/// How many distinct noisy sources one settle remembers (the app's strings are untrusted: bounded).
const MAX_NOISE_SOURCES: usize = 256;
/// Events held between the backend's thread and the waiter before more are dropped (a flooding app).
pub const EVENT_BUFFER: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleConfig {
    /// Silence that ends the wait. 0 turns settling off.
    pub quiet_ms: u64,
    /// Give up after this long.
    pub cap_ms: u64,
    /// How long to listen before the action, to learn what is already firing.
    pub baseline_ms: u64,
}

impl Default for SettleConfig {
    fn default() -> Self { Self::quiet(DEFAULT_QUIET_MS) }
}

impl SettleConfig {
    /// A config with this quiet period (clamped to `MAX_QUIET_MS`), the default cap, and a baseline
    /// window of half the quiet period (at most 100 ms).
    pub fn quiet(ms: u64) -> Self {
        let quiet_ms = ms.min(MAX_QUIET_MS);
        Self { quiet_ms, cap_ms: DEFAULT_CAP_MS.max(quiet_ms), baseline_ms: (quiet_ms / 2).min(MAX_BASELINE_MS) }
    }

    pub fn off() -> Self { Self { quiet_ms: 0, cap_ms: 0, baseline_ms: 0 } }
    pub fn is_off(&self) -> bool { self.quiet_ms == 0 }
    pub fn with_cap(mut self, ms: u64) -> Self { self.cap_ms = ms.max(self.quiet_ms); self }
}

/// Why a settle ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettleEnd {
    /// Nothing but known noise for the quiet period.
    Quiet,
    /// Still changing at the cap.
    Cap,
    /// The event stream ended before either.
    Closed,
    /// The backend cannot report events: nothing was waited for.
    Unsupported,
    /// Settling was turned off for this call.
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettleReport {
    pub end: SettleEnd,
    pub quiet_ms: u64,
    pub cap_ms: u64,
    /// How long the wait after the action took.
    pub waited_ms: u64,
    /// Events that counted (not from a baseline source).
    pub events: u64,
    /// Events from sources that were already firing before the action.
    pub ignored: u64,
    /// How many distinct such sources fired after the action.
    pub noisy_sources: usize,
}

impl SettleReport {
    fn bare(end: SettleEnd, cfg: &SettleConfig) -> Self {
        Self { end, quiet_ms: cfg.quiet_ms, cap_ms: cfg.cap_ms, waited_ms: 0, events: 0, ignored: 0, noisy_sources: 0 }
    }
    /// Nothing was waited for because the backend cannot report events.
    pub fn unsupported(cfg: &SettleConfig) -> Self { Self::bare(SettleEnd::Unsupported, cfg) }
    /// Nothing was waited for because settling was off.
    pub fn off() -> Self { Self::bare(SettleEnd::Off, &SettleConfig::off()) }
    /// What a backend that does not settle reports for `cfg` (off stays off).
    pub fn skipped(cfg: &SettleConfig) -> Self { if cfg.is_off() { Self::off() } else { Self::unsupported(cfg) } }

    /// Whether the app was seen to go quiet.
    pub fn settled(&self) -> bool { self.end == SettleEnd::Quiet }

    /// One line for the model, or nothing when settling was off.
    pub fn line(&self) -> Option<String> {
        let noise = if self.ignored > 0 {
            format!("; ignored {} event(s) from {} source(s) that were already firing", self.ignored, self.noisy_sources)
        } else { String::new() };
        Some(match self.end {
            SettleEnd::Off => return None,
            SettleEnd::Quiet => format!("settled: no change for {} ms (waited {} ms, {} event(s){noise})", self.quiet_ms, self.waited_ms, self.events),
            SettleEnd::Cap => format!("did not settle: still changing after {} ms ({} event(s){noise}); what follows may be mid-change", self.cap_ms, self.events),
            SettleEnd::Closed => format!("stopped waiting: the event stream ended after {} ms; what follows may be mid-change", self.waited_ms),
            SettleEnd::Unsupported => "not waited: this backend cannot report change events, so the app may still be changing".to_string(),
        })
    }
}

/// Outcome of waiting for one event.
pub enum Recv {
    Event(Event),
    Timeout,
    /// No more events will ever come.
    Closed,
}

/// Identity of a source of events. The value is left out on purpose: a clock's value changes every tick.
fn source_key(e: &Event) -> String {
    format!("{:?}|{}|{}|{}", e.kind, e.id.as_deref().unwrap_or(""), e.role.as_deref().unwrap_or(""), e.title.as_deref().unwrap_or(""))
}

pub struct Settler {
    cfg: SettleConfig,
    noise: HashSet<String>,
    seen_noise: HashSet<String>,
    events: u64,
    ignored: u64,
}

impl Settler {
    pub fn new(cfg: SettleConfig) -> Self {
        Self { cfg, noise: HashSet::new(), seen_noise: HashSet::new(), events: 0, ignored: 0 }
    }

    /// Remember that this source was firing before the action.
    pub fn learn(&mut self, e: &Event) {
        // an overflow marker is not a source: it says events were lost, so it always counts
        if e.kind != EventKind::Overflow && self.noise.len() < MAX_NOISE_SOURCES { self.noise.insert(source_key(e)); }
    }

    /// Count an event seen after the action. True if it is activity, false if it is baseline noise.
    pub fn note(&mut self, e: &Event) -> bool {
        let key = source_key(e);
        if e.kind != EventKind::Overflow && self.noise.contains(&key) {
            self.ignored += 1;
            if self.seen_noise.len() < MAX_NOISE_SOURCES { self.seen_noise.insert(key); }
            false
        } else {
            self.events += 1;
            true
        }
    }

    /// Listen for the baseline window. `now` is milliseconds on any steady clock.
    pub fn baseline_with(&mut self, mut recv: impl FnMut(Duration) -> Recv, mut now: impl FnMut() -> u64) {
        let start = now();
        loop {
            let t = now().saturating_sub(start);
            if t >= self.cfg.baseline_ms { return; }
            match recv(Duration::from_millis(self.cfg.baseline_ms - t)) {
                Recv::Event(e) => self.learn(&e),
                Recv::Timeout => {}
                Recv::Closed => return,
            }
        }
    }

    /// Wait for quiet, starting now: the quiet timer starts at the action's return, and each event that
    /// is not noise restarts it. Ends at the quiet period, the cap, or the end of the stream.
    pub fn wait_with(mut self, mut recv: impl FnMut(Duration) -> Recv, mut now: impl FnMut() -> u64) -> SettleReport {
        let start = now();
        let mut last = start;
        let mut strikes = 0u32;
        let end = loop {
            let t = now();
            if t.saturating_sub(last) >= self.cfg.quiet_ms { break SettleEnd::Quiet; }
            if t.saturating_sub(start) >= self.cfg.cap_ms { break SettleEnd::Cap; }
            let until = (last + self.cfg.quiet_ms).min(start + self.cfg.cap_ms).saturating_sub(t).max(1);
            match recv(Duration::from_millis(until)) {
                Recv::Event(e) => { strikes = 0; if self.note(&e) { last = now(); } }
                Recv::Closed => break SettleEnd::Closed,
                Recv::Timeout => {
                    // a wait that comes back at once, again and again, means the stream is gone and the
                    // receiver cannot say so: stop rather than spin until the cap
                    if until >= 2 && now() == t { strikes += 1; if strikes >= 3 { break SettleEnd::Closed; } } else { strikes = 0; }
                }
            }
        };
        SettleReport {
            end,
            quiet_ms: self.cfg.quiet_ms,
            cap_ms: self.cfg.cap_ms,
            waited_ms: now().saturating_sub(start),
            events: self.events,
            ignored: self.ignored,
            noisy_sources: self.seen_noise.len(),
        }
    }

    /// `baseline_with` on the real clock.
    pub fn baseline(&mut self, recv: impl FnMut(Duration) -> Recv) {
        let t0 = Instant::now();
        self.baseline_with(recv, move || t0.elapsed().as_millis() as u64);
    }

    /// `wait_with` on the real clock.
    pub fn wait(self, recv: impl FnMut(Duration) -> Recv) -> SettleReport {
        let t0 = Instant::now();
        self.wait_with(recv, move || t0.elapsed().as_millis() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::VecDeque;

    /// Fake time and a scripted stream: events arrive at the given millisecond.
    struct Script { now: Cell<u64>, queue: std::cell::RefCell<VecDeque<(u64, Event)>>, close_at: Option<u64> }

    impl Script {
        fn new(events: Vec<(u64, Event)>) -> Self { Self { now: Cell::new(0), queue: std::cell::RefCell::new(events.into()), close_at: None } }
        fn closing_at(mut self, ms: u64) -> Self { self.close_at = Some(ms); self }
        fn recv(&self, timeout: Duration) -> Recv {
            let deadline = self.now.get() + timeout.as_millis() as u64;
            let next = self.queue.borrow().front().map(|(at, _)| *at);
            if let Some(at) = next.filter(|at| *at <= deadline) {
                self.now.set(self.now.get().max(at));
                return Recv::Event(self.queue.borrow_mut().pop_front().unwrap().1);
            }
            if let Some(c) = self.close_at.filter(|c| *c <= deadline) {
                self.now.set(self.now.get().max(c));
                return Recv::Closed;
            }
            self.now.set(deadline);
            Recv::Timeout
        }
        fn clock(&self) -> u64 { self.now.get() }
    }

    fn ev(kind: EventKind, id: &str) -> Event { Event::new("App", kind).with_id(id) }
    fn value(id: &str) -> Event { ev(EventKind::ValueChanged, id) }

    fn run(cfg: SettleConfig, before: Vec<(u64, Event)>, after: Vec<(u64, Event)>) -> SettleReport {
        let mut s = Settler::new(cfg);
        let b = Script::new(before);
        s.baseline_with(|d| b.recv(d), || b.clock());
        let a = Script::new(after);
        s.wait_with(|d| a.recv(d), || a.clock())
    }

    #[test]
    fn a_quiet_app_settles_after_exactly_the_quiet_period() {
        let r = run(SettleConfig::quiet(250), vec![], vec![]);
        assert_eq!((r.end, r.waited_ms, r.events), (SettleEnd::Quiet, 250, 0));
    }

    #[test]
    fn each_event_restarts_the_quiet_timer() {
        let r = run(SettleConfig::quiet(250), vec![], vec![(100, value("0.1")), (300, value("0.1"))]);
        assert_eq!((r.end, r.waited_ms, r.events), (SettleEnd::Quiet, 550, 2), "quiet is counted from the last event, not the first");
    }

    #[test]
    fn a_source_that_was_firing_before_the_action_is_ignored() {
        // a clock ticking every 100 ms before and after the action
        let before: Vec<_> = (1..=1).map(|i| (i * 40, value("0.9"))).collect();
        let after: Vec<_> = (1..=30).map(|i| (i * 100, value("0.9"))).collect();
        let r = run(SettleConfig::quiet(250), before, after);
        assert_eq!(r.end, SettleEnd::Quiet, "{r:?}");
        assert_eq!(r.waited_ms, 250, "the clock never restarted the timer");
        assert_eq!((r.events, r.noisy_sources), (0, 1));
        assert!(r.ignored >= 2);
    }

    #[test]
    fn noise_is_per_source_so_a_real_change_still_counts() {
        let r = run(SettleConfig::quiet(250), vec![(10, value("0.9"))], vec![(100, value("0.9")), (200, value("0.1")), (300, value("0.9"))]);
        assert_eq!(r.events, 1, "only the element that was not firing before counts");
        assert_eq!(r.waited_ms, 450, "quiet counted from the real change at 200");
    }

    #[test]
    fn the_source_is_the_kind_and_element_not_the_value() {
        let tick = |v: &str| ev(EventKind::ValueChanged, "0.9").with_value(v);
        let r = run(SettleConfig::quiet(250), vec![(10, tick("12:00"))], vec![(100, tick("12:01"))]);
        assert_eq!((r.events, r.ignored), (0, 1));
        // the same element firing another kind of event is a different source
        let r = run(SettleConfig::quiet(250), vec![(10, tick("x"))], vec![(100, ev(EventKind::TitleChanged, "0.9"))]);
        assert_eq!(r.events, 1);
    }

    #[test]
    fn a_busy_app_is_cut_off_at_the_cap() {
        let after: Vec<_> = (1..=100).map(|i| (i * 100, value("0.1"))).collect();
        let r = run(SettleConfig::quiet(250), vec![], after);
        assert_eq!((r.end, r.waited_ms), (SettleEnd::Cap, 3000));
        assert!(r.line().unwrap().contains("did not settle"));
    }

    #[test]
    fn the_cap_is_never_below_the_quiet_period() {
        let c = SettleConfig::quiet(2000).with_cap(10);
        assert_eq!(c.cap_ms, 2000);
        assert_eq!(SettleConfig::quiet(99_999).quiet_ms, MAX_QUIET_MS);
    }

    #[test]
    fn overflow_always_counts_as_activity() {
        let o = Event::new("App", EventKind::Overflow);
        let r = run(SettleConfig::quiet(250), vec![(10, o.clone())], vec![(100, o)]);
        assert_eq!(r.events, 1, "events were lost, so something is happening even if the source looks like noise");
    }

    #[test]
    fn only_events_in_the_baseline_window_teach_noise() {
        let cfg = SettleConfig::quiet(250); // baseline 100 ms
        assert_eq!(cfg.baseline_ms, 100);
        let r = run(cfg, vec![(150, value("0.9"))], vec![(100, value("0.9"))]);
        assert_eq!(r.events, 1, "an event after the baseline window is not known noise");
    }

    #[test]
    fn a_closed_stream_ends_the_wait() {
        let a = Script::new(vec![(50, value("0.1"))]).closing_at(100);
        let r = Settler::new(SettleConfig::quiet(250)).wait_with(|d| a.recv(d), || a.clock());
        assert_eq!((r.end, r.waited_ms), (SettleEnd::Closed, 100));
    }

    #[test]
    fn a_receiver_that_cannot_wait_does_not_spin_to_the_cap() {
        let calls = Cell::new(0u32);
        let r = Settler::new(SettleConfig::quiet(250)).wait_with(|_| { calls.set(calls.get() + 1); Recv::Timeout }, || 0);
        assert_eq!(r.end, SettleEnd::Closed);
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn noise_memory_is_bounded() {
        let mut s = Settler::new(SettleConfig::quiet(250));
        for i in 0..10_000 { s.learn(&value(&format!("0.{i}"))); }
        assert_eq!(s.noise.len(), MAX_NOISE_SOURCES);
    }

    #[test]
    fn the_report_line_says_what_happened() {
        let cfg = SettleConfig::quiet(250);
        assert_eq!(SettleReport::off().line(), None);
        assert!(SettleReport::unsupported(&cfg).line().unwrap().starts_with("not waited"));
        let r = run(cfg, vec![(10, value("0.9"))], vec![(100, value("0.9")), (120, value("0.1"))]);
        let l = r.line().unwrap();
        assert!(l.starts_with("settled: no change for 250 ms") && l.contains("1 event(s)") && l.contains("ignored 1 event(s) from 1 source(s)"), "{l}");
        assert!(SettleReport::skipped(&SettleConfig::off()).end == SettleEnd::Off);
    }
}
