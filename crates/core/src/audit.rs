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

// ---- audit export (R4.6) ----

/// Output format for `deskhand audit export`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Jsonl,
    Csv,
}

impl ExportFormat {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "jsonl" | "ndjson" => Some(Self::Jsonl),
            "csv" => Some(Self::Csv),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Jsonl => "jsonl",
            Self::Csv => "csv",
        }
    }
}

/// Inclusive range and time-window filter for `deskhand audit export`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportFilter {
    pub from_seq: Option<u64>,
    pub to_seq: Option<u64>,
    pub since_ms: Option<u64>,
    pub until_ms: Option<u64>,
}

impl ExportFilter {
    pub fn validate(&self) -> Result<(), String> {
        if let (Some(a), Some(b)) = (self.from_seq, self.to_seq) {
            if a > b {
                return Err(format!("--from-seq ({a}) is greater than --to-seq ({b})"));
            }
        }
        if let (Some(a), Some(b)) = (self.since_ms, self.until_ms) {
            if a > b {
                return Err(format!("--since ({a} ms) is after --until ({b} ms)"));
            }
        }
        Ok(())
    }

    pub fn matches(&self, rec: &AuditRecord) -> bool {
        self.from_seq.is_none_or(|f| rec.seq >= f)
            && self.to_seq.is_none_or(|t| rec.seq <= t)
            && self.since_ms.is_none_or(|s| rec.ts_ms >= s)
            && self.until_ms.is_none_or(|u| rec.ts_ms <= u)
    }
}

/// One record selected for export, keeping the exact line bytes (without trailing newline) so
/// JSON Lines exports preserve SHA-256 chain hashes byte-for-byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedLine {
    pub raw: String,
    pub record: AuditRecord,
    /// Hex SHA-256 of `raw.as_bytes()` (what the next record carries in `prev`).
    pub hash: String,
}

/// Chain proof attached to an audit export. Covers both the full verified source log and the
/// exported slice (`first_prev_hash` links the slice back to the preceding record or genesis).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainProof {
    pub format: String,
    pub source_records: u64,
    pub exported_records: u64,
    pub chain_intact: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broken: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_head_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_prev_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hash: Option<String>,
    pub legacy_in_range: u64,
    /// Hex SHA-256 of the exact serialized export output (records only).
    pub export_sha256: String,
}

impl ChainProof {
    pub fn render(&self) -> String {
        let status = if self.chain_intact { "intact" } else { "BROKEN" };
        let mut s = format!(
            "chain proof ({status}, format={fmt}): exported {exp} of {src} record(s)",
            fmt = self.format, exp = self.exported_records, src = self.source_records,
        );
        if let (Some(a), Some(b)) = (self.first_seq, self.last_seq) {
            s.push_str(&format!(" (seq {a}..={b})"));
        }
        if self.legacy_in_range > 0 {
            s.push_str(&format!(", {} legacy (unhashed) in range", self.legacy_in_range));
        }
        s.push('\n');
        if let Some(b) = &self.broken {
            s.push_str(&format!("broken link: {b}\n"));
        }
        if let Some(h) = &self.first_prev_hash {
            s.push_str(&format!("first prev: {h}\n"));
        }
        if let Some(h) = &self.first_hash {
            s.push_str(&format!("first hash: {h}\n"));
        }
        if let Some(h) = &self.last_hash {
            s.push_str(&format!("last hash:  {h}\n"));
        }
        if let Some(h) = &self.log_head_hash {
            s.push_str(&format!("log head:   {h}\n"));
        }
        s.push_str(&format!("export sha256: {}\n", self.export_sha256));
        s
    }
}

pub const CSV_HEADER: &str = "seq,ts_ms,session,event,app,detail,result,prev,hash";

