#![no_main]
use deskhand_core::{Engine, FakePlatform, Hub, ManualClock, MemoryLog, Policy};
use deskhand_rpc::{handle_line, read_bounded_line, ConnState, LineError};
use libfuzzer_sys::fuzz_target;
use std::io::Cursor;

fuzz_target!(|data: &[u8]| {
    // 1. Bounded line framing (small cap derived safely so libFuzzer exercises boundary/oversize paths).
    let mut cursor = Cursor::new(data);
    let _ = read_bounded_line(&mut cursor, 4096);

    // Also test the exact production framing cap against the raw bytes.
    let mut full = Cursor::new(data);
    let res = read_bounded_line(&mut full, deskhand_rpc::protocol::MAX_LINE);
    if data.len() > deskhand_rpc::protocol::MAX_LINE + 1
        && !data[..=deskhand_rpc::protocol::MAX_LINE].contains(&b'\n')
    {
        assert!(matches!(res, Err(LineError::Oversize { .. })));
    }

    // 2. JSON-RPC protocol line parser (fresh hub per input so memory never accumulates).
    if let Ok(text) = std::str::from_utf8(data) {
        let mut hub = Hub::new(
            Engine::new(
                FakePlatform::new("TextEdit"),
                Policy::allow_only(vec!["TextEdit".into()]),
            ),
            Box::new(ManualClock::new(1_000)),
            Box::new(MemoryLog::new()),
        );
        let mut conn = ConnState::default();
        // Exercise both bare (pre-session) and opened-session states.
        let _ = handle_line(&mut hub, &mut conn, text);
        let mut conn_open = ConnState::default();
        let _ = handle_line(
            &mut hub,
            &mut conn_open,
            r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"fuzz"}}"#,
        );
        let _ = handle_line(&mut hub, &mut conn_open, text);
    }
});
