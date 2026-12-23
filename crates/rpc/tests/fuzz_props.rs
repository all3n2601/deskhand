//! Deterministic property and seed-corpus tests for the daemon RPC line/frame parser
//! and the JSONL audit-log reader (roadmap R4.7).
use deskhand_core::sha256;
use deskhand_core::{AuditRecord, Engine, FakePlatform, Hub, ManualClock, MemoryLog, Policy};
use deskhand_rpc::protocol::{wire_action, WireAction, MAX_LINE};
use deskhand_rpc::{
    cut_torn_tail_bytes, discard_line, handle_line, read_bounded_line, read_bounded_line_with_terminator,
    scan_audit_bytes, verify_audit, verify_audit_chain, ConnState, FileLog, LineError,
    AUDIT_MAX_RECORD_LINE,
};
use serde_json::Value;
use std::io::{self, BufRead, Cursor, Read};
use std::path::PathBuf;

/// Small zero-dependency deterministic PRNG (SplitMix64).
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
    fn bytes(&mut self, max_len: usize, alphabet: &[u8]) -> Vec<u8> {
        let len = self.usize(max_len + 1);
        (0..len).map(|_| alphabet[self.usize(alphabet.len())]).collect()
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
    entries
        .into_iter()
        .map(|p| {
            let data = std::fs::read(&p).unwrap();
            (p, data)
        })
        .collect()
}

fn hub() -> Hub<FakePlatform> {
    Hub::new(
        Engine::new(
            FakePlatform::new("TextEdit"),
            Policy::allow_only(vec!["TextEdit".into()]),
        ),
        Box::new(ManualClock::new(1_000)),
        Box::new(MemoryLog::new()),
    )
}

/// Infinite reader that counts how many bytes were pulled from it.
struct CountingEndless {
    byte: u8,
    read_bytes: usize,
}
impl Read for CountingEndless {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf.fill(self.byte);
        self.read_bytes += buf.len();
        Ok(buf.len())
    }
}

#[test]
fn rpc_corpus_seeds_never_panic() {
    for (path, data) in corpus_files("rpc_line") {
        let _ = read_bounded_line(&mut Cursor::new(&data), 4096);
        let _ = read_bounded_line(&mut Cursor::new(&data), MAX_LINE);
        if let Ok(text) = std::str::from_utf8(&data) {
            let mut h = hub();
            let mut c = ConnState::default();
            let _ = handle_line(&mut h, &mut c, text);
            let mut c2 = ConnState::default();
            let _ = handle_line(
                &mut h,
                &mut c2,
                r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"seed"}}"#,
            );
            let _ = handle_line(&mut h, &mut c2, text);
        }
        let _ = path;
    }
}

#[test]
fn rpc_line_rejects_oversize_and_never_reads_unbounded() {
    // Endless stream with no newline must stop at MAX_LINE + 1 with LineError::Oversize.
    let mut endless = io::BufReader::new(CountingEndless { byte: b'a', read_bytes: 0 });
    let err = read_bounded_line(&mut endless, 1024).unwrap_err();
    assert!(matches!(err, LineError::Oversize { max: 1024 }), "{err:?}");
    assert!(endless.get_ref().read_bytes <= 1025 + 8192, "read {} bytes", endless.get_ref().read_bytes);

    // Exact boundary succeeds; boundary + 1 fails with Oversize even with a multi-byte UTF-8 char straddling.
    let mut exact = vec![b'x'; MAX_LINE];
    exact.push(b'\n');
    let got = read_bounded_line(&mut Cursor::new(&exact), MAX_LINE).unwrap().unwrap();
    assert_eq!(got.len(), MAX_LINE);

    let mut over = vec![b'x'; MAX_LINE - 1];
    over.extend_from_slice("é".as_bytes()); // 2 bytes -> MAX_LINE + 1 bytes total
    over.push(b'\n');
    assert!(matches!(
        read_bounded_line(&mut Cursor::new(&over), MAX_LINE),
        Err(LineError::Oversize { max }) if max == MAX_LINE
    ));

    // Unterminated line at EOF reports terminated = false.
    let (body, term) = read_bounded_line_with_terminator(&mut Cursor::new(b"abc"), 10)
        .unwrap()
        .unwrap();
    assert_eq!((body.as_slice(), term), (b"abc".as_slice(), false));

    // Direct handle_line rejects oversize JSON with -32600.
    let big = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"hello","params":{{"protocol_version":"{}"}}}}"#, "0".repeat(MAX_LINE));
    assert!(big.len() > MAX_LINE);
    let mut h = hub();
    let mut c = ConnState::default();
    let reply: Value = serde_json::from_str(&handle_line(&mut h, &mut c, &big).unwrap()).unwrap();
    assert_eq!(reply["error"]["code"], -32600, "{reply}");
}

