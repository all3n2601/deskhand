use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the unix epoch. Injectable so lease expiry is testable.
pub trait Clock: Send {
    fn now_ms(&self) -> u64;
    /// Milliseconds on a clock that only moves forward and does not follow the wall clock (it is not changed by
    /// the person, a time zone, or NTP). Expiry uses this one. The default is `now_ms`, for a clock that is made
    /// by hand (tests), where the two are the same thing.
    fn monotonic_ms(&self) -> u64 { self.now_ms() }
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
    }

    /// Time since this process first asked, from `Instant`.
    fn monotonic_ms(&self) -> u64 {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
    }
}

/// A clock tests move by hand. Clone to keep a handle.
#[derive(Clone, Default)]
pub struct ManualClock(Arc<AtomicU64>);

impl ManualClock {
    pub fn new(start_ms: u64) -> Self { Self(Arc::new(AtomicU64::new(start_ms))) }
    pub fn advance(&self, ms: u64) { self.0.fetch_add(ms, Ordering::SeqCst); }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 { self.0.load(Ordering::SeqCst) }
}
