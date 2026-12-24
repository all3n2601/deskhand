use crate::framing::{read_bounded_line, LineError};
use crate::transport::make_private;
use deskhand_core::sha256;
use deskhand_core::{AuditRecord, AuditSink, ErrorCode, NewEntry};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The `prev` of the very first record in a log: 64 zeros.
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";
/// Largest single JSONL record line accepted by the audit-log reader (4 MiB). Well above anything the
/// writer produces (every text field is clamped to `deskhand_core::MAX_FIELD_BYTES`), and above the 1 MiB
/// RPC request limit plus record overhead, so a record the daemon wrote can always be read back.
pub const MAX_RECORD_LINE: usize = 4 << 20;

/// Rotate once the file would grow past this many bytes (10 MB).
pub const DEFAULT_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// Previous files kept beside the active one (`audit.jsonl.1` is the newest of them). 0 = keep every one:
/// rotation archives and never deletes, because a log the audited party can make shorter by filling it
/// is not evidence. Deleting old history is a choice the person makes with `--audit-keep N`.
pub const DEFAULT_KEEP: usize = 0;

/// Rotation settings. `max_bytes == 0` never rotates; `keep == 0` keeps every rotated file, `keep == N`
/// deletes all but the newest N.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub max_bytes: u64,
    pub keep: usize,
}

impl Default for Options {
    fn default() -> Self { Self { max_bytes: DEFAULT_MAX_BYTES, keep: DEFAULT_KEEP } }
}

/// `audit.jsonl.3` for `audit.jsonl` and 3.
/// The numbers of the archives beside `path` (`name.1`, `name.2`, ...), found by listing the directory so
/// there is no cap on how many there are; ascending.
fn archive_numbers(path: &Path) -> Vec<usize> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().map(|n| n.to_string_lossy().into_owned())) else { return vec![] };
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    let prefix = format!("{name}.");
    let mut v: Vec<usize> = std::fs::read_dir(dir).into_iter().flatten().flatten()
        .filter_map(|e| e.file_name().to_string_lossy().strip_prefix(&prefix).and_then(|r| r.parse::<usize>().ok()))
        .filter(|&n| n > 0).collect();
    v.sort_unstable();
    v
}

/// Every file of the log at `path`: the rotated ones (oldest first) and then the active file, those that exist.
pub fn log_files(path: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = archive_numbers(path).into_iter().rev().map(|n| rotated(path, n)).collect();
    if path.exists() { files.push(path.to_path_buf()); }
    files
}

/// The lock file that says a process is writing the log at `path`: `.<name>.lock` next to it, hidden and not named
/// `<name>.*`, so nothing that collects the log's files (a shipper globbing `audit.jsonl*`) picks it up.
fn lock_path(path: &Path) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "audit".into());
    path.with_file_name(format!(".{name}.lock"))
}

/// Take the one-writer lock of the log at `path`, or refuse. Two writers on one file would each carry on from the last
/// hash they saw, so the second record of the pair would not chain to the first: the log would fork. The lock is an
/// advisory OS lock on `lock_path`, held for as long as the `FileLog` lives and let go by the OS when the process ends
/// (a crash leaves no stale lock). Readers (`audit --verify`, `audit export`, `--follow`) do not take it.
fn take_writer_lock(path: &Path) -> Result<File, String> {
    let lp = lock_path(path);
    let mut opts = OpenOptions::new();
    opts.create(true).truncate(false).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let f = opts.open(&lp).map_err(|e| format!("cannot open the audit log lock {}: {e}", lp.display()))?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "audit log {} is already being written by another deskhand process (a daemon, or another `deskhand mcp --audit`): a second writer would fork its hash chain. Give this one its own --audit file",
            path.display()
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(format!("cannot lock the audit log {}: {e}", lp.display())),
    }
}

fn rotated(path: &Path, n: usize) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(format!(".{n}"));
    PathBuf::from(s)
}

/// The first place the hash chain does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Break {
    pub file: PathBuf,
    pub line: usize,
    pub seq: u64,
    pub reason: String,
}

impl std::fmt::Display for Break {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: line {} (seq {}): {}", self.file.display(), self.line, self.seq, self.reason)
    }
}