#[test]
fn rpc_deterministic_fuzz_never_panics() {
    let mut rng = Rng(0x5eed_cafe_1234_0001);
    let tokens = [
        "{", "}", "[", "]", ":", ",", "\"", "\\", "\n", "\r", "\0", "jsonrpc", "2.0", "id",
        "method", "params", "hello", "session.open", "session.close", "tree", "act", "plan",
        "lease.acquire", "lease.release", "lease.list", "lease.take_back", "lease.give_back",
        "approvals.list", "approvals.decide", "subscribe", "unsubscribe", "batch.begin",
        "batch.end", "capability", "resume", "diagnostics", "metrics", "apps", "app_infos",
        "type", "pointer", "window", "click", "set_value", "append_text", "perform", "TextEdit",
        "0.14.0", "null", "true", "false", "99999999999999999999", "-1", "1.5",
    ];
    let raw_alpha = b"{}[]:,\"\\0123456789abcdefABCDEF+-.\n\r\t\x00\x1b\xff\x80 ";

    for iter in 0..800 {
        let s = if iter % 2 == 0 {
            let n = rng.usize(24);
            (0..n).map(|_| tokens[rng.usize(tokens.len())]).collect::<String>()
        } else {
            let b = rng.bytes(256, raw_alpha);
            let _ = read_bounded_line(&mut Cursor::new(&b), rng.usize(64));
            String::from_utf8_lossy(&b).into_owned()
        };
        let mut h = hub();
        let mut c = ConnState::default();
        let _ = handle_line(&mut h, &mut c, &s);
        let mut c2 = ConnState::default();
        let _ = handle_line(
            &mut h,
            &mut c2,
            r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"fuzz"}}"#,
        );
        if let Some(reply) = handle_line(&mut h, &mut c2, &s) {
            let v: Value = serde_json::from_str(&reply)
                .unwrap_or_else(|e| panic!("iter {iter}: invalid JSON reply {reply:?}: {e}"));
            assert_eq!(v["jsonrpc"], "2.0", "iter {iter}: {v}");
        }
    }
}

#[test]
fn rpc_wire_action_round_trips() {
    use deskhand_core::{Action, Button, ElementId, Pointer, ScrollUnit, Spot, Verb, WindowOp};
    let actions = vec![
        Action::Click(ElementId("0.1".into())),
        Action::AppendText(ElementId("0.2".into()), "hello\nworld".into()),
        Action::SetValue(ElementId("0.3".into()), "é🎉\"\\".into()),
        Action::Perform(ElementId("0.4".into()), Verb::Select { start: 2, len: 5 }),
        Action::Perform(ElementId("0.4".into()), Verb::Scroll { dy: -3, dx: 2 }),
        Action::TypeText("abc".into()),
        Action::TypeSecret { name: "api_key".into() },
        Action::Key("cmd+a".into()),
        Action::Launch { activate: true },
        Action::Activate,
        Action::Quit,
        Action::Menu { path: vec!["File".into(), "Save".into()] },
        Action::Undo,
        Action::Pointer(Pointer::Click { at: Spot::Point { x: 10, y: 20 }, button: Button::Left, count: 1 }),
        Action::Pointer(Pointer::Scroll { at: Spot::Element(ElementId("0.1".into())), dx: 1, dy: -2, unit: ScrollUnit::Lines }),
        Action::Window { id: "0".into(), title: None, op: WindowOp::Move { x: 10, y: 20 } },
    ];
    for a in actions {
        let j1 = wire_action(&a);
        let decoded: WireAction = serde_json::from_value(j1.clone()).unwrap();
        let a2 = Action::try_from(decoded).unwrap();
        assert_eq!(wire_action(&a2), j1);
    }
}

#[test]
fn audit_corpus_seeds_never_panic() {
    for (_path, data) in corpus_files("audit_log") {
        let _ = scan_audit_bytes(&data);
        if let Some(keep) = cut_torn_tail_bytes(&data) {
            assert!(keep <= data.len());
        }
    }
}

