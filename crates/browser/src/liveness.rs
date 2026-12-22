//! Whether a browser connection still answers (R6.6).
//!
//! The extension's service worker can stop answering while its native-messaging port, and so the bridge socket,
//! stays open (a suspended or wedged worker). Without a probe every call to such a connection waits the full
//! `CALL_TIMEOUT` and only then says `unavailable`. With one, the daemon pings the extension every few seconds
//! (`{"type":"ping"}`, answered with `{"type":"pong"}`) and a connection that has left a ping unanswered for
//! `stale_after_ms` is *silent*: calls to it fail at once, and calls already waiting are woken.
//!
//! Additive on the wire: the extension says `"ping": 1` in its hello and the daemon says the same in `ready`. An
//! extension that does not say it is never pinged and never judged silent (it would not answer), and an extension
//! that does not hear it from the daemon does not watch for answers.
//!
//! Everything here is a pure function of the time it is given, so the probe logic is tested with a hand-moved clock.

/// How often the daemon pings, and how long an unanswered ping may wait before the connection is silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    pub ping_every_ms: u64,
    pub stale_after_ms: u64,
}

impl Default for Timing {
    /// A ping every 2 s; silent after 6 s without an answer. Well under the 10 s a call waits, and long enough that
    /// a busy worker (a page snapshot, a screenshot being scaled) is never mistaken for a gone one: those run async
    /// and the worker answers a ping between them.
    fn default() -> Self { Self { ping_every_ms: 2_000, stale_after_ms: 6_000 } }
}

/// What the daemon can say about a connection right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    /// The extension predates pings: the daemon cannot tell, and waits for each call as it always did.
    Unprobed,
    /// It answered the last ping, or has said something since.
    Answering,
    /// A ping has gone unanswered for at least `stale_after_ms`; nothing has been heard for `for_ms`.
    Silent { for_ms: u64 },
}

/// One connection's probe state. Times are milliseconds on a monotonic clock.
#[derive(Debug, Clone)]
pub struct Liveness {
    timing: Timing,
    pings: bool,
    last_heard_ms: u64,
    last_ping_ms: Option<u64>,
    /// When the oldest ping still waiting for an answer went out.
    waiting_since_ms: Option<u64>,
    pongs: u64,
}

impl Liveness {
    /// A connection that said hello at `now_ms`. `pings`: its hello said it answers pings.
    pub fn new(now_ms: u64, pings: bool, timing: Timing) -> Self {
        Self { timing, pings, last_heard_ms: now_ms, last_ping_ms: None, waiting_since_ms: None, pongs: 0 }
    }

    /// Whether this connection is probed at all.
    pub fn probed(&self) -> bool { self.pings }

    /// Anything arrived from the extension (an answer, an event, a pong, a ping of its own): it is there.
    pub fn heard(&mut self, now_ms: u64) {
        self.last_heard_ms = self.last_heard_ms.max(now_ms);
        self.waiting_since_ms = None;
    }

    /// A pong arrived.
    pub fn pong(&mut self, now_ms: u64) {
        self.heard(now_ms);
        self.pongs += 1;
    }

    /// How many pongs have arrived on this connection.
    pub fn pongs(&self) -> u64 { self.pongs }

    /// Whether a ping should go out now: probed, and none sent in the last `ping_every_ms`.
    pub fn ping_due(&self, now_ms: u64) -> bool {
        self.pings && self.last_ping_ms.is_none_or(|t| now_ms.saturating_sub(t) >= self.timing.ping_every_ms)
    }

    /// A ping went out at `now_ms`. An earlier one still unanswered keeps its own time: silence counts from it.
    pub fn pinged(&mut self, now_ms: u64) {
        self.last_ping_ms = Some(now_ms);
        self.waiting_since_ms.get_or_insert(now_ms);
    }

    pub fn health(&self, now_ms: u64) -> Health {
        if !self.pings {
            return Health::Unprobed;
        }
        match self.waiting_since_ms {
            Some(t) if now_ms.saturating_sub(t) >= self.timing.stale_after_ms => Health::Silent { for_ms: self.heard_ago_ms(now_ms) },
            _ => Health::Answering,
        }
    }

    pub fn silent(&self, now_ms: u64) -> bool { matches!(self.health(now_ms), Health::Silent { .. }) }

    /// When anything was last heard from the extension.
    pub fn last_heard_ms(&self) -> u64 { self.last_heard_ms }

    /// How long ago anything was heard from the extension.
    pub fn heard_ago_ms(&self, now_ms: u64) -> u64 { now_ms.saturating_sub(self.last_heard_ms) }
}

/// "0.4 s", "12 s", "3 min": a duration for a person to read.
pub fn ago(ms: u64) -> String {
    match ms {
        0..=9_999 => format!("{:.1} s", ms as f64 / 1000.0),
        10_000..=119_999 => format!("{} s", ms / 1000),
        _ => format!("{} min", ms / 60_000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Timing = Timing { ping_every_ms: 2_000, stale_after_ms: 6_000 };

    #[test]
    fn an_extension_that_predates_pings_is_never_pinged_or_judged() {
        let mut l = Liveness::new(0, false, T);
        assert!(!l.ping_due(0) && !l.ping_due(60_000));
        l.pinged(0); // even if something sent one by mistake
        assert_eq!(l.health(60_000), Health::Unprobed);
        assert!(!l.silent(60_000));
    }

    #[test]
    fn pings_go_out_at_the_set_pace() {
        let mut l = Liveness::new(0, true, T);
        assert!(l.ping_due(0), "the first ping goes out at once");
        l.pinged(0);
        assert!(!l.ping_due(1_999));
        assert!(l.ping_due(2_000));
        l.pong(500);
        assert!(!l.ping_due(1_000), "an answer does not hurry the next ping");
    }

    #[test]
    fn an_answered_ping_keeps_the_connection_answering() {
        let mut l = Liveness::new(0, true, T);
        for t in (0..60_000).step_by(2_000) {
            l.pinged(t);
            l.pong(t + 30);
            assert_eq!(l.health(t + 1_999), Health::Answering);
        }
        assert_eq!(l.pongs(), 30);
    }

    #[test]
    fn a_ping_left_unanswered_makes_the_connection_silent_after_the_limit() {
        let mut l = Liveness::new(0, true, T);
        l.pinged(1_000);
        l.pinged(3_000); // later pings do not restart the count
        l.pinged(5_000);
        assert_eq!(l.health(6_999), Health::Answering);
        assert_eq!(l.health(7_000), Health::Silent { for_ms: 7_000 });
        assert!(l.silent(20_000));
    }

    #[test]
    fn any_message_counts_as_an_answer_and_a_late_one_heals() {
        let mut l = Liveness::new(0, true, T);
        l.pinged(0);
        l.heard(2_000); // a reply to a command, or a page event
        assert_eq!(l.health(9_000), Health::Answering);
        l.pinged(10_000);
        assert!(l.silent(17_000));
        l.pong(18_000); // a worker that was only slow comes back
        assert_eq!(l.health(18_000), Health::Answering);
        assert_eq!(l.heard_ago_ms(19_000), 1_000);
    }

    #[test]
    fn silence_reports_how_long_since_anything_was_heard() {
        let mut l = Liveness::new(0, true, T);
        l.heard(4_000);
        l.pinged(5_000);
        assert_eq!(l.health(12_000), Health::Silent { for_ms: 8_000 });
    }

    #[test]
    fn durations_read_well() {
        assert_eq!(ago(400), "0.4 s");
        assert_eq!(ago(12_345), "12 s");
        assert_eq!(ago(180_000), "3 min");
    }
}