/// What a verification found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    /// Files read, oldest first.
    pub files: Vec<PathBuf>,
    /// Records in those files.
    pub records: u64,
    /// Of those, records from before the hash chain existed (accepted without a hash).
    pub legacy: u64,
    /// Sequence number of the newest record (0 for an empty log).
    pub last_seq: u64,
    /// Hash of the newest record's line: what the next record will carry as `prev`. Write it down
    /// somewhere the log's writer cannot reach to detect the end of the log being cut off or rewritten.
    pub head: Option<String>,
    pub broken: Option<Break>,
}

/// The state a file is entered with: the last record of the file before it.
#[derive(Clone)]
struct Link { seq: u64, hash: String, chained: bool }

#[derive(Default)]
struct Scan {
    records: u64,
    legacy: u64,
    last: Option<Link>,
    broken: Option<Break>,
}

/// Read one file. Lines that do not parse and sequence numbers that do not run on by one are errors
/// (the log is damaged); a hash that does not match is recorded in `broken` and reading goes on.
/// `before` is the last record of the previous file, if there is one. With no `before`, `from_start`
/// says whether the file must begin at seq 1 (the active file does; the oldest rotated file may start
/// later because older ones were deleted).
fn scan(path: &Path, before: Option<Link>, from_start: bool) -> Result<Scan, String> {
    scan_with(path, before, from_start, |_, _, _| {})
}

fn scan_with(
    path: &Path,
    before: Option<Link>,
    from_start: bool,
    on_record: impl FnMut(&[u8], &AuditRecord, &str),
) -> Result<Scan, String> {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Scan { last: before, ..Scan::default() }),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    scan_reader_with(&mut BufReader::new(f), path, before, from_start, on_record)
}

fn scan_reader(r: &mut impl BufRead, path: &Path, before: Option<Link>, from_start: bool) -> Result<Scan, String> {
    scan_reader_with(r, path, before, from_start, |_, _, _| {})
}

fn scan_reader_with(
    r: &mut impl BufRead,
    path: &Path,
    before: Option<Link>,
    from_start: bool,
    mut on_record: impl FnMut(&[u8], &AuditRecord, &str),
) -> Result<Scan, String> {
    let mut out = Scan { last: before.clone(), ..Scan::default() };
    let mut prev: Option<Link> = before;
    let mut first = true;
    let mut n = 0usize;
    loop {
        let raw = match read_bounded_line(r, MAX_RECORD_LINE) {
            Ok(Some(b)) => b,
            Ok(None) => break,
            Err(LineError::Oversize { max }) => return Err(format!("line {}: record exceeds {max} byte limit", n + 1)),
            Err(LineError::Io(e)) => return Err(format!("line {}: {e}", n + 1)),
        };
        n += 1;
        let rec: AuditRecord = serde_json::from_slice(&raw).map_err(|e| format!("line {n}: not a valid record ({e})"))?;
        if rec.seq == 0 {
            return Err(format!("line {n}: invalid seq 0 (sequence numbers start at 1)"));
        }
        if let Some(p) = &prev {
            match p.seq.checked_add(1) {
                Some(want) if rec.seq == want => {}
                Some(_) if first => {
                    // across a rotation: the previous file's end and this file's start do not meet
                    note(&mut out.broken, path, n, rec.seq, format!("follows seq {} of the previous file but is numbered {}: a file was removed or replaced", p.seq, rec.seq));
                }
                Some(want) => {
                    return Err(format!("line {n}: expected seq {want}, found {}", rec.seq));
                }
                None if first => {
                    note(&mut out.broken, path, n, rec.seq, format!("follows seq {} of the previous file (overflow) and is numbered {}", p.seq, rec.seq));
                }
                None => {
                    return Err(format!("line {n}: sequence number overflow after seq {}", p.seq));
                }
            }
        }
        if first && prev.is_none() && from_start && rec.seq != 1 {
            note(&mut out.broken, path, n, rec.seq, format!("the log starts at seq {} but no previous file holds seq 1 to {}: they were removed", rec.seq, rec.seq - 1));
        }
        let expected = match (&prev, first) {
            (Some(p), _) => Some(p.hash.clone()),
            (None, true) if rec.seq == 1 => Some(GENESIS.to_string()),
            _ => None, // history before this record is gone, so its hash cannot be checked
        };
        let chained_before = prev.as_ref().is_some_and(|p| p.chained);
        match &rec.prev {
            Some(p) => {
                if let Some(e) = expected {
                    if *p != e {
                        note(&mut out.broken, path, n, rec.seq, if prev.is_some() {
                            format!("does not follow the record before it (seq {}): that record was altered, or records were removed, reordered or inserted", rec.seq.saturating_sub(1))
                        } else {
                            "the first record does not start the chain".to_string()
                        });
                    }
                }
            }
            None if chained_before => note(&mut out.broken, path, n, rec.seq, "a record without a hash after hashed records: it was inserted or rewritten".to_string()),
            None => out.legacy += 1,
        }
        let chained = rec.prev.is_some() || chained_before;
        let hash = sha256::hex(&raw);
        on_record(&raw, &rec, &hash);
        let link = Link { seq: rec.seq, hash, chained };
        out.last = Some(link.clone());
        prev = Some(link);
        out.records += 1;
        first = false;
    }
    Ok(out)
}

