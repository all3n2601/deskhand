//! How long the hub lock is held, and on which path (R5.5, F5).
//!
//! The point of the lock split is that no call into an app is made while the hub lock is held. A change that puts one back (a platform
//! call moved into a decide or record step, a new method served under the whole lock) shows here first: the path it went into starts
//! holding the lock for as long as the app takes to answer. Every hold the daemon takes is timed from the moment it has the lock to the
//! moment it lets go, and counted under the name of the path that took it (`metrics.hub_lock`). The wait for the lock is not counted:
//! only the time the holder keeps everyone else out.
//!
//! Only names of code paths are recorded, never an app, a session or anything a call carried.
use crate::{Hub, Platform};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// Upper bounds of the hold-time buckets, in microseconds: the action-latency bounds of the telemetry (1 ms to 10 s), so the two read the
/// same way. A last bucket counts what is above the largest.
pub const HOLD_BOUNDS_US: [u64; 13] = [1_000, 2_000, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000, 2_500_000, 5_000_000, 10_000_000];

/// The holds of one path: how many, how long in all and at most, and how many fell in each bucket of `HOLD_BOUNDS_US` (one more bucket
/// than bounds: the last is everything above 10 s).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LockHold {
    pub holds: u64,
    pub total_us: u64,
    pub max_us: u64,
    /// Left out only where a view drops it on purpose (the MCP `metrics` tool empties it); a hold always has every bucket.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub buckets: Vec<u64>,
}

impl Default for LockHold {
    fn default() -> Self { Self { holds: 0, total_us: 0, max_us: 0, buckets: vec![0; HOLD_BOUNDS_US.len() + 1] } }
}

impl LockHold {
    pub fn record(&mut self, held: Duration) {
        let us = u64::try_from(held.as_micros()).unwrap_or(u64::MAX);
        if self.buckets.len() != HOLD_BOUNDS_US.len() + 1 { self.buckets = vec![0; HOLD_BOUNDS_US.len() + 1]; }
        self.buckets[HOLD_BOUNDS_US.partition_point(|b| *b < us)] += 1;
        self.holds += 1;
        self.total_us = self.total_us.saturating_add(us);
        self.max_us = self.max_us.max(us);
    }
}

/// The names of the paths that take the hub lock. `*.decide` is the first hold of a call cut in two (every check, nothing asked of the
/// app), `*.record` the second (the answer becomes the hub's), `*.whole` a call served under one hold from start to end (the plain path,
/// a backend without a `LiveSource`, `DESKHAND_HUB_LOCK=whole`). `*.queue` is the short look a call takes before it waits for its turn.
pub mod path {
    pub const TREE_DECIDE: &str = "tree.decide";
    pub const TREE_RECORD: &str = "tree.record";
    pub const TREE_WHOLE: &str = "tree.whole";
    pub const ACT_QUEUE: &str = "act.queue";
    pub const ACT_PROBE: &str = "act.probe";
    pub const ACT_DECIDE: &str = "act.decide";
    pub const ACT_RECORD: &str = "act.record";
    pub const ACT_WHOLE: &str = "act.whole";
    pub const CAPABILITY_QUEUE: &str = "capability.queue";
    pub const CAPABILITY_DECIDE: &str = "capability.decide";
    pub const CAPABILITY_RECORD: &str = "capability.record";
    pub const CAPABILITY_WHOLE: &str = "capability.whole";
    pub const PLAN_DECIDE: &str = "plan.decide";
    pub const PLAN_QUEUE: &str = "plan.queue";
    pub const PLAN_WHOLE: &str = "plan.whole";
    pub const APPS_DECIDE: &str = "apps.decide";
    pub const APPS_RECORD: &str = "apps.record";
    pub const APPS_WHOLE: &str = "apps.whole";
    pub const SUBSCRIBE_DECIDE: &str = "subscribe.decide";
    pub const SUBSCRIBE_RECORD: &str = "subscribe.record";
    pub const SUBSCRIBE_WHOLE: &str = "subscribe.whole";
    pub const UNSUBSCRIBE: &str = "unsubscribe";
    pub const DIAGNOSTICS: &str = "diagnostics";
    pub const METRICS: &str = "metrics";
    pub const SESSION: &str = "session";
    pub const LEASE: &str = "lease";
    pub const APPROVALS: &str = "approvals";
    pub const OTHER: &str = "other";
}

