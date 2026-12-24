//! Deterministic property, seed-corpus, and audit B5/B9 regression tests for the browser
//! bridge line protocol, native-messaging host framing, and bounded page-text cleaning (R4.7).
use deskhand_browser::bridge::{
    parse_hello_line, parse_message_line, BridgeLineError, MAX_BRIDGE_CONNECTIONS,
};
use deskhand_browser::host::{
    read_daemon_line, read_frame, relay, write_frame, MAX_FROM_BROWSER, MAX_MESSAGE,
};
use deskhand_browser::pagetext::{self, MAX_RAW_TEXT_BYTES};
use deskhand_browser::peer::{BridgeAuth, PeerFacts, MAX_AUTH_LINE, MAX_HELLO_LINE};
use deskhand_browser::BrowserBridge;
use deskhand_rpc::{read_bounded_line_with_terminator, LineError, PeerCred, Stream};
use std::io::{self, BufReader, Cursor, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn usize(&mut self, upper: usize) -> usize {
        if upper == 0 { 0 } else { (self.next_u64() as usize) % upper }
    }
    fn bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = self.usize(max_len + 1);
        (0..len).map(|_| (self.next_u64() & 0xff) as u8).collect()
    }
}

fn corpus_files(target: &str) -> Vec<(PathBuf, Vec<u8>)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fuzz/corpus")
        .join(target);
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("missing corpus dir {}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .collect();
    entries.sort();
    assert!(!entries.is_empty(), "corpus dir {} must not be empty", dir.display());
    entries.into_iter().map(|p| { let d = std::fs::read(&p).unwrap(); (p, d) }).collect()
}

struct Endless(u8, usize);
impl Read for Endless {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf.fill(self.0);
        self.1 += buf.len();
        Ok(buf.len())
    }
}

#[test]
fn bridge_corpus_seeds_never_panic() {
    let auth = BridgeAuth::new("0".repeat(64));
    for (_path, data) in corpus_files("bridge_line") {
        let _ = read_bounded_line_with_terminator(
            &mut Cursor::new(&data),
            (MAX_AUTH_LINE as usize).saturating_sub(1),
        );
        let _ = read_bounded_line_with_terminator(
            &mut Cursor::new(&data),
            (MAX_HELLO_LINE as usize).saturating_sub(1),
        );
        if let Some((name, _)) = parse_hello_line(&data) {
            assert!(matches!(name, "Chrome" | "Chromium" | "Firefox"));
        }
        let _ = parse_message_line(&data);
        if let Ok(text) = std::str::from_utf8(&data) {
            let _ = auth.judge_line(text);
            if let Some(clean) = pagetext::clean_bounded(text) {
                assert!(clean.len() <= text.len());
                let page = pagetext::select(&clean, 0, Some(200), Some("query"));
                assert!(page.text.chars().count() <= 200);
            }
        }
    }
}

#[test]
fn native_host_corpus_seeds_never_panic_and_round_trip() {
    for (_path, data) in corpus_files("native_host_frame") {
        if let Ok(Some(body)) = read_frame(&mut Cursor::new(&data)) {
            assert!(body.len() <= MAX_FROM_BROWSER);
            assert!(body.len() <= data.len());
            if body.len() <= MAX_MESSAGE {
                let mut enc = Vec::new();
                write_frame(&mut enc, &body).unwrap();
                assert_eq!(read_frame(&mut Cursor::new(enc)).unwrap().unwrap(), body);
            }
        }
        let _ = read_daemon_line(&mut Cursor::new(&data));
    }
}

#[test]
fn native_host_frame_rejects_oversize_partial_and_truncated_claims() {
    // Clean EOF returns Ok(None).
    assert!(read_frame(&mut Cursor::new(b"")).unwrap().is_none());

    // Partial header (1..3 bytes) is an error, not silent EOF.
    for len in 1..4 {
        let partial = vec![0x05u8; len];
        let err = read_frame(&mut Cursor::new(partial)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof, "len={len}");
    }

    // 4-byte header claiming MAX_FROM_BROWSER with no payload must fail with UnexpectedEof quickly
    // without allocating 16 MiB up front (incremental allocation).
    let claim_max = (MAX_FROM_BROWSER as u32).to_le_bytes();
    let err = read_frame(&mut Cursor::new(claim_max)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);

    // 4-byte header above MAX_FROM_BROWSER returns InvalidData.
    let over = (MAX_FROM_BROWSER as u32 + 1).to_le_bytes();
    let err = read_frame(&mut Cursor::new(over)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);

    // write_frame rejects payloads over MAX_MESSAGE with InvalidInput.
    let err = write_frame(&mut io::sink(), &vec![b'x'; MAX_MESSAGE + 1]).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

    // Daemon->browser line reader stops at MAX_MESSAGE + 1 with InvalidData (audit B5).
    let mut endless = BufReader::new(Endless(b'z', 0));
    let err = read_daemon_line(&mut endless).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(endless.get_ref().1 <= MAX_MESSAGE + 16_384, "read {} bytes", endless.get_ref().1);
}