fn note(slot: &mut Option<Break>, file: &Path, line: usize, seq: u64, reason: String) {
    if slot.is_none() {
        *slot = Some(Break { file: file.to_path_buf(), line, seq, reason });
    }
}

/// Read at most the last `MAX_RECORD_LINE + 1` bytes of `f`, returning `(start_offset, bytes)`.
fn read_tail(f: &mut File) -> std::io::Result<(u64, Vec<u8>)> {
    let len = f.metadata()?.len();
    let cap = (MAX_RECORD_LINE as u64).saturating_add(2);
    let start = len.saturating_sub(cap);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(f, cap), &mut buf)?;
    Ok((start, buf))
}

/// The last record of the newest previous file, if any. Reads only the tail so a huge rotated file
/// cannot exhaust memory.
fn predecessor(path: &Path) -> Result<Option<Link>, String> {
    let prev = rotated(path, 1);
    let mut f = match File::open(&prev) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", prev.display())),
    };
    let (offset, bytes) = read_tail(&mut f).map_err(|e| format!("cannot read {}: {e}", prev.display()))?;
    let body = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    if body.is_empty() { return Ok(None); }
    let start = match body.iter().rposition(|&b| b == b'\n') {
        Some(i) => i + 1,
        None if offset > 0 => return Err(format!("{}: last line exceeds {MAX_RECORD_LINE} byte limit", prev.display())),
        None => 0,
    };
    let line = &body[start..];
    if line.len() > MAX_RECORD_LINE {
        return Err(format!("{}: last line exceeds {MAX_RECORD_LINE} byte limit", prev.display()));
    }
    let rec: AuditRecord = serde_json::from_slice(line).map_err(|e| format!("{}: last line is not a valid record ({e})", prev.display()))?;
    Ok(Some(Link { seq: rec.seq, hash: sha256::hex(line), chained: rec.prev.is_some() }))
}

/// Scan and verify an in-memory audit log (used by fuzzers and property tests).
pub fn scan_audit_bytes(bytes: &[u8]) -> Result<Report, String> {
    let mut cursor = std::io::Cursor::new(bytes);
    let s = scan_reader(&mut cursor, Path::new("<memory>"), None, true)?;
    let last_seq = s.last.as_ref().map_or(0, |l| l.seq);
    let head = s.last.map(|l| l.hash);
    Ok(Report { files: vec![], records: s.records, legacy: s.legacy, last_seq, head, broken: s.broken })
}

/// Check the active log file: every line parses and `seq` runs on by one with no gaps. Returns the
/// newest sequence number (the number of records ever written; equal to the line count until the
/// log first rotates). A missing file counts as empty. A hash chain that does not hold is not an error
/// here: see `verify_chain` and `FileLog::chain_break`.
pub fn verify(path: &Path) -> Result<u64, String> {
    let before = predecessor(path)?;
    Ok(scan(path, before, true)?.last.map_or(0, |l| l.seq))
}

