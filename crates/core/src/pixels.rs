//! The engine's pixel provider, held so that a read of pixels can be made without the hub lock (R5.5, F5).
//!
//! Reading text from a window's pixels takes a picture of the window and runs a recogniser on it: hundreds of milliseconds when warm, up
//! to the recogniser's own limit (10 s on macOS) when it is not. Under the hub lock that was a stall of every session; the daemon now
//! makes the `ocr` tool's read and the empty-tree fallback of a read without it. One read of pixels runs at a time (the recognisers load
//! their models once, and a provider's "why it failed" is one value): a read made without the lock waits for its turn, at most
//! `TURN_WAIT` (so one recogniser that never returns cannot hold every later read, and the lane of the app it was for, for ever); a
//! read that is still made under the hub lock (a decision's own read, the whole-lock way) never waits while holding it and is refused
//! at once instead.
use crate::{ocr::PixelRead, ErrorCode, PixelProvider};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How long a read made without the hub lock waits for the one before it: the macOS recogniser's own limit. Past it the read is
/// refused `unavailable` with `BUSY`, as one under the lock is at once.
pub const TURN_WAIT: Duration = Duration::from_secs(10);

/// The provider, and the turn its reads take.
#[derive(Clone)]
pub struct PixelSource {
    provider: Arc<dyn PixelProvider>,
    turn: Arc<Turn>,
    wait: Duration,
}

/// Whether a read of pixels is running, and a way to wait for it to end.
#[derive(Default)]
struct Turn {
    busy: Mutex<bool>,
    freed: Condvar,
}

/// The turn, held: given back (and the next waiter woken) when dropped, also when the provider panics.
struct Held<'a>(&'a Turn);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        *self.0.busy.lock().unwrap_or_else(|p| p.into_inner()) = false;
        self.0.freed.notify_one();
    }
}

impl Turn {
    /// Take the turn, waiting at most `wait` for it (`Duration::ZERO`: not at all).
    fn take(&self, wait: Duration) -> Option<Held<'_>> {
        let busy = self.busy.lock().unwrap_or_else(|p| p.into_inner());
        let (mut busy, _) = self.freed.wait_timeout_while(busy, wait, |b| *b).unwrap_or_else(|p| p.into_inner());
        if *busy { return None; }
        *busy = true;
        Some(Held(self))
    }
}

/// What one read of pixels gave, why it failed when the provider says more than the code, and when the read ended (a decision takes a
/// read made before the hub lock only while it is fresh, by this stamp: `Engine::prefetched_pixels`).
#[derive(Debug, Clone)]
pub struct PixelAnswer {
    pub result: Result<PixelRead, ErrorCode>,
    pub why: Option<String>,
    pub at: Instant,
}

/// Why a read was not made: another read of pixels was running, and waiting for it under the hub lock would hold everyone up (or,
/// without the lock, it ran past `TURN_WAIT`).
pub const BUSY: &str = "an earlier text read is still running; try again in a moment";

impl PixelSource {
    pub fn new(provider: Box<dyn PixelProvider>) -> Self { Self { provider: Arc::from(provider), turn: Arc::default(), wait: TURN_WAIT } }

    /// The longest a read made without the hub lock waits for its turn (`TURN_WAIT` unless set; for tests).
    pub fn with_turn_wait(mut self, wait: Duration) -> Self { self.wait = wait; self }

    /// A read made without the hub lock: waits for the turn (only other reads of pixels wait for each other), at most `TURN_WAIT`.
    pub fn read(&self, app: &str) -> PixelAnswer {
        match self.turn.take(self.wait) { Some(_turn) => self.read_held(app), None => busy() }
    }

    /// A read made under the hub lock: taken only if no other read of pixels is running, refused `unavailable` otherwise.
    pub fn try_read(&self, app: &str) -> PixelAnswer {
        match self.turn.take(Duration::ZERO) { Some(_turn) => self.read_held(app), None => busy() }
    }

    fn read_held(&self, app: &str) -> PixelAnswer {
        let result = self.provider.read_region(app);
        let why = if result.is_err() { self.provider.failure_detail() } else { None };
        PixelAnswer { result, why, at: Instant::now() }
    }
}

fn busy() -> PixelAnswer { PixelAnswer { result: Err(ErrorCode::Unavailable), why: Some(BUSY.into()), at: Instant::now() } }

impl std::fmt::Debug for PixelSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("PixelSource") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Node;
    use std::sync::mpsc;
    use std::time::Duration;

    struct Slow(Mutex<mpsc::Receiver<()>>);
    impl PixelProvider for Slow {
        fn read(&self, _app: &str) -> Result<Vec<Node>, ErrorCode> {
            let _ = self.0.lock().unwrap().recv_timeout(Duration::from_secs(10));
            Ok(vec![])
        }
    }

    #[test]
    fn a_read_under_the_lock_never_waits_for_one_made_without_it() {
        let (tx, rx) = mpsc::channel();
        let src = PixelSource::new(Box::new(Slow(Mutex::new(rx))));
        let busy = src.clone();
        let t = std::thread::spawn(move || busy.read("A"));
        std::thread::sleep(Duration::from_millis(50)); // the other read is in the provider
        let refused = src.try_read("A");
        assert_eq!(refused.result.map(|_| ()), Err(ErrorCode::Unavailable));
        assert_eq!(refused.why.as_deref(), Some(BUSY));
        tx.send(()).unwrap();
        assert!(t.join().unwrap().result.is_ok());
        tx.send(()).unwrap();
        assert!(src.try_read("A").result.is_ok(), "free again");
    }

    #[test]
    fn a_read_without_the_lock_waits_for_its_turn_but_not_for_ever() {
        let (tx, rx) = mpsc::channel();
        let src = PixelSource::new(Box::new(Slow(Mutex::new(rx)))).with_turn_wait(Duration::from_millis(200));
        let hung = src.clone();
        let t = std::thread::spawn(move || hung.read("A"));
        std::thread::sleep(Duration::from_millis(50)); // the first read is in the provider, and does not come back
        let t0 = Instant::now();
        let refused = src.read("A");
        assert_eq!((refused.result.map(|_| ()), refused.why.as_deref()), (Err(ErrorCode::Unavailable), Some(BUSY)));
        assert!(t0.elapsed() >= Duration::from_millis(150) && t0.elapsed() < Duration::from_secs(5), "waited its bound, then gave up: {:?}", t0.elapsed());
        // a read that waits while the one before it ends gets its turn
        let next = src.clone();
        let waiting = std::thread::spawn(move || next.read("A"));
        std::thread::sleep(Duration::from_millis(50));
        tx.send(()).unwrap();
        tx.send(()).unwrap();
        assert!(t.join().unwrap().result.is_ok());
        assert!(waiting.join().unwrap().result.is_ok(), "the waiter was woken when the turn was given back");
    }

    #[test]
    fn a_read_is_stamped_when_it_ends() {
        struct Sleepy;
        impl PixelProvider for Sleepy {
            fn read(&self, _app: &str) -> Result<Vec<Node>, ErrorCode> { std::thread::sleep(Duration::from_millis(120)); Ok(vec![]) }
        }
        let t0 = Instant::now();
        let a = PixelSource::new(Box::new(Sleepy)).read("A");
        assert!(a.at.duration_since(t0) >= Duration::from_millis(120), "stamped after the provider answered");
    }
}