#[test]
fn b5_relay_drops_oversize_daemon_line() {
    let (mut daemon_end, host_end) = Stream::pair().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    struct ChanRead(std::sync::mpsc::Receiver<Vec<u8>>);
    impl Read for ChanRead {
        fn read(&mut self, _out: &mut [u8]) -> io::Result<usize> {
            let _ = self.0.recv();
            Ok(0)
        }
    }
    let handle = std::thread::spawn(move || relay(ChanRead(rx), io::sink(), host_end));
    let mut oversize = vec![b'a'; MAX_MESSAGE + 1];
    oversize.push(b'\n');
    let mut daemon_w = daemon_end.try_clone().unwrap();
    let writer = std::thread::spawn(move || { let _ = daemon_w.write_all(&oversize); });
    // The daemon->browser thread must break out on the oversize line and shut down the socket.
    let (rtx, rrx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut probe = [0u8; 1];
        let _ = rtx.send(daemon_end.read(&mut probe));
    });
    let got = rrx
        .recv_timeout(Duration::from_secs(3))
        .expect("daemon socket was not shut down after oversize daemon line");
    assert!(matches!(got, Ok(0) | Err(_)), "expected closed socket, got {got:?}");
    let _ = writer.join();
    drop(tx);
    let _ = handle.join();
}

#[test]
fn b5_bridge_line_parser_rejects_oversize_lines() {
    let mut over = vec![b'{'; MAX_FROM_BROWSER + 1];
    over.push(b'}');
    assert!(matches!(
        parse_message_line(&over),
        Err(BridgeLineError::Oversize { max }) if max == MAX_FROM_BROWSER
    ));
    let mut hello_over = vec![b' '; MAX_HELLO_LINE as usize + 1];
    hello_over.push(b'\n');
    assert!(parse_hello_line(&hello_over).is_none());

    // Exact auth boundary: MAX_AUTH_LINE bytes including '\n' accepted; +1 rejected.
    let auth_cap = (MAX_AUTH_LINE as usize).saturating_sub(1);
    let mut ok = vec![b'a'; auth_cap];
    ok.push(b'\n');
    let (body, term) = read_bounded_line_with_terminator(&mut Cursor::new(ok), auth_cap)
        .unwrap()
        .unwrap();
    assert!(term && body.len() == auth_cap);

    let mut bad = vec![b'a'; auth_cap + 1];
    bad.push(b'\n');
    assert!(matches!(
        read_bounded_line_with_terminator(&mut Cursor::new(bad), auth_cap),
        Err(LineError::Oversize { .. })
    ));
}

