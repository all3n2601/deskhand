//! Per-session budgets: how many actions a minute, how many bytes read a minute, how many focus steals.
//!
//! A token bucket with no clock of its own: every call says what time it is (milliseconds), so tests
//! move time by hand. A bucket holds up to `per_minute` tokens and refills at `per_minute` a minute,
//! so a session may burst up to one minute's allowance at once and then runs at the average rate: in the
//! worst case that is up to twice the allowance inside one minute-long window. The limit stops a runaway
//! loop, not a measured pace.
//!
//! Three limits, each off (`None`) by default:
//! - actions per minute: every action attempt costs one token, refused or not.
//! - bytes read per minute: a read is allowed while the bucket is not in debt and is charged what it
//!   returned afterwards, so one large read goes through and the next waits for the debt to refill.
//! - focus steals: a plain count for the whole session (it does not refill): when a session has taken
//!   the front too often it is told to stop, since waiting does not make it less intrusive.
use serde::{Deserialize, Serialize};

/// The limits asked for. `None` = no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Budgets {
    pub actions_per_minute: Option<u32>,
    pub read_bytes_per_minute: Option<u64>,
    pub max_focus_steals: Option<u32>,
}

impl Budgets {
    pub fn is_unlimited(&self) -> bool { *self == Self::default() }
}

/// Whole numbers throughout, so the retry hint is exact: the level is kept in 1/60000ths of a token, which
/// is what `per_minute` tokens a minute adds every millisecond.
const SCALE: i128 = 60_000;

#[derive(Debug, Clone)]
pub struct TokenBucket {
    per_minute: i128,
    /// Tokens held, times `SCALE`. Negative = in debt.
    level: i128,
    last_ms: Option<u64>,
}

impl TokenBucket {
    /// A bucket that is full at the start. `per_minute` is at least 1.
    pub fn per_minute(per_minute: u64) -> Self {
        let n = per_minute.max(1) as i128;
        Self { per_minute: n, level: n * SCALE, last_ms: None }
    }

    fn capacity(&self) -> i128 { self.per_minute * SCALE }

    fn refill(&mut self, now_ms: u64) {
        match self.last_ms {
            Some(last) => {
                // a clock that went backwards adds nothing and does not move `last_ms` back
                let dt = now_ms.saturating_sub(last) as i128;
                self.level = (self.level + dt * self.per_minute).min(self.capacity());
                self.last_ms = Some(last.max(now_ms));
            }
            None => self.last_ms = Some(now_ms),
        }
    }

    /// Milliseconds until the level reaches `want` (scaled), rounded up and at least 1.
    fn wait_for(&self, want: i128) -> u64 {
        let deficit = want - self.level;
        ((deficit + self.per_minute - 1) / self.per_minute).max(1) as u64
    }

    /// Spend `n` tokens if there are that many. `Err(ms)` = how long until there will be.
    pub fn take(&mut self, now_ms: u64, n: u64) -> Result<(), u64> {
        self.refill(now_ms);
        // one request larger than the bucket could never succeed: it takes the whole bucket
        let want = (n as i128 * SCALE).min(self.capacity());
        if self.level >= want {
            self.level -= want;
            Ok(())
        } else {
            Err(self.wait_for(want))
        }
    }

    /// Whether the bucket is out of debt (holds at least one token). `Err(ms)` = how long until it does.
    pub fn ready(&mut self, now_ms: u64) -> Result<(), u64> {
        self.refill(now_ms);
        if self.level >= SCALE { Ok(()) } else { Err(self.wait_for(SCALE)) }
    }

    /// Spend `n` tokens whether or not they are there: the bucket goes into debt.
    pub fn charge(&mut self, now_ms: u64, n: u64) {
        self.refill(now_ms);
        self.level -= n as i128 * SCALE;
    }
}