/// Format one CSV cell per RFC 4180 (every column of an export neutralizes; `false` is for a caller's own known-safe text).
/// When `neutralize_formula` is true, text cells starting with
/// `=`, `+`, `-`, `@`, `\t`, or `\r` are prefixed with `'` so spreadsheet apps never evaluate them
/// as formulas.
pub fn csv_field(s: &str, neutralize_formula: bool) -> String {
    let owned;
    // the full-width forms (＝ ＋ － ＠) too: some spreadsheets fold them to the ASCII ones before they read a formula
    let val = if neutralize_formula && s.starts_with(['=', '+', '-', '@', '\t', '\r', '\u{ff1d}', '\u{ff0b}', '\u{ff0d}', '\u{ff20}']) {
        owned = format!("'{s}");
        owned.as_str()
    } else {
        s
    };
    if val.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", val.replace('"', "\"\""))
    } else {
        val.to_string()
    }
}

pub fn format_csv_row(line: &ExportedLine) -> String {
    let r = &line.record;
    [
        r.seq.to_string(),
        r.ts_ms.to_string(),
        csv_field(&r.session, true),
        csv_field(&r.event, true),
        csv_field(r.app.as_deref().unwrap_or(""), true),
        csv_field(r.detail.as_deref().unwrap_or(""), true),
        csv_field(&r.result, true),
        // a valid hash is hex and never starts with a formula sign, so this changes nothing on an intact chain; on a broken
        // one exported with --allow-broken, `prev` is whatever the file held
        csv_field(r.prev.as_deref().unwrap_or(""), true),
        csv_field(&line.hash, true),
    ]
    .join(",")
}

/// Serialize `lines` as verbatim JSON Lines (preserving exact raw bytes for hash checks) or CSV
/// with header, and compute the matching `ChainProof`.
pub fn build_chain_proof(
    lines: &[ExportedLine],
    format: ExportFormat,
    source_records: u64,
    log_head_hash: Option<String>,
    broken: Option<String>,
) -> (String, ChainProof) {
    let mut out = String::new();
    match format {
        ExportFormat::Jsonl => {
            for l in lines {
                out.push_str(&l.raw);
                out.push('\n');
            }
        }
        ExportFormat::Csv => {
            out.push_str(CSV_HEADER);
            out.push('\n');
            for l in lines {
                out.push_str(&format_csv_row(l));
                out.push('\n');
            }
        }
    }
    let export_sha256 = crate::sha256::hex(out.as_bytes());
    let first = lines.first();
    let last = lines.last();
    let legacy_in_range = lines.iter().filter(|l| l.record.prev.is_none()).count() as u64;
    let proof = ChainProof {
        format: format.as_str().to_string(),
        source_records,
        exported_records: lines.len() as u64,
        chain_intact: broken.is_none(),
        broken,
        log_head_hash,
        first_seq: first.map(|l| l.record.seq),
        last_seq: last.map(|l| l.record.seq),
        first_prev_hash: first.and_then(|l| l.record.prev.clone()),
        first_hash: first.map(|l| l.hash.clone()),
        last_hash: last.map(|l| l.hash.clone()),
        legacy_in_range,
        export_sha256,
    };
    (out, proof)
}