/// Every path's holds so far.
#[derive(Debug, Default)]
pub struct LockHolds(BTreeMap<&'static str, LockHold>);

impl LockHolds {
    pub fn record(&mut self, path: &'static str, held: Duration) { self.0.entry(path).or_default().record(held); }
    pub fn snapshot(&self) -> BTreeMap<String, LockHold> { self.0.iter().map(|(k, v)| (k.to_string(), v.clone())).collect() }
}

/// The hub lock, held, timed from now and counted under `path` when it is let go.
pub struct HubHold<'a, P: Platform> {
    guard: Option<MutexGuard<'a, Hub<P>>>,
    path: &'static str,
    since: Instant,
}

impl<P: Platform> HubHold<'_, P> {
    /// Count this hold under another path from here on (the whole hold, not only what follows): a call that turned out to be served
    /// under one hold after all (`*.whole`).
    pub fn relabel(&mut self, path: &'static str) { self.path = path; }
}

impl<P: Platform> Deref for HubHold<'_, P> {
    type Target = Hub<P>;
    fn deref(&self) -> &Hub<P> { self.guard.as_ref().expect("held until dropped") }
}

impl<P: Platform> DerefMut for HubHold<'_, P> {
    fn deref_mut(&mut self) -> &mut Hub<P> { self.guard.as_mut().expect("held until dropped") }
}

impl<P: Platform> Drop for HubHold<'_, P> {
    fn drop(&mut self) {
        if let Some(mut g) = self.guard.take() {
            let held = self.since.elapsed();
            g.note_lock_hold(self.path, held);
        }
    }
}

/// Take the hub lock for `path` (a poisoned lock is taken all the same, as everywhere in the daemon).
pub fn hold<'a, P: Platform>(hub: &'a Mutex<Hub<P>>, path: &'static str) -> HubHold<'a, P> {
    let guard = hub.lock().unwrap_or_else(|p| p.into_inner());
    HubHold { guard: Some(guard), path, since: Instant::now() }
}

/// `hold`, and whether someone else held the lock when it was asked for (the caller had to wait).
pub fn hold_noting_wait<'a, P: Platform>(hub: &'a Mutex<Hub<P>>, path: &'static str) -> (HubHold<'a, P>, bool) {
    let (guard, waited) = match hub.try_lock() {
        Ok(g) => (g, false),
        Err(TryLockError::Poisoned(p)) => (p.into_inner(), false),
        Err(TryLockError::WouldBlock) => (hub.lock().unwrap_or_else(|p| p.into_inner()), true),
    };
    (HubHold { guard: Some(guard), path, since: Instant::now() }, waited)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hold_falls_in_the_bucket_of_its_length_and_the_totals_add_up() {
        let mut h = LockHold::default();
        for ms in [0, 1, 3, 30, 700, 20_000] { h.record(Duration::from_millis(ms)); }
        assert_eq!(h.holds, 6);
        assert_eq!(h.buckets.iter().sum::<u64>(), 6);
        assert_eq!(h.buckets[0], 2, "0 and 1 ms are at most 1 ms");
        assert_eq!(h.buckets[2], 1, "3 ms");
        assert_eq!(h.buckets[5], 1, "30 ms");
        assert_eq!(h.buckets[9], 1, "700 ms");
        assert_eq!(*h.buckets.last().unwrap(), 1, "20 s is above the last bound");
        assert_eq!(h.max_us, 20_000_000);
        assert_eq!(h.total_us, 20_734_000);
    }

    #[test]
    fn the_wire_form_is_additive() {
        let old: LockHold = serde_json::from_str(r#"{"holds":2}"#).unwrap();
        assert_eq!((old.holds, old.max_us), (2, 0));
        let mut fixed = old.clone();
        fixed.record(Duration::from_millis(2)); // a payload without buckets still records
        assert_eq!(fixed.buckets.iter().sum::<u64>(), 1);
    }
}
