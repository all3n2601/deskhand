//! Telling "the person pressed Escape twice" from everything else a key can do.
//!
//! Like `focus.rs` this is a state machine with no clock, no OS calls and no threads: a backend that can
//! read the hardware key state (macOS: polling `CGEventSourceKeyState`, no event tap and no extra
//! permission to ask for) feeds it one sample at a time and acts on the answer. The rules:
//! - A *press* is the key going from up to down. A key that is merely held down is one press however
//!   long it stays down: auto-repeat does not change the key state, so it cannot look like two.
//! - Two presses begin at most `WINDOW` apart stop the session. The window runs from the first press to
//!   the second, not from the first release.
//! - A press that is held longer than `MAX_TAP` before it is let go is a hold, not a tap, and does not
//!   count as the first of the two. (Holding Escape to leave something, then pressing it again, is not a stop.)
//! - Two "presses" less than `BOUNCE` apart are one (a sampler that sees the key flicker, a worn switch).
//! - The first sample only says where the key is; it is never a press, so a key already down when the
//!   sampler starts does not count.
//! - After a stop the detector starts over: a stop needs two fresh presses every time.
use std::time::{Duration, Instant};

/// From the first press to the second.
pub const WINDOW: Duration = Duration::from_millis(500);
/// A press held longer than this before release is a hold, not a tap.
pub const MAX_TAP: Duration = Duration::from_millis(400);
/// Presses closer than this are one press.
pub const BOUNCE: Duration = Duration::from_millis(30);

#[derive(Debug, Clone, Default)]
pub struct StopDetector {
    /// Whether the key was down at the last sample (`None` before the first).
    down: Option<bool>,
    /// When the current press began, while the key is down.
    down_since: Option<Instant>,
    /// When the last accepted press began, if it was a tap that may still be the first of two.
    first: Option<Instant>,
    /// When the last accepted press began (tap or not), for the bounce rule.
    last_press: Option<Instant>,
}

impl StopDetector {
    pub fn new() -> Self { Self::default() }

    /// One look at the key. `true` = this was the second press: stop now.
    pub fn sample(&mut self, now: Instant, escape_down: bool) -> bool {
        let was = self.down.replace(escape_down);
        match (was, escape_down) {
            (Some(false), true) => self.pressed(now),
            (Some(true), false) => { self.released(now); false }
            // the first sample only says where the key is. One that finds it already down is a key held from before
            // we looked: not a press, and its release is judged a hold because `down_since` is unknown.
            _ => false,
        }
    }

    fn pressed(&mut self, now: Instant) -> bool {
        self.down_since = Some(now);
        if self.last_press.is_some_and(|p| now.saturating_duration_since(p) < BOUNCE) {
            return false; // the same press, seen twice
        }
        self.last_press = Some(now);
        match self.first.take() {
            Some(first) if now.saturating_duration_since(first) <= WINDOW => {
                *self = Self { down: self.down, down_since: self.down_since, first: None, last_press: None };
                true
            }
            _ => {
                self.first = Some(now);
                false
            }
        }
    }

