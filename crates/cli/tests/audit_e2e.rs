//! The real binary: `deskhand audit --verify|--follow` and a daemon that rotates and reports a broken chain.
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

fn tmp(name: &str) -> PathBuf {
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::env::temp_dir().join(format!("dh-audit-e2e-{name}-{}-{n}", std::process::id()))
}

struct Daemon { child: Child, sock: PathBuf }

impl Daemon {
    fn start(audit: &Path, extra: &[&str]) -> Self {
        let sock = tmp("sock");
        let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(audit).args(extra)
            .stderr(Stdio::piped()).spawn().unwrap();
        // the chain warning, if any, comes before the listening line
        let mut rd = BufReader::new(child.stderr.take().unwrap());
        let mut said = String::new();
        loop {
            let mut line = String::new();
            assert!(rd.read_line(&mut line).unwrap() > 0, "daemon exited: {said}");
            said += &line;
            if line.contains("listening") { break; }
        }
        std::thread::spawn(move || { let mut s = String::new(); let _ = std::io::Read::read_to_string(&mut rd, &mut s); });
        Daemon { child, sock }
    }
    fn cli(&self, args: &[&str]) -> (bool, String) {
        let o = bin().args(args).arg("--socket").arg(&self.sock).output().unwrap();
        (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.sock);
    }
}

fn audit(args: &[&str], log: &Path) -> (bool, String) {
    let o = bin().arg("audit").args(args).arg("--audit").arg(log).output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

/// A log with a few real records, written by a daemon.
fn make_log(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let log = dir.join("audit.jsonl");
    let d = Daemon::start(&log, &[]);
    for _ in 0..3 { d.cli(&["tree", "TextEdit"]); }
    let t0 = std::time::Instant::now();
    while std::fs::read_to_string(&log).unwrap_or_default().lines().count() < 9 {
        assert!(t0.elapsed().as_secs() < 5, "daemon wrote too little");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(d);
    log
}

#[test]
fn verify_passes_on_a_good_log_and_fails_on_an_edited_one() {
    let dir = tmp("verify");
    let log = make_log(&dir);
    let (ok, out) = audit(&["--verify"], &log);
    assert!(ok, "{out}");
    assert!(out.contains("hash chain intact") && out.contains("head hash: "), "{out}");

    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(&log, text.replacen("\"result\":\"ok\"", "\"result\":\"no\"", 1)).unwrap();
    let (ok, out) = audit(&["--verify"], &log);
    assert!(!ok, "{out}");
    assert!(out.contains("HASH CHAIN BROKEN") && out.contains("line 2"), "{out}");
    // without --verify it still shows the log, with the warning
    let (ok, out) = audit(&[], &log);
    assert!(ok && out.contains("HASH CHAIN BROKEN") && out.contains("\"seq\":1"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_daemon_starts_on_a_broken_chain_and_says_so_in_doctor_and_metrics() {
    let dir = tmp("doctor");
    let log = make_log(&dir);
    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(&log, text.replacen("\"result\":\"ok\"", "\"result\":\"no\"", 1)).unwrap();
    let d = Daemon::start(&log, &[]);
    let (ok, out) = d.cli(&["doctor"]);
    assert!(!ok, "{out}");
    assert!(out.contains("[FAIL] audit chain: the hash chain is broken at") && out.contains("line 2"), "{out}");
    let (_, out) = d.cli(&["tree", "TextEdit", "--metrics"]);
    assert!(out.contains("tree: "), "{out}");
    let (_, out) = d.cli(&["tree", "TextEdit", "--metrics", "--json"]);
    assert!(out.contains("\"audit_chain_broken\":true"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_healthy_daemon_reports_an_intact_chain() {
    let dir = tmp("healthy");
    std::fs::create_dir_all(&dir).unwrap();
    let d = Daemon::start(&dir.join("audit.jsonl"), &[]);
    let (ok, out) = d.cli(&["doctor"]);
    assert!(ok && out.contains("[ok] audit chain: intact"), "{out}");
    let (_, out) = d.cli(&["tree", "TextEdit", "--metrics"]);
    assert!(out.contains("\"audit_chain_broken\":false"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_daemon_rotates_at_the_configured_size_and_verify_follows_the_chain() {
    let dir = tmp("rotate");
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("audit.jsonl");
    let d = Daemon::start(&log, &["--audit-max-bytes", "1500", "--audit-keep", "3"]);
    for _ in 0..8 { d.cli(&["tree", "TextEdit"]); }
    let t0 = std::time::Instant::now();
    while !dir.join("audit.jsonl.2").exists() {
        assert!(t0.elapsed().as_secs() < 5, "never rotated");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(d);
    assert!(!dir.join("audit.jsonl.4").exists());
    let (ok, out) = audit(&["--verify"], &log);
    assert!(ok && out.contains("hash chain intact") && out.contains("file(s)"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn follow_streams_new_records_until_killed() {
    let dir = tmp("follow");
    let log = make_log(&dir);
    let mut f = bin().args(["audit", "--follow", "--audit"]).arg(&log).stdout(Stdio::piped()).spawn().unwrap();
    let mut rd = BufReader::new(f.stdout.take().unwrap());
    let mut line = String::new();
    // the backlog first (9 or more records, newest 20 shown)
    rd.read_line(&mut line).unwrap();
    assert!(line.starts_with("{\"seq\":1,"), "{line}");
    for _ in 1..9 { line.clear(); rd.read_line(&mut line).unwrap(); }
    // then a record written while it runs
    let d = Daemon::start(&log, &[]);
    d.cli(&["tree", "TextEdit"]);
    line.clear();
    rd.read_line(&mut line).unwrap();
    assert!(line.starts_with("{\"seq\":10,"), "a new session record follows the backlog: {line}");
    let _ = f.kill();
    let _ = f.wait();
    drop(d);
    let _ = std::fs::remove_dir_all(&dir);
}
