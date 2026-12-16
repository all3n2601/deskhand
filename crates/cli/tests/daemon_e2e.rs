//! Runs the real `deskhand` binary: a fake-backend daemon plus CLI clients.
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

struct Daemon { child: Child, sock: PathBuf, audit: PathBuf }

impl Daemon {
    fn start(extra: &[&str]) -> Self {
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst); // tests run in parallel: unique paths
        let sock = std::env::temp_dir().join(format!("dh-e2e-{}-{n}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let audit = std::env::temp_dir().join(format!("dh-e2e-{}-{n}.audit.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&audit);
        let mut child = bin()
            .args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).args(extra)
            .stderr(Stdio::piped()).spawn().unwrap();
        // wait for the "listening" line so clients do not race the bind
        let mut line = String::new();
        BufReader::new(child.stderr.take().unwrap()).read_line(&mut line).unwrap();
        assert!(line.contains("listening"), "daemon said: {line}");
        Daemon { child, sock, audit }
    }

    fn cli(&self, args: &[&str]) -> (bool, String, String) {
        let o = bin().args(args).arg("--socket").arg(&self.sock).output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.sock);
        let _ = std::fs::remove_file(&self.audit);
    }
}

#[test]
fn cli_talks_to_the_daemon_and_state_persists() {
    let d = Daemon::start(&[]);
    let (ok, out, err) = d.cli(&["append", "TextEdit", "--role", "AXTextArea", "hello", "--metrics"]);
    assert!(ok, "{err}");
    assert!(out.contains("verified") && out.contains("\"hello\""), "{out}");
    assert!(err.contains("\"focus_steals\":0"), "{err}");

    // a separate CLI process sees what the first one wrote: state lives in the daemon
    let (ok, out, _) = d.cli(&["tree", "TextEdit"]);
    assert!(ok);
    assert!(out.contains("= \"hello\""), "{out}");

    let (ok, out, _) = d.cli(&["doctor"]);
    assert!(ok && out.contains("[ok]"), "{out}");
}

#[test]
fn daemon_policy_applies_to_clients() {
    let d = Daemon::start(&["--deny", "TextEdit"]);
    let (ok, _, err) = d.cli(&["tree", "TextEdit"]);
    assert!(!ok);
    assert!(err.contains("policy_blocked"), "{err}");
}

#[test]
fn no_daemon_is_a_clear_error() {
    let o = bin().args(["tree", "TextEdit", "--socket", "/tmp/dh-definitely-not-here.sock"]).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("unavailable"));
}

#[test]
fn the_daemon_writes_an_audit_log_the_cli_can_verify() {
    let d = Daemon::start(&[]);
    d.cli(&["append", "TextEdit", "--role", "AXTextArea", "top-secret"]);
    // the CLI process exits, which closes its session; wait for the close record
    let t0 = std::time::Instant::now();
    loop {
        let raw = std::fs::read_to_string(&d.audit).unwrap_or_default();
        if raw.contains("session.close") { break; }
        assert!(t0.elapsed().as_secs() < 3, "no session.close in log: {raw}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let o = bin().args(["audit", "--audit"]).arg(&d.audit).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{out}");
    assert!(out.contains("sequence intact") && out.contains("act.request"), "{out}");
    assert!(out.contains("name=cli"), "{out}");
    assert!(!out.contains("top-secret"), "appended text must never be logged: {out}");
}

#[test]
fn a_damaged_audit_log_stops_the_daemon_from_starting() {
    let audit = std::env::temp_dir().join(format!("dh-e2e-bad-{}.audit.jsonl", std::process::id()));
    std::fs::write(&audit, "{\"seq\":5}\n").unwrap();
    let sock = std::env::temp_dir().join(format!("dh-e2e-bad-{}.sock", std::process::id()));
    let o = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("damaged"));
    assert!(!sock.exists(), "must not have bound the socket");
    let _ = std::fs::remove_file(&audit);
}

#[test]
fn watch_prints_a_change_another_cli_makes() {
    let d = Daemon::start(&[]);
    let watcher = bin()
        .args(["watch", "TextEdit", "--kinds", "value_changed", "--count", "1", "--socket"]).arg(&d.sock)
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    // give the watcher time to subscribe, then change something from another process
    std::thread::sleep(std::time::Duration::from_millis(400));
    let (ok, _, err) = d.cli(&["append", "TextEdit", "--role", "AXTextArea", "ping"]);
    assert!(ok, "{err}");
    let out = watcher.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{} / {}", text, String::from_utf8_lossy(&out.stderr));
    assert!(text.contains("value_changed TextEdit [0.1]") && text.contains("\"ping\""), "{text}");
}

#[test]
fn watch_stops_after_the_time_limit_and_rejects_bad_kinds() {
    let d = Daemon::start(&[]);
    let t0 = std::time::Instant::now();
    let (ok, out, _) = d.cli(&["watch", "TextEdit", "--for", "1"]);
    assert!(ok && out.is_empty());
    assert!(t0.elapsed().as_secs() < 5);
    let (ok, _, err) = d.cli(&["watch", "TextEdit", "--kinds", "bogus", "--for", "1"]);
    assert!(!ok && err.contains("invalid_input"), "{err}");
    let (ok, _, err) = d.cli(&["watch", "Mail", "--for", "1"]);
    assert!(!ok && err.contains("not_found"), "{err}");
}
