use crate::transport::make_private;
use deskhand_core::{AuditRecord, AuditSink, ErrorCode, NewEntry};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// `$DESKHAND_AUDIT`, else the per-user state dir:
/// macOS `~/Library/Application Support/deskhand/audit.jsonl`,
/// Windows `%LOCALAPPDATA%\deskhand\audit.jsonl`,
/// elsewhere `$XDG_STATE_HOME` or `~/.local/state` + `/deskhand/audit.jsonl`.
pub fn default_audit_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("DESKHAND_AUDIT") {
        return Some(PathBuf::from(p));
    }
    if cfg!(windows) {
        let dir = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).or_else(|| {
            std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("AppData").join("Local"))
        })?;
        return Some(dir.join("deskhand").join("audit.jsonl"));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let dir = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/deskhand")
    } else {
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/state")).join("deskhand")
    };
    Some(dir.join("audit.jsonl"))
}

/// Check a log file: every line parses and `seq` runs 1, 2, 3 ... with no gaps.
/// Returns the number of records. A missing file counts as empty.
pub fn verify(path: &Path) -> Result<u64, String> {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let mut expect = 1u64;
    for (i, line) in BufReader::new(f).lines().enumerate() {
        let line = line.map_err(|e| format!("line {}: {e}", i + 1))?;
        let rec: AuditRecord = serde_json::from_str(&line).map_err(|e| format!("line {}: not a valid record ({e})", i + 1))?;
        if rec.seq != expect {
            return Err(format!("line {}: expected seq {expect}, found {}", i + 1, rec.seq));
        }
        expect += 1;
    }
    Ok(expect - 1)
}

/// Append-only JSONL audit log. Opened with O_APPEND and restricted to the current
/// user (mode 0600, or a user-only ACL on Windows); each record is one `write`
/// followed by `fsync`. Not tamper-evident (no hash chain yet): it detects gaps
/// and corruption, not a determined editor with file access.
pub struct FileLog {
    file: File,
    next_seq: u64,
}

impl FileLog {
    /// Open (creating the directory and file if needed). Refuses to open a log
    /// that fails `verify`, so a damaged history is never silently extended.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() && !dir.exists() {
                std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
                let _ = make_private(dir, 0o700);
            }
        }
        let count = verify(path).map_err(|e| format!("audit log {} is damaged: {e}", path.display()))?;
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(path).map_err(|e| format!("cannot open audit log {}: {e}", path.display()))?;
        // Fail closed: a log other users can read is not an audit log.
        make_private(path, 0o600).map_err(|e| format!("cannot restrict audit log {}: {e}", path.display()))?;
        Ok(Self { file, next_seq: count + 1 })
    }
}

impl AuditSink for FileLog {
    fn append(&mut self, e: NewEntry) -> Result<u64, ErrorCode> {
        let seq = self.next_seq;
        let rec = AuditRecord { seq, ts_ms: e.ts_ms, session: e.session, event: e.event, app: e.app, detail: e.detail, result: e.result };
        let mut line = serde_json::to_string(&rec).map_err(|_| ErrorCode::Unavailable)?;
        line.push('\n');
        self.file.write_all(line.as_bytes()).map_err(|_| ErrorCode::Unavailable)?;
        self.file.sync_data().map_err(|_| ErrorCode::Unavailable)?;
        self.next_seq += 1;
        Ok(seq)
    }
}