    fn released(&mut self, now: Instant) {
        let held = self.down_since.take().map(|s| now.saturating_duration_since(s));
        // unknown start (down before we looked) or held too long: a hold, not a tap
        if held.is_none_or(|h| h > MAX_TAP) {
            self.first = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    /// Feed (ms since start, key down) samples; returns the times at which a stop fired.
    fn run(samples: &[(u64, bool)]) -> Vec<u64> {
        let t0 = Instant::now();
        let mut d = StopDetector::new();
        samples.iter().filter(|(t, down)| d.sample(t0 + MS(*t), *down)).map(|(t, _)| *t).collect()
    }

    /// A tap: down at `at`, up `held` ms later.
    fn tap(at: u64, held: u64) -> [(u64, bool); 2] { [(at, true), (at + held, false)] }

    fn seq(parts: &[&[(u64, bool)]]) -> Vec<(u64, bool)> { parts.iter().flat_map(|p| p.iter().copied()).collect() }

    #[test]
    fn two_quick_presses_stop_on_the_second_press_not_its_release() {
        let s = seq(&[&[(0, false)], &tap(100, 60), &tap(260, 60)]);
        assert_eq!(run(&s), vec![260]);
    }

    #[test]
    fn one_press_alone_never_stops() {
        assert!(run(&seq(&[&[(0, false)], &tap(100, 60), &[(5_000, false)]])).is_empty());
    }

    #[test]
    fn two_presses_further_apart_than_the_window_are_two_single_presses() {
        let s = seq(&[&[(0, false)], &tap(100, 60), &tap(100 + 501, 60)]);
        assert!(run(&s).is_empty(), "501 ms apart");
        // ...and the second one starts a new pair, so a third soon after it does stop
        let s = seq(&[&[(0, false)], &tap(100, 60), &tap(601, 60), &tap(760, 60)]);
        assert_eq!(run(&s), vec![760]);
        // exactly on the window is still inside it
        let s = seq(&[&[(0, false)], &tap(100, 60), &tap(600, 60)]);
        assert_eq!(run(&s), vec![600]);
    }

    #[test]
    fn a_key_held_down_is_one_press_however_long_and_never_a_stop() {
        // auto-repeat does not change the key state: down, down, down ... then up
        let mut s = vec![(0, false)];
        s.extend((1..=200).map(|i| (i * 25, true))); // 5 s down
        s.push((5_100, false));
        assert!(run(&s).is_empty());
    }

    #[test]
    fn a_long_hold_does_not_count_as_the_first_of_two() {
        // held 450 ms (> MAX_TAP), released, then pressed again inside the window
        let s = seq(&[&[(0, false)], &tap(100, 450), &tap(560, 60)]);
        assert!(run(&s).is_empty(), "a hold followed by a tap is not a double press");
        // held exactly MAX_TAP is still a tap
        let s = seq(&[&[(0, false)], &tap(100, 400), &tap(520, 60)]);
        assert_eq!(run(&s), vec![520]);
    }

    #[test]
    fn a_key_already_down_when_sampling_starts_is_not_a_press() {
        // down at the first sample, released, then ONE press: not two
        let s = seq(&[&[(0, true)], &[(40, false)], &tap(120, 60)]);
        assert!(run(&s).is_empty());
        // but that same start followed by two real presses does stop
        let s = seq(&[&[(0, true)], &[(40, false)], &tap(120, 60), &tap(260, 60)]);
        assert_eq!(run(&s), vec![260]);
    }

    #[test]
    fn a_flicker_inside_the_bounce_time_is_one_press() {
        // down, up, down again 20 ms after the first press began, up
        let s = vec![(0, false), (100, true), (110, false), (120, true), (180, false)];
        assert!(run(&s).is_empty(), "one press seen twice");
        // 30 ms apart is two presses
        let s = vec![(0, false), (100, true), (110, false), (130, true), (180, false)];
        assert_eq!(run(&s), vec![130]);
    }

    #[test]
    fn after_a_stop_two_fresh_presses_are_needed_again() {
        let s = seq(&[&[(0, false)], &tap(100, 50), &tap(250, 50), &tap(400, 50)]);
        assert_eq!(run(&s), vec![250], "the third press right after is only a first press");
        let s = seq(&[&[(0, false)], &tap(100, 50), &tap(250, 50), &tap(400, 50), &tap(550, 50)]);
        assert_eq!(run(&s), vec![250, 550]);
    }

    #[test]
    fn a_pause_in_sampling_longer_than_the_window_cannot_join_two_presses() {
        // the sampler was suspended (laptop lid): the second sample comes long after the first
        let s = seq(&[&[(0, false)], &[(100, true)], &[(90_000, false)], &tap(90_050, 50)]);
        assert!(run(&s).is_empty(), "the first press was held across the pause, so it is a hold");
    }
}