/// Parse a timestamp for `--since` / `--until`: accepts integer Unix epoch milliseconds, or UTC
/// ISO-8601 (`YYYY-MM-DD`, `YYYY-MM-DDTHH:MM:SSZ`, `YYYY-MM-DDTHH:MM:SS.mmmZ`).
pub fn parse_timestamp_ms(s: &str) -> Result<u64, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("timestamp is empty".into());
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse::<u64>().map_err(|_| format!("timestamp {s:?} overflows u64 milliseconds"));
    }
    let bad = || format!("invalid timestamp {s:?}: use Unix milliseconds or UTC ISO-8601 (YYYY-MM-DD or YYYY-MM-DDTHH:MM:SS[.mmm]Z)");
    let num = |part: &str, len: usize| -> Result<u64, String> {
        if part.len() != len || !part.bytes().all(|b| b.is_ascii_digit()) { return Err(bad()); }
        part.parse::<u64>().map_err(|_| bad())
    };
    let (date, time) = if let Some((d, t)) = s.split_once(['T', 't', ' ']) {
        (d, Some(t))
    } else {
        (s, None)
    };
    let dp: Vec<&str> = date.split('-').collect();
    if dp.len() != 3 { return Err(bad()); }
    let (year, month, day) = (num(dp[0], 4)? as i64, num(dp[1], 2)? as u32, num(dp[2], 2)? as u32);
    if !(1..=12).contains(&month) || year < 1970 { return Err(bad()); }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => unreachable!(),
    };
    if day < 1 || day > max_day { return Err(bad()); }
    let (hour, min, sec, ms) = match time {
        None => (0u64, 0u64, 0u64, 0u64),
        Some(t) => {
            let t = t.strip_suffix(['Z', 'z']).ok_or_else(bad)?;
            let (hms, frac) = match t.split_once('.') {
                Some((h, f)) => (h, Some(f)),
                None => (t, None),
            };
            let tp: Vec<&str> = hms.split(':').collect();
            if tp.len() != 3 { return Err(bad()); }
            let (h, m, sc) = (num(tp[0], 2)?, num(tp[1], 2)?, num(tp[2], 2)?);
            if h > 23 || m > 59 || sc > 59 { return Err(bad()); }
            let ms = match frac {
                None => 0,
                Some(f) if (1..=3).contains(&f.len()) && f.bytes().all(|b| b.is_ascii_digit()) => {
                    let mut v = f.parse::<u64>().map_err(|_| bad())?;
                    for _ in f.len()..3 { v *= 10; }
                    v
                }
                Some(_) => return Err(bad()),
            };
            (h, m, sc, ms)
        }
    };
    // Howard Hinnant's days_from_civil (proleptic Gregorian calendar, 1970-01-01 = 0).
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    if days < 0 { return Err(bad()); }
    let secs = (days as u64).checked_mul(86_400)
        .and_then(|d| d.checked_add(hour * 3_600 + min * 60 + sec))
        .and_then(|x| x.checked_mul(1_000))
        .and_then(|x| x.checked_add(ms))
        .ok_or_else(bad)?;
    Ok(secs)
}

#[cfg(test)]
mod export_tests {
    use super::*;

    fn line(seq: u64, ts_ms: u64, prev: Option<&str>, detail: Option<&str>) -> ExportedLine {
        let record = AuditRecord {
            seq,
            ts_ms,
            session: "s-1".into(),
            event: "act".into(),
            app: Some("Mail".into()),
            detail: detail.map(str::to_string),
            result: "ok".into(),
            prev: prev.map(str::to_string),
        };
        let raw = serde_json::to_string(&record).unwrap();
        let hash = crate::sha256::hex(raw.as_bytes());
        ExportedLine { raw, record, hash }
    }

    #[test]
    fn filter_checks_inclusive_bounds_and_rejects_inverted_ranges() {
        let f = ExportFilter { from_seq: Some(2), to_seq: Some(4), since_ms: Some(200), until_ms: Some(400) };
        f.validate().unwrap();
        assert!(!f.matches(&line(1, 250, None, None).record));
        assert!(f.matches(&line(2, 200, None, None).record));
        assert!(f.matches(&line(4, 400, None, None).record));
        assert!(!f.matches(&line(3, 401, None, None).record));
        assert!(ExportFilter { from_seq: Some(5), to_seq: Some(4), ..Default::default() }.validate().is_err());
        assert!(ExportFilter { since_ms: Some(500), until_ms: Some(400), ..Default::default() }.validate().is_err());
    }