/// Check the whole log: every rotated file that is still there, oldest first, then the active one,
/// with the hash chain followed across the joins. Reports the first broken link.
pub fn verify_chain(path: &Path) -> Result<Report, String> {
    // not stopping at a gap in the numbering: a removed file in the middle shows up as a jump in seq
    let mut files: Vec<PathBuf> = archive_numbers(path).into_iter().map(|n| rotated(path, n)).collect();
    files.reverse();
    if path.exists() { files.push(path.to_path_buf()); }
    let mut rep = Report::default();
    let mut link: Option<Link> = None;
    for f in files {
        let s = scan(&f, link.clone(), f == path).map_err(|e| format!("{}: {e}", f.display()))?;
        rep.records += s.records;
        rep.legacy += s.legacy;
        if rep.broken.is_none() { rep.broken = s.broken; }
        link = s.last;
        rep.files.push(f);
    }
    rep.last_seq = link.as_ref().map_or(0, |l| l.seq);
    rep.head = link.map(|l| l.hash);
    Ok(rep)
}

/// Export records matching `filter` across every rotated file (oldest first) and the active file,
/// verifying the ENTIRE hash chain as it reads. Returns the formatted output (`jsonl` or `csv`)
/// alongside the `ChainProof` (including `first_hash`, `last_hash`, `first_prev_hash`,
/// `log_head_hash`, `chain_intact`, and `broken` if any link failed).
pub fn export(
    path: &Path,
    filter: &deskhand_core::ExportFilter,
    format: deskhand_core::ExportFormat,
) -> Result<(String, deskhand_core::ChainProof), String> {
    filter.validate()?;
    let files = log_files(path);
    let mut source_records = 0u64;
    let mut broken: Option<Break> = None;
    let mut link: Option<Link> = None;
    let mut selected: Vec<deskhand_core::ExportedLine> = Vec::new();
    for f in files {
        let s = scan_with(&f, link.clone(), f == path, |raw, rec, hash| {
            if filter.matches(rec) {
                selected.push(deskhand_core::ExportedLine {
                    raw: String::from_utf8_lossy(raw).into_owned(),
                    record: rec.clone(),
                    hash: hash.to_string(),
                });
            }
        }).map_err(|e| format!("{}: {e}", f.display()))?;
        source_records += s.records;
        if broken.is_none() { broken = s.broken; }
        link = s.last;
    }
    let log_head_hash = link.map(|l| l.hash);
    let broken_str = broken.map(|b| b.to_string());
    Ok(deskhand_core::build_chain_proof(&selected, format, source_records, log_head_hash, broken_str))
}

/// Append-only JSONL audit log. Opened with O_APPEND and restricted to the current
/// user (mode 0600, or a user-only ACL on Windows); each record is one `write`
/// followed by `fsync`. Each record carries the SHA-256 of the line before it, so editing, removing,
/// inserting or reordering records is detected; the log still cannot stop someone who rewrites the
/// whole file and every hash after the change, or who cuts records off the end (keep the head hash
/// from `deskhand audit --verify` elsewhere to catch that). When the file reaches `max_bytes` it is
/// renamed to `<path>.1` (older ones shift up, the oldest beyond `keep` is deleted) and the chain and
/// the sequence numbers carry on in a new file.
pub struct FileLog {
    path: PathBuf,
    opts: Options,
    file: File,
    /// The one-writer lock (`take_writer_lock`), held for as long as this log is open.
    _lock: File,
    next_seq: u64,
    last_hash: String,
    /// Bytes in the file after the last complete record: where to cut back to if a write fails halfway.
    len: u64,
    /// The active file was renamed away but a new one could not be created yet.
    detached: bool,
    chain_break: Option<String>,
    rotation_warned: bool,
}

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

/// Decide whether an in-memory log ends with a torn `AuditRecord` tail that should be truncated.
/// Returns `Some(keep_len)` when the last unterminated line looks like a truncated record.
pub fn cut_torn_tail_bytes(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() || bytes.ends_with(b"\n") { return None; }
    let keep = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let tail = String::from_utf8_lossy(&bytes[keep..]);
    if serde_json::from_str::<AuditRecord>(&tail).is_ok() || !tail.starts_with("{\"seq\":") {
        // a complete record that only lacks its newline, or something that is not one of our records
        // cut short: not a crash artifact, so leave it to `verify` to judge
        return None;
    }
    Some(keep)
}

