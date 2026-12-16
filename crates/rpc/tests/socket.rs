//! End to end over a real unix socket, with the fake backend.
use deskhand_core::{Action, Api, ElementId, Engine, ErrorCode, FakePlatform, Policy};
use deskhand_rpc::{bind, serve, Client};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

struct Daemon {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Daemon {
    fn start(name: &str, policy: Policy) -> Self {
        let path = std::env::temp_dir().join(format!("dh-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = bind(&path).unwrap();
        let engine = Arc::new(Mutex::new(Engine::new(FakePlatform::new("TextEdit"), policy)));
        let stop = Arc::new(AtomicBool::new(false));
        let s = Arc::clone(&stop);
        let handle = std::thread::spawn(move || { serve(listener, engine, s).unwrap(); });
        Daemon { path, stop, handle: Some(handle) }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() { let _ = h.join(); }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn append(id: &str, t: &str) -> Action { Action::AppendText(ElementId(id.into()), t.into()) }

#[test]
fn client_drives_the_engine_over_the_socket() {
    let d = Daemon::start("drive", Policy::deny(vec![]));
    let mut c = Client::connect(&d.path).unwrap();

    let tree = c.tree("TextEdit").unwrap();
    assert_eq!(tree.find_first_role("AXTextArea").unwrap().id, "0.1");

    let o = c.act("TextEdit", &append("0.1", "hello")).unwrap();
    assert!(o.verified && !o.focus_stolen);
    assert_eq!(o.after.as_deref(), Some("hello"));

    // state persists in the daemon, and a second client sees it
    let mut c2 = Client::connect(&d.path).unwrap();
    assert_eq!(c2.tree("TextEdit").unwrap().find_by_id("0.1").unwrap().value.as_deref(), Some("hello"));

    let m = c.metrics().unwrap();
    assert_eq!((m.reads, m.actions), (2, 1));
    assert!(c.diagnostics().unwrap().iter().all(|k| k.ok));
}

#[test]
fn errors_keep_their_code_across_the_wire() {
    let d = Daemon::start("errs", Policy::deny(vec!["Mail".into()]));
    let mut c = Client::connect(&d.path).unwrap();
    assert_eq!(c.tree("Mail").unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(c.tree("Nope").unwrap_err(), ErrorCode::NotFound);
    assert_eq!(c.act("TextEdit", &append("9.9", "x")).unwrap_err(), ErrorCode::NotFound);
    assert_eq!(c.metrics().unwrap().policy_blocks, 1);
}

#[test]
fn raw_garbage_does_not_kill_the_connection() {
    let d = Daemon::start("raw", Policy::deny(vec![]));
    let s = UnixStream::connect(&d.path).unwrap();
    let mut w = s.try_clone().unwrap();
    let mut r = BufReader::new(s);
    let mut line = String::new();

    writeln!(w, "this is not json").unwrap();
    r.read_line(&mut line).unwrap();
    assert!(line.contains("-32700"), "{line}");

    line.clear();
    writeln!(w, r#"{{"jsonrpc":"2.0","id":7,"method":"metrics"}}"#).unwrap();
    r.read_line(&mut line).unwrap();
    assert!(line.contains(r#""id":7"#) && line.contains("result"), "{line}");
}

#[test]
fn oversize_request_is_rejected() {
    let d = Daemon::start("big", Policy::deny(vec![]));
    let s = UnixStream::connect(&d.path).unwrap();
    let mut w = s.try_clone().unwrap();
    let mut r = BufReader::new(s);
    let big = "x".repeat((1 << 20) + 10);
    let _ = writeln!(w, "{big}");
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    assert!(line.contains("request too large"), "{line}");
}

#[test]
fn bind_refuses_live_daemon_and_non_sockets_but_replaces_stale() {
    let d = Daemon::start("bind", Policy::deny(vec![]));
    let e = bind(&d.path).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse);

    let file = std::env::temp_dir().join(format!("dh-notsock-{}", std::process::id()));
    std::fs::write(&file, "x").unwrap();
    assert!(bind(&file).is_err());
    assert!(file.exists(), "must not delete a non-socket");
    std::fs::remove_file(&file).unwrap();

    // a socket file with nobody listening is stale and gets replaced
    let stale = std::env::temp_dir().join(format!("dh-stale-{}.sock", std::process::id()));
    drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
    assert!(stale.exists());
    let l = bind(&stale).unwrap();
    drop(l);
    let _ = std::fs::remove_file(&stale);
}

#[test]
fn connecting_to_nothing_is_unavailable() {
    let p = std::env::temp_dir().join("dh-nobody-home.sock");
    assert_eq!(Client::connect(&p).err(), Some(ErrorCode::Unavailable));
}
