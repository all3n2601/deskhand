use crate::ErrorCode;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

/// One line of the audit log. `seq` starts at 1 and rises by exactly 1, so a
/// missing or reordered line is detectable. Appended text is never logged,
/// only its length: the log must not become a place secrets leak to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    pub seq: u64,
    pub ts_ms: u64,
    pub session: String,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// `ok` or an `ErrorCode` string.
    pub result: String,
    /// Hex SHA-256 of the previous record's line (the bytes as written, without the newline), or all
    /// zeros for the very first record. Absent on records written before the hash chain existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev: Option<String>,
}

/// What the caller supplies; the sink assigns `seq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEntry {
    pub ts_ms: u64,
    pub session: String,
    pub event: String,
    pub app: Option<String>,
    pub detail: Option<String>,
    pub result: String,
}

/// Longest value, in bytes, kept for any one text field of an audit record. Longer values are cut at a
/// character boundary and end in a marker saying how much was dropped. Callers control `app`, `detail`
/// and `session` (an RPC request may be 1 MiB), and the audit reader refuses a line over its limit, so
/// one oversize record would otherwise stop the daemon from reopening its own log.
pub const MAX_FIELD_BYTES: usize = 8 * 1024;

/// Cut `s` to at most [`MAX_FIELD_BYTES`] bytes plus a `...[truncated N bytes]` marker.
pub fn clamp_field(s: &str) -> String {
    if s.len() <= MAX_FIELD_BYTES { return s.to_string(); }
    let mut cut = MAX_FIELD_BYTES;
    while !s.is_char_boundary(cut) { cut -= 1; }
    format!("{}...[truncated {} bytes]", &s[..cut], s.len() - cut)
}

impl NewEntry {
    /// The entry with every text field bounded by [`MAX_FIELD_BYTES`]. The record that is hashed and
    /// written is the clamped one, so the hash chain stays valid; the action itself is unaffected.
    pub fn clamped(self) -> Self {
        Self {
            ts_ms: self.ts_ms,
            session: clamp_field(&self.session),
            event: clamp_field(&self.event),
            app: self.app.as_deref().map(clamp_field),
            detail: self.detail.as_deref().map(clamp_field),
            result: clamp_field(&self.result),
        }
    }
}

/// Append-only destination for audit records. There is deliberately no way to
/// read, edit or delete through this trait.
pub trait AuditSink: Send {
    /// Persist the entry and return its sequence number.
    fn append(&mut self, entry: NewEntry) -> Result<u64, ErrorCode>;

    /// If the log's hash chain was found broken when it was opened, a one-line description of the first
    /// broken link. Reported by `doctor` and the metrics; never a reason to refuse to run.
    fn chain_break(&self) -> Option<String> { None }
}

/// In-memory sink for tests. Clone it to keep a handle for inspection.
#[derive(Clone, Default)]
pub struct MemoryLog {
    records: Arc<Mutex<Vec<AuditRecord>>>,
    /// Test hook: make every append fail.
    pub fail: Arc<Mutex<bool>>,
}

impl MemoryLog {
    pub fn new() -> Self { Self::default() }

    pub fn records(&self) -> Vec<AuditRecord> {
        self.records.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn set_failing(&self, failing: bool) {
        *self.fail.lock().unwrap_or_else(|p| p.into_inner()) = failing;
    }
}

impl AuditSink for MemoryLog {
    fn append(&mut self, e: NewEntry) -> Result<u64, ErrorCode> {
        if *self.fail.lock().unwrap_or_else(|p| p.into_inner()) {
            return Err(ErrorCode::Unavailable);
        }
        let mut v = self.records.lock().unwrap_or_else(|p| p.into_inner());
        let seq = v.len() as u64 + 1;
        v.push(AuditRecord { seq, ts_ms: e.ts_ms, session: e.session, event: e.event, app: e.app, detail: e.detail, result: e.result, prev: None });
        Ok(seq)
    }
}