/// A crash in the middle of a write leaves a last line without its newline. That record never
/// completed, so it is cut off (and said so) rather than leaving the daemon unable to start. Any
/// other damage is still refused. Returns whether something was cut.
fn cut_torn_tail(path: &Path) -> Result<bool, String> {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let (offset, bytes) = read_tail(&mut f).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if bytes.is_empty() || bytes.ends_with(b"\n") { return Ok(false); }
    // If we started mid-file and saw no newline, the tail exceeds MAX_RECORD_LINE; leave it for verify.
    if offset > 0 && !bytes.contains(&b'\n') { return Ok(false); }
    let Some(rel_keep) = cut_torn_tail_bytes(&bytes) else { return Ok(false) };
    let keep = offset + rel_keep as u64;
    let f = OpenOptions::new().write(true).open(path).map_err(|e| format!("cannot repair {}: {e}", path.display()))?;
    f.set_len(keep).map_err(|e| format!("cannot repair {}: {e}", path.display()))?;
    Ok(true)
}

/// Flush a record to disk. On macOS `fsync` only reaches the drive's cache; `F_FULLFSYNC` makes the
/// drive write it out, so a power cut cannot lose an action's recorded intent.
fn flush(file: &File, full: bool) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    if full {
        use std::os::fd::AsRawFd;
        extern "C" { fn fcntl(fd: std::ffi::c_int, cmd: std::ffi::c_int, ...) -> std::ffi::c_int; }
        const F_FULLFSYNC: std::ffi::c_int = 51;
        // SAFETY: plain fcntl on a file descriptor we own, with no argument.
        if unsafe { fcntl(file.as_raw_fd(), F_FULLFSYNC) } == 0 { return Ok(()); }
        // some file systems refuse it: fall through to the ordinary flush
    }
    let _ = full;
    file.sync_data()
}


/// Create or open the active file for appending, private to this user.
fn open_active(path: &Path) -> Result<File, String> {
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
    Ok(file)
}

impl FileLog {
    /// Open with the default rotation (10 MB, 5 previous files).
    pub fn open(path: &Path) -> Result<Self, String> { Self::open_with(path, Options::default()) }

    /// Open (creating the directory and file if needed). Refuses to open a log with unreadable lines
    /// or a gap in its sequence, so a damaged history is never silently extended. A broken hash chain
    /// does not stop it: the first broken link is kept for `chain_break` (and `doctor`) and the log
    /// carries on from the last line as it is.
    pub fn open_with(path: &Path, opts: Options) -> Result<Self, String> {
        if opts.keep > 0 { eprintln!("warning: audit rotation keeps only the newest {} files; older history is deleted (--audit-keep 0 keeps it all)", opts.keep); }
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() && !dir.exists() {
                std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
                let _ = make_private(dir, 0o700);
            }
        }
        // before anything is changed (a torn tail cut, a record written): one writer per log
        let lock = take_writer_lock(path)?;
        if cut_torn_tail(path)? {
            eprintln!("audit log {}: dropped an incomplete last record (the previous run stopped mid-write)", path.display());
        }
        let before = predecessor(path)?;
        let s = scan(path, before, true).map_err(|e| format!("audit log {} is damaged: {e}", path.display()))?;
        let file = open_active(path)?;
        let len = file.metadata().map_err(|e| format!("cannot read audit log {}: {e}", path.display()))?.len();
        let (next_seq, last_hash) = match &s.last {
            Some(l) => (
                l.seq.checked_add(1).ok_or_else(|| format!("audit log {} sequence number overflow at seq {}", path.display(), l.seq))?,
                l.hash.clone(),
            ),
            None => (1, GENESIS.to_string()),
        };
        let chain_break = s.broken.map(|b| format!("the hash chain is broken at {b}"));
        if let Some(b) = &chain_break { eprintln!("warning: audit log {b}"); }
        Ok(Self { path: path.to_path_buf(), opts, file, _lock: lock, next_seq, last_hash, len, detached: false, chain_break, rotation_warned: false })
    }

    /// Move the full file aside and start a new one. Nothing is lost if this fails before the rename;
    /// after it, `detached` makes the next append try to create the new file first.
    fn rotate(&mut self) -> Result<(), ()> {
        // keep == 0 archives: every file shifts up one and nothing is removed
        let keep = if self.opts.keep == 0 { archive_numbers(&self.path).last().map_or(1, |n| n + 1) } else { self.opts.keep };
        if self.opts.keep > 0 { let _ = std::fs::remove_file(rotated(&self.path, keep)); }
        for i in (1..keep).rev() {
            let from = rotated(&self.path, i);
            let to = rotated(&self.path, i + 1);
            // never replace an archive: refusing to rotate keeps writing to the active file instead
            if to.exists() { return Err(()); }
            if from.exists() { std::fs::rename(&from, to).map_err(|_| ())?; }
        }
        if rotated(&self.path, 1).exists() { return Err(()); }
        std::fs::rename(&self.path, rotated(&self.path, 1)).map_err(|_| ())?;
        self.detached = true;
        self.reopen()
    }

    fn reopen(&mut self) -> Result<(), ()> {
        self.file = open_active(&self.path).map_err(|_| ())?;
        self.len = 0;
        self.detached = false;
        Ok(())
    }
}