#[test]
fn b5_bridge_serve_enforces_connection_cap_and_releases_slots() {
    #[cfg(unix)]
    let dir = {
        use std::os::unix::fs::DirBuilderExt;
        let d = std::env::temp_dir().join(format!("dh-b5-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::DirBuilder::new().mode(0o700).create(&d).unwrap();
        d
    };
    #[cfg(not(unix))]
    let dir = {
        let d = std::env::temp_dir().join(format!("dh-b5-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    };
    let sock = dir.join("bridge.sock");
    let listener = deskhand_rpc::bind(&sock).unwrap();
    let auth = BridgeAuth::for_tests(&"a".repeat(64)).with_probe(|_| {
        // Hold valid peer facts so connections enter the handshake and stay open until we close them.
        let exe = std::env::current_exe().unwrap();
        #[cfg(unix)]
        let (uid, dev, ino) = {
            use std::os::unix::fs::MetadataExt;
            let md = std::fs::metadata(&exe).unwrap();
            (deskhand_rpc::current_uid(), md.dev(), md.ino())
        };
        #[cfg(not(unix))]
        let (uid, dev, ino) = (None, 0, 0);
        PeerFacts {
            cred: PeerCred { uid, pid: Some(std::process::id()) },
            exe: Some(deskhand_rpc::ProcessExe { path: exe, dev, ino, deleted: false }),
        }
    });
    let bridge = BrowserBridge::default()
        .with_auth(auth)
        .with_handshake_timeout(Duration::from_secs(5));
    let counter = bridge.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let serve_stop = Arc::clone(&stop);
    let server = std::thread::spawn(move || bridge.serve(listener, serve_stop));

    // Open MAX_BRIDGE_CONNECTIONS silent connections that occupy all slots.
    let mut held = Vec::with_capacity(MAX_BRIDGE_CONNECTIONS);
    for _ in 0..MAX_BRIDGE_CONNECTIONS {
        let s = Stream::connect(&sock).unwrap();
        held.push(s);
    }
    // An extra connection must be closed unanswered immediately (no thread spawned). The accept loop takes
    // connections in order, so every held one has its slot before this one is looked at. The deadline is generous:
    // the accept loop polls every 20 ms and a loaded CI runner can stall it.
    let mut extra = Stream::connect(&sock).unwrap();
    let (etx, erx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 16];
        let _ = etx.send(extra.read(&mut buf));
    });
    let n = erx
        .recv_timeout(Duration::from_secs(5))
        .expect("excess connection stayed open instead of closing immediately");
    assert!(matches!(n, Ok(0) | Err(_)), "expected excess connection to close, got {n:?}");

    // The refusal is counted (it is also said on stderr). The accept loop closes the socket first and counts it
    // after, so the peer can see EOF before the counter moves: wait for the count rather than asserting at once.
    let count_deadline = std::time::Instant::now() + Duration::from_secs(5);
    while counter.over_cap_refusals() == 0 || counter.refused_peers().1.is_none() {
        assert!(
            std::time::Instant::now() < count_deadline,
            "the over-cap refusal was not counted 5 s after the excess connection closed (over_cap_refusals {}, refused_peers {:?})",
            counter.over_cap_refusals(),
            counter.refused_peers()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // exactly one: the held connections are all inside the cap and none has been refused yet
    assert_eq!(counter.over_cap_refusals(), 1);
    assert!(counter.refused_peers().1.is_some_and(|(_, why)| why.starts_with("over_capacity")));

    // Closing the held connections releases slots as their threads notice. A new connection can then complete
    // auth + hello: retry until a deadline rather than sleeping a fixed time.
    drop(held);
    let secret_line = deskhand_browser::peer::auth_line(&"a".repeat(64));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let reply = loop {
        let mut c = Stream::connect(&sock).unwrap();
        // a connection over the cap is closed at once, so the writes may fail: that is just another retry
        let sent = c.write_all(secret_line.as_bytes()).and_then(|()| c.write_all(b"{\"type\":\"hello\",\"browser\":\"chrome\",\"ping\":1}\n"));
        let (otx, orx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut reply = String::new();
            let mut r = BufReader::new(c);
            let _ = std::io::BufRead::read_line(&mut r, &mut reply);
            let _ = otx.send(reply);
        });
        let reply = if sent.is_ok() { orx.recv_timeout(Duration::from_secs(2)).unwrap_or_default() } else { String::new() };
        if reply.contains("\"ready\"") { break reply; }
        assert!(std::time::Instant::now() < deadline, "no slot was free 10 s after the held connections closed (last reply {reply:?})");
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(reply.contains("\"ready\""), "expected ready reply after slots freed, got {reply:?}");

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn b9_pagetext_clean_bounded_rejects_oversize_before_cleaning() {
    let over = "a".repeat(MAX_RAW_TEXT_BYTES + 1);
    assert!(pagetext::clean_bounded(&over).is_none());
    // Even if filled with invisible characters, raw length is rejected before cleaning.
    let over_invis = "\u{200b}".repeat(MAX_RAW_TEXT_BYTES);
    assert!(over_invis.len() > MAX_RAW_TEXT_BYTES);
    assert!(pagetext::clean_bounded(&over_invis).is_none());
    // At exact cap it succeeds.
    let exact = "x".repeat(MAX_RAW_TEXT_BYTES);
    assert_eq!(pagetext::clean_bounded(&exact).unwrap().len(), MAX_RAW_TEXT_BYTES);
}

#[test]
fn bridge_and_host_deterministic_fuzz_never_panic() {
    let mut rng = Rng(0xbeef_1234_5678_0003);
    let auth = BridgeAuth::new("0".repeat(64));
    for _ in 0..800 {
        let data = rng.bytes(256);
        if let Ok(Some(body)) = read_frame(&mut Cursor::new(&data)) {
            assert!(body.len() <= data.len());
            let mut out = Vec::new();
            write_frame(&mut out, &body).unwrap();
            assert_eq!(read_frame(&mut Cursor::new(out)).unwrap().unwrap(), body);
        }
        let _ = read_daemon_line(&mut Cursor::new(&data));
        let _ = parse_hello_line(&data);
        let _ = parse_message_line(&data);
        if let Ok(text) = std::str::from_utf8(&data) {
            let _ = auth.judge_line(text);
            if let Some(c) = pagetext::clean_bounded(text) {
                assert!(c.len() <= text.len());
            }
        }
    }
    // Random valid frame round-trips (0..=4096 bytes).
    for _ in 0..200 {
        let body = rng.bytes(4096);
        let mut out = Vec::new();
        write_frame(&mut out, &body).unwrap();
        assert_eq!(read_frame(&mut Cursor::new(out)).unwrap().unwrap(), body);
    }
}