/// Why a session was refused, for the message the caller sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Try again after this many milliseconds.
    RetryAfter { what: &'static str, limit: u64, ms: u64 },
    /// No waiting helps: the session used its allowance.
    Exhausted { what: &'static str, limit: u64 },
}

impl Refusal {
    pub fn explain(&self) -> String {
        match self {
            Self::RetryAfter { what, limit, ms } => format!("this session is over its limit of {limit} {what}; retry after {} ms (about {} s)", ms, ms.div_ceil(1000)),
            Self::Exhausted { what, limit } => format!("this session has reached its limit of {limit} {what}; waiting will not help, so stop and tell the person"),
        }
    }
}

/// One session's buckets and counters, built from the limits.
#[derive(Debug, Clone)]
pub struct SessionBudget {
    limits: Budgets,
    actions: Option<TokenBucket>,
    reads: Option<TokenBucket>,
    steals: u32,
}

impl SessionBudget {
    pub fn new(limits: Budgets) -> Self {
        Self {
            limits,
            actions: limits.actions_per_minute.map(|n| TokenBucket::per_minute(n.into())),
            reads: limits.read_bytes_per_minute.map(TokenBucket::per_minute),
            steals: 0,
        }
    }

    /// An action is about to run: spend one token, and refuse if the session has used up its steals or tokens.
    /// A refusal costs nothing further.
    pub fn before_action(&mut self, now_ms: u64) -> Result<(), Refusal> {
        if let Some(max) = self.limits.max_focus_steals {
            if self.steals >= max { return Err(Refusal::Exhausted { what: "focus steals", limit: max.into() }); }
        }
        if let (Some(b), Some(limit)) = (self.actions.as_mut(), self.limits.actions_per_minute) {
            b.take(now_ms, 1).map_err(|ms| Refusal::RetryAfter { what: "actions per minute", limit: limit.into(), ms })?;
        }
        Ok(())
    }

    /// Whether `before_action` would refuse now, without spending anything.
    pub fn would_refuse_action(&mut self, now_ms: u64) -> bool {
        if self.limits.max_focus_steals.is_some_and(|max| self.steals >= max) { return true; }
        self.actions.as_mut().is_some_and(|b| b.ready(now_ms).is_err())
    }

    /// Whether `before_read` would refuse now, changing nothing that a refusal would not (F5: nothing is read before the lock for a plan
    /// that is going to be refused for this).
    pub fn would_refuse_read(&mut self, now_ms: u64) -> bool {
        self.limits.read_bytes_per_minute.is_some() && self.reads.as_mut().is_some_and(|b| b.ready(now_ms).is_err())
    }

    /// A read is about to run: refuse if the session is in debt for bytes read.
    pub fn before_read(&mut self, now_ms: u64) -> Result<(), Refusal> {
        if let (Some(b), Some(limit)) = (self.reads.as_mut(), self.limits.read_bytes_per_minute) {
            b.ready(now_ms).map_err(|ms| Refusal::RetryAfter { what: "bytes read per minute", limit, ms })?;
        }
        Ok(())
    }

    /// A read returned `bytes`.
    pub fn after_read(&mut self, now_ms: u64, bytes: u64) {
        if let Some(b) = self.reads.as_mut() { b.charge(now_ms, bytes); }
    }

    /// An action took the front.
    pub fn note_steal(&mut self) { self.steals = self.steals.saturating_add(1); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bucket_starts_full_empties_and_refills_at_the_rate() {
        let mut b = TokenBucket::per_minute(60); // one a second
        for _ in 0..60 { assert!(b.take(0, 1).is_ok()); }
        assert_eq!(b.take(0, 1), Err(1000), "empty: one token away is a second away");
        assert_eq!(b.take(400, 1), Err(600), "400 ms later 0.4 of a token is back");
        assert!(b.take(1000, 1).is_ok());
        assert_eq!(b.take(1000, 1), Err(1000));
    }

    #[test]
    fn it_never_holds_more_than_a_minutes_worth_however_long_it_sat() {
        let mut b = TokenBucket::per_minute(3);
        for _ in 0..3 { b.take(0, 1).unwrap(); }
        for _ in 0..3 { b.take(10_000_000, 1).unwrap(); }
        assert!(b.take(10_000_000, 1).is_err(), "a long idle does not bank more than the capacity");
    }

    #[test]
    fn the_retry_hint_is_exact_and_rounds_up() {
        let mut b = TokenBucket::per_minute(10); // one per 6 s
        for _ in 0..10 { b.take(0, 1).unwrap(); }
        assert_eq!(b.take(0, 1), Err(6000));
        assert_eq!(b.take(1, 1), Err(5999));
        assert_eq!(b.take(5999, 1), Err(1));
        assert!(b.take(6000, 1).is_ok());
    }

    #[test]
    fn the_retry_hint_rounds_up_when_it_does_not_divide_evenly() {
        let mut b = TokenBucket::per_minute(7); // a token every 8571.43 ms
        for _ in 0..7 { b.take(0, 1).unwrap(); }
        assert_eq!(b.take(0, 1), Err(8572), "waiting the rounded-down 8571 ms would be too early");
        assert!(b.take(8571, 1).is_err());
        assert!(b.take(8572, 1).is_ok());
    }

    #[test]
    fn time_going_backwards_neither_refills_nor_breaks() {
        let mut b = TokenBucket::per_minute(1);
        b.take(10_000, 1).unwrap();
        assert!(b.take(5_000, 1).is_err());
        assert!(b.take(10_000, 1).is_err(), "no refill came from the jump back, and the high-water mark held");
        assert!(b.take(70_000, 1).is_ok());
    }

    #[test]
    fn a_request_bigger_than_the_bucket_is_capped_not_stuck_forever() {
        let mut b = TokenBucket::per_minute(5);
        assert!(b.take(0, 100).is_ok(), "takes the whole bucket rather than never succeeding");
        assert!(b.take(0, 1).is_err());
    }

    #[test]
    fn charging_puts_the_bucket_in_debt_and_ready_waits_it_out() {
        let mut b = TokenBucket::per_minute(6000); // 100 a second
        assert!(b.ready(0).is_ok());
        b.charge(0, 10_000); // a read 10000 bytes long: 4000 in debt
        assert_eq!(b.ready(0), Err(40_010), "4000 in debt plus one token, at 100 a second");
        assert!(b.ready(40_010).is_ok());
    }

    #[test]
    fn no_limits_means_nothing_is_ever_refused() {
        let mut s = SessionBudget::new(Budgets::default());
        assert!(Budgets::default().is_unlimited());
        for _ in 0..10_000 { s.before_action(0).unwrap(); s.note_steal(); }
        s.after_read(0, u64::MAX / 2);
        assert!(s.before_read(0).is_ok());
    }

    #[test]
    fn actions_are_limited_and_the_refusal_says_when_to_retry() {
        let mut s = SessionBudget::new(Budgets { actions_per_minute: Some(2), ..Budgets::default() });
        assert!(s.before_action(1_000).is_ok());
        assert!(s.before_action(1_000).is_ok());
        let r = s.before_action(1_000).unwrap_err();
        assert_eq!(r, Refusal::RetryAfter { what: "actions per minute", limit: 2, ms: 30_000 });
        assert!(r.explain().contains("retry after 30000 ms (about 30 s)"), "{}", r.explain());
        assert!(s.before_action(31_000).is_ok());
        // a refused attempt did not spend anything
        assert_eq!(s.before_action(31_000).unwrap_err(), Refusal::RetryAfter { what: "actions per minute", limit: 2, ms: 30_000 });
    }

    #[test]
    fn reads_are_charged_by_size_after_the_fact() {
        let mut s = SessionBudget::new(Budgets { read_bytes_per_minute: Some(1_000), ..Budgets::default() });
        assert!(s.before_read(0).is_ok());
        s.after_read(0, 400);
        assert!(s.before_read(0).is_ok(), "still has 600");
        s.after_read(0, 5_000); // one big read goes through, and leaves a debt
        let r = s.before_read(0).unwrap_err();
        assert!(matches!(r, Refusal::RetryAfter { what: "bytes read per minute", limit: 1_000, .. }), "{r:?}");
        assert!(s.before_read(300_000).is_ok(), "the debt is paid after enough time");
    }

    #[test]
    fn focus_steals_run_out_and_waiting_does_not_help() {
        let mut s = SessionBudget::new(Budgets { max_focus_steals: Some(2), ..Budgets::default() });
        s.before_action(0).unwrap();
        s.note_steal();
        s.before_action(0).unwrap();
        s.note_steal();
        let r = s.before_action(10_000_000).unwrap_err();
        assert_eq!(r, Refusal::Exhausted { what: "focus steals", limit: 2 });
        assert!(r.explain().contains("waiting will not help"));
    }

    #[test]
    fn the_limits_are_independent() {
        let mut s = SessionBudget::new(Budgets { actions_per_minute: Some(1), read_bytes_per_minute: Some(1), max_focus_steals: None });
        s.before_action(0).unwrap();
        assert!(s.before_action(0).is_err());
        assert!(s.before_read(0).is_ok(), "reads are not actions");
    }
}