impl AuditSink for FileLog {
    fn append(&mut self, e: NewEntry) -> Result<u64, ErrorCode> {
        if self.detached && self.reopen().is_err() { return Err(ErrorCode::Unavailable); }
        let e = e.clamped();
        let seq = self.next_seq;
        // the record of an action's intent is the one that must survive a power cut
        let full = e.event == "act.request";
        let rec = AuditRecord { seq, ts_ms: e.ts_ms, session: e.session, event: e.event, app: e.app, detail: e.detail, result: e.result, prev: Some(self.last_hash.clone()) };
        let mut line = serde_json::to_string(&rec).map_err(|_| ErrorCode::Unavailable)?;
        // cannot happen after clamping; refusing is the fail-closed backstop (the engine does not act on an
        // intent record that failed to append) rather than writing a line the reader would reject
        if line.len() > MAX_RECORD_LINE { return Err(ErrorCode::Unavailable); }
        let hash = sha256::hex(line.as_bytes());
        line.push('\n');
        if self.opts.max_bytes > 0 && self.len > 0 && self.len + line.len() as u64 > self.opts.max_bytes && self.rotate().is_err() {
            if self.detached { return Err(ErrorCode::Unavailable); }
            // could not move the file aside: keep writing to it rather than lose records
            if !self.rotation_warned {
                self.rotation_warned = true;
                eprintln!("warning: cannot rotate audit log {}; it will keep growing", self.path.display());
            }
        }
        let written = self.file.write_all(line.as_bytes()).and_then(|()| flush(&self.file, full));
        if written.is_err() {
            // do not leave half a record behind: the next append would follow it on the same line
            let _ = self.file.set_len(self.len);
            return Err(ErrorCode::Unavailable);
        }
        self.len += line.len() as u64;
        self.next_seq += 1;
        self.last_hash = hash;
        Ok(seq)
    }

    fn chain_break(&self) -> Option<String> { self.chain_break.clone() }
}

/// Identity of the file behind a path or handle, to notice that it was rotated away.
fn identity(m: &std::fs::Metadata) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (m.dev(), m.ino())
    }
    #[cfg(not(unix))]
    {
        let t = m.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64);
        (0, t)
    }
}

/// `seq` of a record line, if it parses.
fn seq_of(line: &[u8]) -> Option<u64> {
    #[derive(serde::Deserialize)]
    struct S { seq: u64 }
    serde_json::from_slice::<S>(line).ok().map(|s| s.seq)
}

/// First complete line's `seq` in `path`, if readable.
#[cfg(not(unix))]
fn first_seq_of(path: &Path) -> Option<u64> {
    let f = File::open(path).ok()?;
    let (line, terminated) = crate::framing::read_bounded_line_with_terminator(&mut BufReader::new(f), MAX_RECORD_LINE).ok()??;
    if !terminated { return None; }
    seq_of(&line)
}

