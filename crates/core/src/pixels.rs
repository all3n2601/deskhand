//! The engine's pixel provider, held so that a read of pixels can be made without the hub lock (R5.5, F5).
//!
//! Reading text from a window's pixels takes a picture of the window and runs a recogniser on it: hundreds of milliseconds when warm, up
//! to the recogniser's own limit (10 s on macOS) when it is not. Under the hub lock that was a stall of every session; the daemon now
//! makes the `ocr` tool's read and the empty-tree fallback of a read without it. One read of pixels runs at a time (the recognisers load
//! their models once, and a provider's "why it failed" is one value): a read made without the lock waits for its turn, a read that is
//! still made under the hub lock (a decision's own read, the whole-lock way) never waits while holding it and is refused at once instead.
use crate::{ocr::PixelRead, ErrorCode, PixelProvider};
use std::sync::{Arc, Mutex, TryLockError};

/// The provider, and the turn its reads take.
#[derive(Clone)]
pub struct PixelSource {
    provider: Arc<dyn PixelProvider>,
    one: Arc<Mutex<()>>,
}

/// What one read of pixels gave, and why it failed when the provider says more than the code.
#[derive(Debug, Clone)]
pub struct PixelAnswer {
    pub result: Result<PixelRead, ErrorCode>,
    pub why: Option<String>,
}

/// Why a read under the hub lock was not made: another read of pixels was running (made without the lock), and waiting for it under
/// the lock would hold everyone up.
pub const BUSY: &str = "an earlier text read is still running; try again in a moment";

impl PixelSource {
    pub fn new(provider: Box<dyn PixelProvider>) -> Self { Self { provider: Arc::from(provider), one: Arc::new(Mutex::new(())) } }

    /// A read made without the hub lock: waits for the turn (only other reads of pixels wait for each other).
    pub fn read(&self, app: &str) -> PixelAnswer {
        let _turn = self.one.lock().unwrap_or_else(|p| p.into_inner());
        self.read_held(app)
    }

    /// A read made under the hub lock: taken only if no other read of pixels is running, refused `unavailable` otherwise.
    pub fn try_read(&self, app: &str) -> PixelAnswer {
        let _turn = match self.one.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return PixelAnswer { result: Err(ErrorCode::Unavailable), why: Some(BUSY.into()) },
        };
        self.read_held(app)
    }

    fn read_held(&self, app: &str) -> PixelAnswer {
        let result = self.provider.read_region(app);
        let why = if result.is_err() { self.provider.failure_detail() } else { None };
        PixelAnswer { result, why }
    }
}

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
}