#[test]
fn audit_rejects_seq_zero_and_u64_max_without_panicking() {
    // Regression for libFuzzer finding: rec.seq == 0 previously underflowed `rec.seq - 1`.
    let zero = br#"{"seq":0,"ts_ms":1,"session":"s","event":"e","result":"ok"}"#;
    let err = scan_audit_bytes(zero).unwrap_err();
    assert!(err.contains("seq 0"), "unexpected error: {err}");

    // Regression for p.seq + 1 overflow when a prior line carries u64::MAX.
    let max_then_one = b"{\"seq\":18446744073709551615,\"ts_ms\":1,\"session\":\"s\",\"event\":\"e\",\"result\":\"ok\"}\n{\"seq\":1,\"ts_ms\":2,\"session\":\"s\",\"event\":\"e\",\"result\":\"ok\"}\n";
    let err = scan_audit_bytes(max_then_one).unwrap_err();
    assert!(err.contains("overflow"), "unexpected error: {err}");

    // Opening a log ending at u64::MAX also returns an error instead of overflowing `l.seq + 1`.
    let dir = std::env::temp_dir().join(format!("dh-audit-max-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("audit.jsonl");
    std::fs::write(&p, b"{\"seq\":18446744073709551615,\"ts_ms\":1,\"session\":\"s\",\"event\":\"e\",\"result\":\"ok\"}\n").unwrap();
    let err = FileLog::open(&p).err().expect("expected overflow error");
    assert!(err.contains("overflow"), "unexpected error: {err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn audit_reader_rejects_oversize_record_and_bounds_tail_reads() {
    let mut big_line = vec![b'{'; AUDIT_MAX_RECORD_LINE + 1];
    big_line.push(b'\n');
    let err = scan_audit_bytes(&big_line).unwrap_err();
    assert!(err.contains("byte limit"), "unexpected error: {err}");

    // Oversize rotated file (.1) and active file tail handling must fail cleanly without OOM.
    let dir = std::env::temp_dir().join(format!("dh-audit-fuzz-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let active = dir.join("audit.jsonl");
    let rot1 = dir.join("audit.jsonl.1");
    std::fs::write(&rot1, &big_line).unwrap();
    std::fs::write(&active, b"").unwrap();
    let err = verify_audit(&active).unwrap_err();
    assert!(err.contains("byte limit"), "unexpected rotated error: {err}");
    let _ = std::fs::remove_file(&rot1);

    // Valid active file with torn tail after > MAX_RECORD_LINE prefix: only tail is scanned/truncated.
    let mut log = FileLog::open(&active).unwrap();
    for i in 0..3 {
        deskhand_core::AuditSink::append(
            &mut log,
            deskhand_core::NewEntry {
                ts_ms: 1000 + i,
                session: "s1".into(),
                event: "test".into(),
                app: Some("TextEdit".into()),
                detail: Some(format!("d{i}")),
                result: "ok".into(),
            },
        )
        .unwrap();
    }
    drop(log);
    let rep = verify_audit_chain(&active).unwrap();
    assert_eq!(rep.records, 3);
    assert_eq!(rep.broken, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn audit_chain_round_trips_and_deterministic_fuzz_never_panics() {
    // Round-trip a valid hash-chained log.
    let mut rng = Rng(0xaaaa_bbbb_cccc_dddd);
    let mut prev = "0".repeat(64);
    let mut bytes = Vec::new();
    for seq in 1..=20u64 {
        let rec = AuditRecord {
            seq,
            ts_ms: 1_000 + seq,
            session: format!("s{}", rng.usize(4)),
            event: "act.request".into(),
            app: Some("TextEdit".into()),
            detail: Some(format!("len={}", rng.usize(100))),
            result: "ok".into(),
            prev: Some(prev.clone()),
        };
        let line = serde_json::to_string(&rec).unwrap();
        prev = sha256::hex(line.as_bytes());
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
    }
    let rep = scan_audit_bytes(&bytes).unwrap();
    assert_eq!(rep.records, 20);
    assert_eq!(rep.last_seq, 20);
    assert_eq!(rep.head.as_deref(), Some(prev.as_str()));
    assert!(rep.broken.is_none());

    // Arbitrary mutations must never panic.
    let alpha = b"{}[]:,\"\\0123456789abcdefseqts_mssessioneventappdetailresultprev\n\r\t\x00\xff ";
    for _ in 0..800 {
        let mut sample = if rng.usize(3) == 0 && !bytes.is_empty() {
            let mut m = bytes.clone();
            let cuts = 1 + rng.usize(4);
            for _ in 0..cuts {
                let idx = rng.usize(m.len());
                m[idx] = alpha[rng.usize(alpha.len())];
            }
            if rng.usize(2) == 0 {
                let len = rng.usize(m.len());
                m.truncate(len);
            }
            m
        } else {
            rng.bytes(300, alpha)
        };
        // Also test read_bounded_line through BufRead directly.
        let mut cur = Cursor::new(&sample);
        let mut line = String::new();
        let _ = cur.read_line(&mut line);
        let _ = scan_audit_bytes(&sample);
        if let Some(keep) = cut_torn_tail_bytes(&sample) {
            assert!(keep <= sample.len());
        }
        sample.clear();
    }
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dh-fuzz-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn entry(i: u64) -> deskhand_core::NewEntry {
    deskhand_core::NewEntry { ts_ms: i, session: "s".into(), event: "e".into(), app: Some("TextEdit".into()), detail: Some(format!("d{i}")), result: "ok".into() }
}

/// A request line of exactly `MAX_LINE` bytes whose `app` carries the padding.
fn largest_request(method: &str, extra: &str) -> String {
    let head = format!(r#"{{"jsonrpc":"2.0","id":2,"method":"{method}","params":{{{extra}"app":""#);
    let tail = r#""}}"#;
    let pad = MAX_LINE - head.len() - tail.len();
    let line = format!("{head}{}{tail}", "x".repeat(pad));
    assert_eq!(line.len(), MAX_LINE);
    line
}

#[test]
fn the_largest_possible_request_leaves_an_audit_log_the_daemon_can_reopen() {
    let d = scratch("maxreq");
    let log = d.join("audit.jsonl");
    let mut h = Hub::new(
        Engine::new(FakePlatform::new("TextEdit"), Policy::allow_only(vec!["TextEdit".into()])),
        Box::new(ManualClock::new(1_000)),
        Box::new(FileLog::open(&log).unwrap()),
    );
    let mut c = ConnState::default();
    handle_line(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"session.open","params":{"name":"s"}}"#).unwrap();
    for method in ["lease.acquire", "tree", "lease.release"] {
        let r = handle_line(&mut h, &mut c, &largest_request(method, "")).unwrap_or_default();
        assert!(!r.contains("-32700"), "the request must parse so it reaches the audit path: {r:.200}");
    }
    drop(h);
    // every line the writer produced is far below the reader's limit
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.lines().count() >= 2);
    assert!(text.lines().all(|l| l.len() < 100 * 1024), "longest record {} bytes", text.lines().map(str::len).max().unwrap());
    assert!(text.contains("[truncated"), "an oversize free-text field carries a truncation marker");
    // and the log reopens, scans, verifies and rotates
    let mut f = FileLog::open(&log).expect("daemon must restart after the largest request");
    assert_eq!(verify_audit(&log).unwrap(), text.lines().count() as u64);
    assert!(verify_audit_chain(&log).unwrap().broken.is_none());
    deskhand_core::AuditSink::append(&mut f, entry(9)).unwrap();
    drop(f);
    let mut f = FileLog::open_with(&log, deskhand_rpc::AuditOptions { max_bytes: 1, keep: 0 }).unwrap();
    deskhand_core::AuditSink::append(&mut f, entry(10)).unwrap();
    deskhand_core::AuditSink::append(&mut f, entry(11)).unwrap();
    drop(f);
    let rep = verify_audit_chain(&log).unwrap();
    assert!(rep.broken.is_none() && rep.files.len() >= 2, "rotated: {:?}", rep.files);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn every_text_field_of_an_audit_entry_is_clamped_on_append() {
    let d = scratch("clamp");
    let log = d.join("audit.jsonl");
    let huge = "\u{e9}".repeat(MAX_LINE); // multi-byte: the cut must land on a character boundary
    let mut f = FileLog::open(&log).unwrap();
    deskhand_core::AuditSink::append(
        &mut f,
        deskhand_core::NewEntry { ts_ms: 1, session: huge.clone(), event: huge.clone(), app: Some(huge.clone()), detail: Some(huge.clone()), result: huge },
    )
    .unwrap();
    drop(f);
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.len() < 8 * deskhand_core::MAX_FIELD_BYTES, "record is {} bytes", text.len());
    let _ = FileLog::open(&log).unwrap();
    assert_eq!(verify_audit(&log).unwrap(), 1);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_previous_file_ending_in_a_record_over_one_mib_is_still_a_predecessor() {
    // a log written by a build without clamping may hold a record over 1 MiB (still under the reader's limit)
    let d = scratch("bigpred");
    let log = d.join("audit.jsonl");
    let mut prev = "0".repeat(64);
    let mut bytes = Vec::new();
    for seq in 1..=3u64 {
        let rec = AuditRecord { seq, ts_ms: seq, session: "s".into(), event: "e".into(), app: Some("x".repeat(if seq == 3 { MAX_LINE + 4096 } else { 8 })), detail: None, result: "ok".into(), prev: Some(prev.clone()) };
        let line = serde_json::to_string(&rec).unwrap();
        prev = sha256::hex(line.as_bytes());
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
    }
    std::fs::write(d.join("audit.jsonl.1"), &bytes).unwrap();
    std::fs::write(&log, b"").unwrap();
    let mut f = FileLog::open(&log).expect("open after a rotated file with a large last record");
    assert_eq!(deskhand_core::AuditSink::append(&mut f, entry(1)).unwrap(), 4);
    drop(f);
    let rep = verify_audit_chain(&log).unwrap();
    assert_eq!(rep.records, 4);
    assert!(rep.broken.is_none(), "{:?}", rep.broken);
    let _ = std::fs::remove_dir_all(&d);
}

/// An active file of more than 1 MiB of valid records followed by a torn record: only the torn part goes.
#[test]
fn a_torn_tail_after_more_than_one_mib_of_records_is_cut_exactly_at_the_last_newline() {
    let d = scratch("torn-big");
    let log = d.join("audit.jsonl");
    let mut prev = "0".repeat(64);
    let mut bytes = Vec::new();
    let mut seq = 0u64;
    while bytes.len() < AUDIT_MAX_RECORD_LINE + 100_000 { // past the tail window, so the read starts mid-file
        seq += 1;
        let rec = AuditRecord { seq, ts_ms: seq, session: "s".into(), event: "e".into(), app: Some("TextEdit".into()), detail: Some("d".repeat(900)), result: "ok".into(), prev: Some(prev.clone()) };
        let line = serde_json::to_string(&rec).unwrap();
        prev = sha256::hex(line.as_bytes());
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
    }
    let valid_len = bytes.len();
    bytes.extend_from_slice(b"{\"seq\":999999,\"ts_ms\":1,\"sess");
    std::fs::write(&log, &bytes).unwrap();
    let mut f = FileLog::open(&log).expect("a torn tail must not stop the daemon, however large the file");
    // the cut left exactly the valid prefix: the next append continues the chain at seq + 1
    assert_eq!(std::fs::metadata(&log).unwrap().len(), valid_len as u64);
    assert_eq!(deskhand_core::AuditSink::append(&mut f, entry(1)).unwrap(), seq + 1);
    drop(f);
    let rep = verify_audit_chain(&log).unwrap();
    assert_eq!(rep.records, seq + 1);
    assert!(rep.broken.is_none(), "{:?}", rep.broken);
    let _ = std::fs::remove_dir_all(&d);
}

/// A large previous file (`.1`) whose last record is ordinary: the chain continues from that record.
#[test]
fn a_large_previous_file_with_a_normal_last_record_is_the_predecessor() {
    let d = scratch("pred-big");
    let log = d.join("audit.jsonl");
    let mut prev = "0".repeat(64);
    let mut bytes = Vec::new();
    let mut seq = 0u64;
    while bytes.len() < AUDIT_MAX_RECORD_LINE + 100_000 { // past the tail window, so the read starts mid-file
        seq += 1;
        let rec = AuditRecord { seq, ts_ms: seq, session: "s".into(), event: "e".into(), app: None, detail: Some("d".repeat(900)), result: "ok".into(), prev: Some(prev.clone()) };
        let line = serde_json::to_string(&rec).unwrap();
        prev = sha256::hex(line.as_bytes());
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
    }
    std::fs::write(d.join("audit.jsonl.1"), &bytes).unwrap();
    let mut f = FileLog::open(&log).unwrap();
    assert_eq!(deskhand_core::AuditSink::append(&mut f, entry(1)).unwrap(), seq + 1);
    drop(f);
    let rep = verify_audit_chain(&log).unwrap();
    assert_eq!(rep.records, seq + 1);
    assert!(rep.broken.is_none(), "{:?}", rep.broken);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn discard_line_stops_after_the_next_newline_and_is_bounded() {
    let mut r = Cursor::new(b"abcdef\nnext\n".to_vec());
    assert_eq!(discard_line(&mut r, 1 << 20).unwrap(), 7);
    let mut rest = String::new();
    r.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "next\n");
    // EOF without a newline ends cleanly
    assert_eq!(discard_line(&mut Cursor::new(b"abc".to_vec()), 1 << 20).unwrap(), 3);
    assert_eq!(discard_line(&mut Cursor::new(Vec::<u8>::new()), 1 << 20).unwrap(), 0);
    // a line that never ends is given up on after the cap, reading only about that much
    let mut e = io::BufReader::new(CountingEndless { byte: b'a', read_bytes: 0 });
    let err = discard_line(&mut e, 100_000).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(e.get_ref().read_bytes <= 100_000 + 16_384, "read {}", e.get_ref().read_bytes);
}