/// Whether `path` now names a different file than the open handle (`me`, `pos`, `first_seq`).
/// On Windows, NTFS creation-time tunneling can give a newly created replacement the same `created()`
/// timestamp as the file that was just renamed away, so size shrinkage and a changed starting `seq`
/// are also checked.
fn rotated_away(path: &Path, me: (u64, u64), pos: u64, first_seq: Option<u64>) -> bool {
    let Ok(m) = std::fs::metadata(path) else { return false };
    if identity(&m) != me { return true; }
    #[cfg(not(unix))]
    {
        if m.len() < pos { return true; }
        if let (Some(want), Some(got)) = (first_seq, first_seq_of(path)) {
            if got != want { return true; }
        }
    }
    #[cfg(unix)]
    let _ = (pos, first_seq);
    false
}

/// Write the whole lines in `bytes` that are newer than `*last_seq`; returns how many bytes were whole lines.
fn print_newer(bytes: &[u8], last_seq: &mut u64, out: &mut dyn Write) -> std::io::Result<usize> {
    let complete = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    for l in bytes[..complete].split_inclusive(|&b| b == b'\n') {
        match seq_of(l) {
            Some(s) if s <= *last_seq => {}
            Some(s) => { out.write_all(l)?; *last_seq = s; }
            None => out.write_all(l)?,
        }
    }
    Ok(complete)
}

/// The records newer than `last_seq` that the archive files hold, keyed by sequence number. `scan` returns the
/// contents of every archive at one moment; it is called again (after `pause`) until the numbers run on from
/// `last_seq` to the record before `first` (the start of the new active file) with no gap, or `passes` run out.
/// Keying by number, not by file name, is what makes this safe: names shift while the writer rotates.
fn gather(last_seq: u64, first: Option<u64>, passes: usize, mut scan: impl FnMut() -> Vec<Vec<u8>>, mut pause: impl FnMut()) -> std::collections::BTreeMap<u64, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    for _ in 0..passes {
        for b in scan() {
            let whole = b.iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
            for l in b[..whole].split_inclusive(|&c| c == b'\n') {
                if let Some(sq) = seq_of(l) { if sq > last_seq { found.entry(sq).or_insert_with(|| l.to_vec()); } }
            }
        }
        let want_to = first.map_or(last_seq, |f| f.saturating_sub(1));
        let Some(start) = last_seq.checked_add(1) else { break };
        if (start..=want_to).all(|q| found.contains_key(&q)) { break; }
        pause();
    }
    found
}

