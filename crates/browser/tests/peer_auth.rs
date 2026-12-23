//! B1: who may be the browser's native host on the bridge socket. A real socket, a real `BrowserBridge`, and peers that
//! are wrong in one way each. A peer that fails any check is closed without an answer, counted and reported, and never
//! attached; the one that is right in every way attaches (the control in each test).
use deskhand_browser::peer::auth_line;
#[cfg(unix)]
use deskhand_browser::peer::PeerFacts;
use deskhand_browser::{BridgeAuth, BrowserBridge, PeerRefusal, SitePolicy};
#[cfg(unix)]
use deskhand_rpc::PeerCred;
use deskhand_rpc::Stream;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SECRET: &str = "feedfacefeedfacefeedfacefeedfacefeedfacefeedfacefeedfacefeedface";

struct Rig {
    bridge: BrowserBridge,
    path: PathBuf,
    stop: Arc<AtomicBool>,
    reports: Receiver<PeerRefusal>,
}

impl Rig {
    fn new(name: &str, auth: BridgeAuth) -> Self { Self::with(name, auth, |b| b) }

    fn with(name: &str, auth: BridgeAuth, tune: impl FnOnce(BrowserBridge) -> BrowserBridge) -> Self {
        let path = std::env::temp_dir().join(format!("dh-peer-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = deskhand_rpc::bind(&path).unwrap();
        let (tx, reports) = channel();
        let bridge = tune(BrowserBridge::new(SitePolicy::allow_all()).with_auth(auth).with_refusal_reports(tx));
        let stop = Arc::new(AtomicBool::new(false));
        let (b, s) = (bridge.clone(), Arc::clone(&stop));
        std::thread::spawn(move || { let _ = b.serve(listener, s); });
        Rig { bridge, path, stop, reports }
    }

    /// Connect, say what a host says (`secret` first, then the hello), and return the stream.
    fn host(&self, secret: Option<&str>) -> Stream {
        let s = Stream::connect(&self.path).unwrap();
        // A refused peer is closed at once, before it has said anything (the kernel names the uid first), so these writes can
        // meet a closed socket: `BrokenPipe` is the refusal arriving early, not a failure of the rig.
        if let Some(sec) = secret { let _ = (&s).write_all(auth_line(sec).as_bytes()); }
        let _ = writeln!(&s, "{}", json!({"type": "hello", "browser": "chrome"}));
        s
    }

    fn attached(&self) -> bool { self.bridge.get("Chrome").is_some() }

    fn wait_attached(&self) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(3) {
            if self.attached() { return true; }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// The report of the next refused peer.
    fn refusal(&self) -> PeerRefusal { self.reports.recv_timeout(Duration::from_secs(3)).expect("the bridge reported no refused peer") }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The peer is closed with nothing said: the next read is the end of the stream.
fn closed_without_a_word(s: Stream) -> bool {
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).map(|n| n == 0).unwrap_or(true)
}

fn good() -> BridgeAuth { BridgeAuth::for_tests(SECRET) }

#[test]
fn the_right_host_with_the_right_secret_attaches_and_hears_ready() {
    let rig = Rig::new("good", good());
    let s = rig.host(Some(SECRET));
    assert!(rig.wait_attached(), "the control: a host that passes every check attaches");
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    assert!(line.contains("ready"), "{line}");
    assert_eq!(rig.bridge.refused_peers().0, 0);
}

#[test]
fn a_bridge_with_no_authentication_configured_accepts_nobody() {
    // there is no unauthenticated mode: without rules, `serve` does not run at all
    let path = std::env::temp_dir().join(format!("dh-peer-none-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = deskhand_rpc::bind(&path).unwrap();
    // (stop is already set: a bridge that did start would return at once instead of serving)
    let e = BrowserBridge::new(SitePolicy::allow_all()).serve(listener, Arc::new(AtomicBool::new(true))).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{e}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_wrong_secret_is_refused_reported_and_never_attached() {
    let rig = Rig::new("badsecret", good());
    let s = rig.host(Some(&"0".repeat(64)));
    let r = rig.refusal();
    assert_eq!(r.code, "bad_secret");
    assert!(closed_without_a_word(s));
    assert!(!rig.attached());
    assert_eq!(rig.bridge.refused_peers().0, 1);
    assert!(!format!("{r:?}").contains(SECRET) && !format!("{r:?}").contains(&"0".repeat(64)), "a report never carries a secret");
}

#[test]
fn a_host_that_does_not_send_the_secret_first_is_refused() {
    // an older host (or a stranger) starts with `hello`
    let rig = Rig::new("nosecret", good());
    let s = rig.host(None);
    assert_eq!(rig.refusal().code, "no_secret");
    assert!(closed_without_a_word(s));
    assert!(!rig.attached());
}

#[test]
fn a_secret_with_no_hello_does_not_attach_anything() {
    let rig = Rig::new("nohello", good());
    let s = Stream::connect(&rig.path).unwrap();
    (&s).write_all(auth_line(SECRET).as_bytes()).unwrap();
    s.shutdown(std::net::Shutdown::Write).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(!rig.attached());
}

#[test]
fn an_endless_first_line_is_cut_off_not_buffered() {
    let rig = Rig::new("longline", good());
    let s = Stream::connect(&rig.path).unwrap();
    (&s).write_all(&vec![b'a'; 8192]).unwrap(); // no newline within the cap
    assert_eq!(rig.refusal().code, "no_secret");
    assert!(!rig.attached());
}

#[test]
fn a_peer_that_says_nothing_is_cut_off_at_the_deadline() {
    let rig = Rig::with("silent", good(), |b| b.with_handshake_timeout(Duration::from_millis(300)));
    let s = Stream::connect(&rig.path).unwrap();
    let t0 = Instant::now();
    assert_eq!(rig.refusal().code, "timeout");
    assert!(t0.elapsed() < Duration::from_secs(3));
    assert!(closed_without_a_word(s));
}

#[test]
fn a_slow_but_honest_host_inside_the_deadline_still_attaches() {
    let rig = Rig::with("slowhost", good(), |b| b.with_handshake_timeout(Duration::from_millis(1500)));
    let s = Stream::connect(&rig.path).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    (&s).write_all(auth_line(SECRET).as_bytes()).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    writeln!(&s, "{}", json!({"type": "hello", "browser": "chrome"})).unwrap();
    assert!(rig.wait_attached());
}

#[test]
fn a_refused_peer_does_not_evict_a_host_that_is_attached() {
    let rig = Rig::new("noevict", good());
    let _real = rig.host(Some(SECRET));
    assert!(rig.wait_attached());
    let before = rig.bridge.get("Chrome").unwrap();
    // a same-user process that says it is Chrome too, without the secret
    let imp = rig.host(Some(&"1".repeat(64)));
    assert_eq!(rig.refusal().code, "bad_secret");
    assert!(closed_without_a_word(imp));
    let after = rig.bridge.get("Chrome").expect("the real connection is still attached");
    assert!(Arc::ptr_eq(&before, &after), "the real connection is the same one");
}

#[test]
#[cfg(unix)]
fn a_peer_of_another_user_is_refused_even_with_the_secret() {
    // the kernel's answer is replaced by "uid + 1"; everything else about the peer is right
    let auth = good().with_probe(|s| {
        let real = PeerFacts::probe(s);
        PeerFacts { cred: PeerCred { uid: real.cred.uid.map(|u| u.wrapping_add(1)), pid: real.cred.pid }, exe: real.exe }
    });
    let rig = Rig::new("otheruser", auth);
    let s = rig.host(Some(SECRET));
    let r = rig.refusal();
    assert_eq!(r.code, "wrong_user");
    assert!(closed_without_a_word(s));
    assert!(!rig.attached());
}

#[test]
#[cfg(unix)]
fn the_user_is_checked_before_a_single_byte_is_read() {
    // a peer of another user that says nothing is refused for who it is, at once, not for its silence after the deadline
    let auth = good().with_probe(|s| {
        let real = PeerFacts::probe(s);
        PeerFacts { cred: PeerCred { uid: real.cred.uid.map(|u| u.wrapping_add(1)), pid: real.cred.pid }, exe: real.exe }
    });
    let rig = Rig::new("otheruser-silent", auth);
    let _s = Stream::connect(&rig.path).unwrap();
    let t0 = Instant::now();
    assert_eq!(rig.refusal().code, "wrong_user");
    assert!(t0.elapsed() < Duration::from_secs(2), "refused for who it is, not after the 5 s deadline");
}

#[test]
#[cfg(unix)]
fn a_peer_that_is_not_an_installed_host_is_refused_even_with_the_secret() {
    // the test program is not on the list of hosts
    let auth = BridgeAuth::new(SECRET.to_string()).with_hosts(|| vec![PathBuf::from("/nonexistent/deskhand-browser-host")]);
    let rig = Rig::new("notthehost", auth);
    let s = rig.host(Some(SECRET));
    let r = rig.refusal();
    assert_eq!(r.code, "not_the_host");
    assert!(r.detail.contains("not an installed deskhand native host"), "{}", r.detail);
    assert!(closed_without_a_word(s));
    assert!(!rig.attached());
}

#[test]
#[cfg(unix)]
fn the_real_kernel_answers_name_this_user_and_this_program() {
    // no injected probe anywhere in this test: the checks run on what macOS or Linux says about a connected peer
    let rig = Rig::new("realprobe", good());
    let _s = rig.host(Some(SECRET));
    assert!(rig.wait_attached(), "the test program, running as this user, is the host `for_tests` allows");
    let facts = PeerFacts::probe(&Stream::pair().unwrap().0);
    assert_eq!(facts.cred.uid, deskhand_rpc::current_uid());
    assert_eq!(facts.cred.pid, Some(std::process::id()));
    let exe = facts.exe.expect("the kernel names this process's program");
    assert_eq!(std::fs::canonicalize(&exe.path).unwrap(), std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap());
}

#[test]
#[cfg(unix)]
fn a_peer_the_kernel_cannot_name_is_refused() {
    let rig = Rig::new("unknown", good().with_probe(|_| PeerFacts::default()));
    let s = rig.host(Some(SECRET));
    assert_eq!(rig.refusal().code, "peer_unknown");
    assert!(closed_without_a_word(s));
    assert!(!rig.attached());
}

#[test]
#[cfg(unix)]
fn a_socket_handed_to_another_process_mid_handshake_is_refused() {
    // the first answer is the host; the second (after the secret was read) names another process
    let calls = Arc::new(AtomicU32::new(0));
    let c = Arc::clone(&calls);
    let auth = good().with_probe(move |s| {
        let mut f = PeerFacts::probe(s);
        if c.fetch_add(1, Ordering::SeqCst) > 0 { f.cred.pid = f.cred.pid.map(|p| p.wrapping_add(1)); }
        f
    });
    let rig = Rig::new("handoff", auth);
    let s = rig.host(Some(SECRET));
    assert_eq!(rig.refusal().code, "peer_changed");
    assert!(closed_without_a_word(s));
    assert!(!rig.attached());
}

#[test]
fn refusals_are_counted_always_and_written_to_the_log_at_a_bounded_rate() {
    let clock = deskhand_core::ManualClock::new(0);
    let rig = Rig::with("flood", good(), |b| b.with_clock(Arc::new(clock.clone())));
    for _ in 0..25 {
        let s = rig.host(Some(&"2".repeat(64)));
        assert!(closed_without_a_word(s));
    }
    let t0 = Instant::now();
    while rig.bridge.refused_peers().0 < 25 {
        assert!(t0.elapsed() < Duration::from_secs(5), "only {} refusals were counted", rig.bridge.refused_peers().0);
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut written = vec![];
    while let Ok(r) = rig.reports.recv_timeout(Duration::from_millis(200)) { written.push(r); }
    assert_eq!(written.len(), 10, "ten a minute reach the audit log, the rest are counted");
    clock.advance(61_000);
    let s = rig.host(Some(&"2".repeat(64)));
    assert!(closed_without_a_word(s));
    let next = rig.refusal();
    assert_eq!(next.suppressed, 15, "the next report that is written says how many were not");
    assert_eq!(rig.bridge.refused_peers().0, 26);
    let (_, last) = rig.bridge.refused_peers();
    assert!(last.unwrap().1.starts_with("bad_secret"));
}

#[test]
fn doctor_says_when_peers_were_refused_and_what_to_do() {
    use deskhand_core::Platform;
    // nothing attached and a peer turned away (typically a host from before the secret): doctor says so and names the fix.
    // The check does not fail for it: a stranger that knocks must not be able to turn doctor red
    let rig = Rig::new("doctor", good());
    let _old = rig.host(None);
    rig.refusal();
    let checks = deskhand_browser::BrowserPlatform::new(rig.bridge.clone()).diagnostics();
    let c = checks.iter().find(|c| c.name == "browser bridge").unwrap();
    assert!(c.ok, "{c:?}");
    assert!(c.detail.contains("1 peer(s) refused") && c.detail.contains("no_secret"), "{}", c.detail);
    assert!(c.detail.contains("deskhand browser install"), "{}", c.detail);
    // with a real host attached the check passes, and the refusal is still told
    let _real = rig.host(Some(SECRET));
    assert!(rig.wait_attached());
    let checks = deskhand_browser::BrowserPlatform::new(rig.bridge.clone()).diagnostics();
    let c = checks.iter().find(|c| c.name == "browser bridge").unwrap();
    assert!(c.ok && c.detail.contains("refused") && !c.detail.contains("if that was your own browser"), "attached: no advice needed: {c:?}");
}
