//! Window-level leases and handoff (R7.6) with the real binary: a fake-backend daemon (one window, `0`, "Untitled"), an agent
//! session, and the person's side (`deskhand leases ...`) in another process on a connection with no session. The two-window
//! scenarios are in core and rpc; this one is the command and its refusals.
use deskhand_core::{Action, Api, ElementId, ErrorCode};
use deskhand_rpc::Client;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

struct Daemon { child: Child, sock: PathBuf, audit: PathBuf, _stderr: BufReader<std::process::ChildStderr> }

impl Daemon {
    fn start() -> Self {
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let sock = std::env::temp_dir().join(format!("dh-lease-{}-{n}.sock", std::process::id()));
        // always an audit file of its own: a daemon with none writes to the person's real default log
        let audit = std::env::temp_dir().join(format!("dh-lease-{}-{n}.audit.jsonl", std::process::id()));
        let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
        let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).stderr(Stdio::piped()).spawn().unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        stderr.read_line(&mut line).unwrap();
        assert!(line.contains("listening"), "daemon said: {line}");
        Daemon { child, sock, audit, _stderr: stderr }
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
        let _ = (std::fs::remove_file(&self.sock), std::fs::remove_file(&self.audit));
    }
}

fn append() -> Action { Action::AppendText(ElementId("0.1".into()), "x".into()) }

#[test]
fn a_person_lists_takes_back_and_gives_back_a_window_from_the_command_line() {
    let d = Daemon::start();
    let mut agent = Client::connect_named(&d.sock, "agent").unwrap();
    agent.lease_window("TextEdit", "0", None).unwrap();
    agent.act("TextEdit", &append()).unwrap();

    let (ok, out, err) = d.cli(&["leases", "list"]);
    assert!(ok, "{err}");
    assert!(out.contains("TextEdit window [0] \"Untitled\"") && out.contains("(agent)"), "{out}");
    let (ok, out, _) = d.cli(&["leases", "list", "--json"]);
    assert!(ok && out.contains("\"scope\":\"window\"") && out.contains("\"name\":\"agent\""), "{out}");

    let (ok, out, err) = d.cli(&["leases", "take-back", "TextEdit", "0", "--for", "60"]);
    assert!(ok, "{err}");
    assert!(out.contains("took back TextEdit window [0]") && out.contains("dropped:") && out.contains("agent"), "{out}");
    assert_eq!(agent.act("TextEdit", &append()).unwrap_err(), ErrorCode::NoLease, "the agent is not handed the app instead");
    assert!(agent.error_detail().unwrap_or_default().contains("the person"));
    assert_eq!(agent.lease_window("TextEdit", "0", None).unwrap_err(), ErrorCode::Locked);
    let (_, out, _) = d.cli(&["leases", "list"]);
    assert!(out.contains("the person"), "{out}");

    let (ok, out, err) = d.cli(&["leases", "give-back", "TextEdit", "0"]);
    assert!(ok && out.contains("gave back"), "{out} {err}");
    agent.lease_window("TextEdit", "0", None).unwrap();
    // nothing of the person's left to give back, and a window that is not there cannot be taken
    let (ok, _, err) = d.cli(&["leases", "give-back", "TextEdit", "0"]);
    assert!(!ok && err.contains("not found"), "{err}");
    let (ok, _, err) = d.cli(&["leases", "take-back", "TextEdit", "9"]);
    assert!(!ok && err.contains("not found"), "{err}");
    // the whole app
    let (ok, out, err) = d.cli(&["leases", "take-back", "TextEdit"]);
    assert!(ok && out.contains("took back TextEdit:"), "{out} {err}");
    assert_eq!(agent.act("TextEdit", &append()).unwrap_err(), ErrorCode::NoLease);
}

#[test]
fn the_command_is_for_a_daemon_and_an_agent_connection_is_refused() {
    let d = Daemon::start();
    let (ok, _, err) = bin().args(["leases", "list"]).output().map(|o| (o.status.success(), String::new(), String::from_utf8_lossy(&o.stderr).into_owned())).unwrap();
    assert!(!ok && err.contains("--daemon"), "{err}");
    let mut agent = Client::connect_named(&d.sock, "agent").unwrap();
    assert_eq!(agent.take_back("TextEdit", None, None).unwrap_err(), ErrorCode::PolicyBlocked);
}