/// Print the last `last` lines of the log, then every line added after, until `stop` is set. Carries on
/// across a rotation: the rest of the old file is printed first, then whatever rotated files hold
/// records not printed yet (the log can rotate more than once between two polls), then the new file.
/// Waits for the file to appear. Only whole lines are printed.
pub fn follow(path: &Path, last: usize, out: &mut dyn Write, stop: &AtomicBool, poll: Duration) -> std::io::Result<()> {
    let sleep = |stop: &AtomicBool| { if !stop.load(Ordering::Relaxed) { std::thread::sleep(poll); } };
    let mut file = loop {
        match File::open(path) {
            Ok(f) => break f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if stop.load(Ordering::Relaxed) { return Ok(()); }
                sleep(stop);
            }
            Err(e) => return Err(e),
        }
    };
    // the backlog: read it all, keep the newest lines
    let mut text = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut text)?;
    let complete = text.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let lines: Vec<&[u8]> = text[..complete].split_inclusive(|&b| b == b'\n').collect();
    for l in &lines[lines.len().saturating_sub(last)..] { out.write_all(l)?; }
    out.flush()?;
    let mut last_seq = lines.last().and_then(|l| seq_of(l)).unwrap_or(0);
    let mut first_seq = lines.first().and_then(|l| seq_of(l));
    let mut me = identity(&file.metadata()?);
    let mut reader = BufReader::new(file);
    // a partly written last line is read again once it is complete
    let mut pos = complete as u64;
    std::io::Seek::seek(&mut reader, std::io::SeekFrom::Start(pos))?;
    let mut buf = Vec::new();
    let mut switching = false;
    while !stop.load(Ordering::Relaxed) {
        let remaining = (MAX_RECORD_LINE as u64).saturating_add(1).saturating_sub(buf.len() as u64);
        let n = std::io::Read::take(&mut reader, remaining).read_until(b'\n', &mut buf)?;
        if buf.len() > MAX_RECORD_LINE && buf.last() != Some(&b'\n') {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("audit record exceeds {MAX_RECORD_LINE} byte limit")));
        }
        if n > 0 && buf.last() == Some(&b'\n') {
            pos += buf.len() as u64;
            if first_seq.is_none() { first_seq = seq_of(&buf); }
            print_newer(&buf, &mut last_seq, out)?;
            out.flush()?;
            buf.clear();
            continue;
        }
        // at the end of what is written so far
        if rotated_away(path, me, pos, first_seq) {
            if !switching { switching = true; continue; } // read what was written just before the move once more
            // The new active file is read first (held, not printed), then the archives are read until
            // nothing is missing between what was printed and the start of the new file. The writer can rotate
            // again while this runs, and printing the new file before the archives had been read would skip
            // the records that moved into an archive in between.
            if let Ok(mut f) = File::open(path) {
                let id = identity(&f.metadata()?);
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut f, &mut bytes)?;
                let whole = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
                let first = bytes[..whole].split_inclusive(|&b| b == b'\n').next().and_then(seq_of);
                // Archive names shift while the writer rotates, so a name read a moment after it was listed can
                // be a different file. Records are therefore gathered by their sequence number from every
                // archive, as many passes as it takes for the numbers to run on without a gap into the new
                // file, and only then printed in order.
                let found = gather(last_seq, first, 200, || {
                    archive_numbers(path).into_iter().filter_map(|n| std::fs::read(rotated(path, n)).ok()).collect()
                }, || std::thread::sleep(poll));
                for (sq, l) in &found { out.write_all(l)?; last_seq = *sq; }
                me = id;
                print_newer(&bytes[..whole], &mut last_seq, out)?;
                first_seq = first;
                out.flush()?;
                pos = whole as u64;
                reader = BufReader::new(f);
                std::io::Seek::seek(&mut reader, std::io::SeekFrom::Start(pos))?;
                buf.clear();
                switching = false;
                continue;
            }
        } else {
            switching = false;
        }
        sleep(stop);
    }
    Ok(())
}

#[cfg(test)]
mod gather_tests {
    use super::gather;

    fn file(seqs: &[u64]) -> Vec<u8> { seqs.iter().map(|s| format!("{{\"seq\":{s}}}\n")).collect::<String>().into_bytes() }
    fn seqs(m: &std::collections::BTreeMap<u64, Vec<u8>>) -> Vec<u64> { m.keys().copied().collect() }

    #[test]
    fn records_come_back_in_order_whatever_order_the_files_are_read_in() {
        let m = gather(4, Some(13), 3, || vec![file(&[9, 10, 11, 12]), file(&[5, 6, 7, 8])], || {});
        assert_eq!(seqs(&m), (5..=12).collect::<Vec<_>>());
    }

    #[test]
    fn a_file_missed_because_the_names_shifted_is_found_on_the_next_pass() {
        // pass 1: the writer rotated between the listing and the reads, so the file holding 5..8 was not seen;
        // pass 2 sees everything. Before, the later file moved last_seq past the gap and 5..8 were lost.
        let mut pass = 0;
        let mut paused = 0;
        let m = gather(4, Some(13), 5, || { pass += 1; if pass == 1 { vec![file(&[9, 10, 11, 12])] } else { vec![file(&[5, 6, 7, 8]), file(&[9, 10, 11, 12])] } }, || paused += 1);
        assert_eq!(seqs(&m), (5..=12).collect::<Vec<_>>());
        assert_eq!((pass, paused), (2, 1));
    }

    #[test]
    fn it_gives_up_after_its_passes_and_returns_what_it_has() {
        let m = gather(4, Some(13), 3, || vec![file(&[9, 10])], || {});
        assert_eq!(seqs(&m), vec![9, 10]);
    }

    #[test]
    fn nothing_new_and_an_empty_new_file_need_one_pass() {
        let mut passes = 0;
        let m = gather(4, None, 5, || { passes += 1; vec![file(&[1, 2, 3, 4])] }, || {});
        assert!(m.is_empty() && passes == 1);
        let m = gather(4, Some(5), 5, Vec::new, || {});
        assert!(m.is_empty(), "the new file starts right after what was printed");
    }
}