    #[test]
    fn timestamps_accept_epoch_ms_and_utc_iso8601_and_reject_bad_dates() {
        assert_eq!(parse_timestamp_ms("0").unwrap(), 0);
        assert_eq!(parse_timestamp_ms("1734912000123").unwrap(), 1_734_912_000_123);
        assert_eq!(parse_timestamp_ms("1970-01-01").unwrap(), 0);
        assert_eq!(parse_timestamp_ms("1970-01-01T00:00:01.5Z").unwrap(), 1_500);
        assert_eq!(parse_timestamp_ms("2024-02-29T00:00:00Z").unwrap(), 1_709_164_800_000);
        assert_eq!(parse_timestamp_ms("2026-12-23T13:30:00.250Z").unwrap(), 1_798_032_600_250);
        for bad in ["", "2025-02-29", "2026-13-01", "2026-01-01T12:00:00", "2026-01-01T12:00:00+02:00", "1969-12-31", "2026-01-01T24:00:00Z", "2026-01-01T00:00:00.1234Z"] {
            assert!(parse_timestamp_ms(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn csv_quotes_and_neutralizes_spreadsheet_formulas_on_text_columns_only() {
        assert_eq!(csv_field("plain", true), "plain");
        assert_eq!(csv_field("a,b\"c\nd", true), "\"a,b\"\"c\nd\"");
        for dangerous in ["=1+1", "+SUM(A1)", "-cmd", "@foo", "\tbar", "\rbaz", "＝1+1", "＋SUM(A1)", "－cmd", "＠foo"] {
            let got = csv_field(dangerous, true);
            assert!(got.starts_with("'") || got.starts_with("\"'"), "{dangerous:?} -> {got:?}");
        }
        assert_eq!(csv_field("-raw", false), "-raw");
    }

    #[test]
    fn a_csv_export_neutralizes_the_prev_and_hash_columns_too() {
        // a broken chain exported with --allow-broken carries whatever `prev` the file held
        // (mutation check: `csv_field(prev, false)` and the formula reaches the spreadsheet)
        let l = line(2, 200, Some("=HYPERLINK(\"http://x\")"), Some("ok"));
        let row = format_csv_row(&l);
        let cells: Vec<&str> = row.rsplitn(2, ",").collect();
        assert!(row.contains("\"'=HYPERLINK(\"\"http://x\"\")\""), "{row}");
        assert!(!cells[0].starts_with('='), "{row}");
        // an intact chain's hex hashes are unchanged
        let ok = line(1, 100, Some(&"0".repeat(64)), Some("ok"));
        assert!(format_csv_row(&ok).ends_with(&format!("{},{}", "0".repeat(64), ok.hash)));
    }

    #[test]
    fn proof_preserves_raw_jsonl_existing_redaction_and_chain_hashes() {
        let l1 = line(1, 100, Some(&"0".repeat(64)), Some("typed [redacted] (len=5)"));
        let l2 = line(2, 200, Some(&l1.hash), Some("=1+1, \"quoted\""));
        let (jsonl, p) = build_chain_proof(std::slice::from_ref(&l2), ExportFormat::Jsonl, 2, Some(l2.hash.clone()), None);
        assert_eq!(jsonl, format!("{}\n", l2.raw));
        assert!(jsonl.contains("quoted") && !jsonl.contains("'=1+1"), "JSONL stays exact raw bytes");
        assert!(p.chain_intact && p.source_records == 2 && p.exported_records == 1);
        assert_eq!(p.first_seq, Some(2));
        assert_eq!(p.last_seq, Some(2));
        assert_eq!(p.first_prev_hash.as_deref(), Some(l1.hash.as_str()));
        assert_eq!(p.first_hash.as_deref(), Some(l2.hash.as_str()));
        assert_eq!(p.last_hash.as_deref(), Some(l2.hash.as_str()));
        assert_eq!(p.log_head_hash.as_deref(), Some(l2.hash.as_str()));
        assert_eq!(p.export_sha256, crate::sha256::hex(jsonl.as_bytes()));

        let (csv, cp) = build_chain_proof(&[l1.clone(), l2.clone()], ExportFormat::Csv, 2, Some(l2.hash.clone()), Some("bad link".into()));
        assert!(!cp.chain_intact && cp.broken.as_deref() == Some("bad link"));
        let rows: Vec<&str> = csv.lines().collect();
        assert_eq!(rows[0], CSV_HEADER);
        assert!(rows[1].contains("typed [redacted] (len=5)"), "existing redaction preserved verbatim: {}", rows[1]);
        assert!(rows[2].contains("\"'=1+1, \"\"quoted\"\"\""), "CSV neutralizes formula and quotes: {}", rows[2]);
        assert_eq!(cp.export_sha256, crate::sha256::hex(csv.as_bytes()));
        assert!(cp.render().contains("BROKEN") && cp.render().contains(&l1.hash) && cp.render().contains(&l2.hash));
    }
}
// ---- end audit export ----
