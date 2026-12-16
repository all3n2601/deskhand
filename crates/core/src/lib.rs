//! deskhand-core: platform-neutral types and the engine. No OS calls.
mod api;
mod audit;
mod clock;
mod engine;
mod error;
mod fake;
mod hub;
mod metrics;
mod outcome;
mod policy;
mod tree;

pub use api::Api;
pub use audit::{AuditRecord, AuditSink, MemoryLog, NewEntry};
pub use clock::{Clock, ManualClock, SystemClock};
pub use engine::Engine;
pub use error::ErrorCode;
pub use fake::FakePlatform;
pub use hub::{Hub, DEFAULT_LEASE_MS, MAX_LEASE_MS, MAX_SESSIONS, MIN_LEASE_MS};
pub use metrics::Metrics;
pub use outcome::{Check, Outcome};
pub use policy::Policy;
pub use tree::{child_id, parse_path, snippet, Node};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementId(pub String);

#[derive(Debug, Clone)]
pub enum Action {
    Click(ElementId),
    AppendText(ElementId, String),
}

/// A per-OS backend. Implementations do the OS work and the read-back; the
/// `Engine` adds policy, timing, focus-steal detection and metrics.
pub trait Platform {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode>;
    /// Returns an `Outcome` with `elapsed_ms`/`focus_stolen` unset (the engine fills them).
    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode>;
    /// Name of the app that currently has focus, if the backend can tell.
    fn frontmost(&self) -> Option<String> { None }
    /// Permission and environment checks for `deskhand doctor`.
    fn diagnostics(&self) -> Vec<Check> { vec![] }
}
