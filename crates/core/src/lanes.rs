//! F5: one app takes one action at a time.
//!
//! Once an action's platform call is made without the hub lock, two actions on the same app could otherwise run in it together
//! (two keystrokes interleaved, a press landing between another action's write and its read-back). A lane is the queue that stops
//! that: `Lanes::acquire` waits, without the hub lock, until every earlier action on the app has ended, in arrival order. Actions on
//! different apps never wait for each other.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// The lane an action takes, after its app's own, when it uses something every app shares (the keyboard focus, the pointer, the
/// front: `LiveSource::uses_front`). The name starts with NUL, which no app name can.
pub const FRONT_LANE: &str = "\u{0}front";

struct Lane {
    /// The next ticket to hand out, and the ticket whose turn it is.
    next: u64,
    serving: u64,
    /// Tickets whose holder gave up waiting (`acquire_within`): skipped when their turn comes.
    gave_up: std::collections::HashSet<u64>,
}

#[derive(Default)]
pub struct Lanes {
    lanes: Mutex<HashMap<String, Lane>>,
    turn: Condvar,
    waits: AtomicU64,
    front_waits: AtomicU64,
}

/// A turn on one app's lane, until dropped (also when the thread panics).
pub struct LaneGuard {
    lanes: Arc<Lanes>,
    key: String,
}

impl Lanes {
    pub fn new() -> Arc<Self> { Arc::new(Self::default()) }

    fn state(&self) -> std::sync::MutexGuard<'_, HashMap<String, Lane>> { self.lanes.lock().unwrap_or_else(|p| p.into_inner()) }

    /// Wait for this app's turn. Blocks while an earlier action on the same app is running or queued; returns at once on an idle lane.
    pub fn acquire(self: &Arc<Self>, key: &str) -> LaneGuard {
        let mut lanes = self.state();
        let lane = lanes.entry(key.to_string()).or_insert(Lane { next: 0, serving: 0, gave_up: Default::default() });
        let ticket = lane.next;
        lane.next += 1;
        if lane.serving != ticket { (if key == FRONT_LANE { &self.front_waits } else { &self.waits }).fetch_add(1, Ordering::Relaxed); }
        while lanes.get(key).is_some_and(|l| l.serving != ticket) {
            lanes = self.turn.wait(lanes).unwrap_or_else(|p| p.into_inner());
        }
        LaneGuard { lanes: Arc::clone(self), key: key.to_string() }
    }

    /// `acquire`, but giving up after `limit`: `None` if the turn did not come in time (the ticket is dropped from the queue and
    /// nobody behind it waits for it). For the person's call that must not wait for a hung app forever.
    pub fn acquire_within(self: &Arc<Self>, key: &str, limit: std::time::Duration) -> Option<LaneGuard> {
        let deadline = std::time::Instant::now() + limit;
        let mut lanes = self.state();
        let lane = lanes.entry(key.to_string()).or_insert(Lane { next: 0, serving: 0, gave_up: Default::default() });
        let ticket = lane.next;
        lane.next += 1;
        if lane.serving != ticket { (if key == FRONT_LANE { &self.front_waits } else { &self.waits }).fetch_add(1, Ordering::Relaxed); }
        loop {
            if lanes.get(key).is_none_or(|l| l.serving == ticket) { return Some(LaneGuard { lanes: Arc::clone(self), key: key.to_string() }); }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                if let Some(l) = lanes.get_mut(key) { l.gave_up.insert(ticket); }
                return None;
            }
            lanes = self.turn.wait_timeout(lanes, left).unwrap_or_else(|p| p.into_inner()).0;
        }
    }

    /// How many `acquire`s had to wait for an earlier action on the same app.
    pub fn waits(&self) -> u64 { self.waits.load(Ordering::Relaxed) }

    /// How many `acquire`s of the front lane (`FRONT_LANE`) had to wait for an earlier action that uses the front.
    pub fn front_waits(&self) -> u64 { self.front_waits.load(Ordering::Relaxed) }

    /// How many actions are running or queued on `key` now (for tests and status).
    pub fn depth(&self, key: &str) -> u64 { self.state().get(key).map_or(0, |l| l.next - l.serving) }
}

impl Drop for LaneGuard {
    fn drop(&mut self) {
        let mut lanes = self.lanes.state();
        if let Some(l) = lanes.get_mut(&self.key) {
            l.serving += 1;
            while l.gave_up.remove(&l.serving) { l.serving += 1; } // a waiter that gave up has no turn to take
            if l.serving == l.next { lanes.remove(&self.key); }
        }
        self.lanes.turn.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn the_same_key_takes_turns_in_arrival_order_and_other_keys_do_not_wait() {
        let lanes = Lanes::new();
        let first = lanes.acquire("a");
        let (tx, rx) = mpsc::channel();
        let mut threads = vec![];
        for n in 0..3 {
            let (l, tx) = (Arc::clone(&lanes), tx.clone());
            threads.push(std::thread::spawn(move || {
                let _g = l.acquire("a");
                tx.send(n).unwrap();
            }));
            while lanes_depth(&lanes) < n + 2 { std::thread::yield_now(); } // arrival order is the order they are started in
        }
        let _other = lanes.acquire("b"); // does not wait for "a"
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err(), "nobody runs while the first holds the lane");
        drop(first);
        let got: Vec<_> = (0..3).map(|_| rx.recv_timeout(Duration::from_secs(10)).unwrap()).collect();
        assert_eq!(got, vec![0, 1, 2]);
        for t in threads { t.join().unwrap(); }
        assert_eq!(lanes.waits(), 3);
        assert_eq!(lanes.depth("a"), 0);
    }

    fn lanes_depth(l: &Arc<Lanes>) -> u64 { l.depth("a") }

    #[test]
    fn a_waiter_that_gives_up_is_skipped_and_does_not_hold_up_those_behind_it() {
        let lanes = Lanes::new();
        let first = lanes.acquire("a");
        assert!(lanes.acquire_within("a", Duration::from_millis(30)).is_none(), "the first still holds the turn");
        let (tx, rx) = mpsc::channel();
        let l = Arc::clone(&lanes);
        let third = std::thread::spawn(move || { let _g = l.acquire("a"); tx.send(()).unwrap(); });
        while lanes.depth("a") < 3 { std::thread::yield_now(); }
        drop(first); // the one that gave up is passed over: the third gets the turn
        rx.recv_timeout(Duration::from_secs(10)).expect("the turn was lost to a ticket nobody holds");
        third.join().unwrap();
        assert_eq!(lanes.depth("a"), 0);
        assert!(lanes.acquire_within("a", Duration::from_millis(30)).is_some(), "an idle lane is taken at once");
    }

    #[test]
    fn a_guard_dropped_by_a_panic_still_frees_the_lane() {
        let lanes = Lanes::new();
        let l2 = Arc::clone(&lanes);
        let _ = std::thread::spawn(move || { let _g = l2.acquire("a"); panic!("boom"); }).join();
        let _again = lanes.acquire("a"); // would hang here if the turn was lost
        assert_eq!(lanes.depth("a"), 1);
    }
}
