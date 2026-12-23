#![no_main]
use deskhand_browser::bridge::{parse_hello_line, parse_message_line};
use deskhand_browser::pagetext;
use deskhand_browser::peer::{BridgeAuth, MAX_AUTH_LINE, MAX_HELLO_LINE};
use deskhand_rpc::{read_bounded_line_with_terminator, LineError};
use libfuzzer_sys::fuzz_target;
use std::io::Cursor;

fuzz_target!(|data: &[u8]| {
    // 1. Bounded auth line framing and auth line parser.
    let mut auth_r = Cursor::new(data);
    let auth_res =
        read_bounded_line_with_terminator(&mut auth_r, (MAX_AUTH_LINE as usize).saturating_sub(1));
    if data.len() > MAX_AUTH_LINE as usize && !data[..MAX_AUTH_LINE as usize].contains(&b'\n') {
        assert!(matches!(auth_res, Err(LineError::Oversize { .. })));
    }
    if let Ok(text) = std::str::from_utf8(data) {
        let auth = BridgeAuth::new("0".repeat(64));
        let _ = auth.judge_line(text);
    }

    // 2. Hello line framing and closed-set browser name parser.
    let mut hello_r = Cursor::new(data);
    let _ = read_bounded_line_with_terminator(
        &mut hello_r,
        (MAX_HELLO_LINE as usize).saturating_sub(1),
    );
    if let Some((name, _pings)) = parse_hello_line(data) {
        assert!(matches!(name, "Chrome" | "Chromium" | "Firefox"));
    }

    // 3. Body message line parser.
    let _ = parse_message_line(data);

    // 4. Page text cleaning & paging (audit B9).
    if let Ok(text) = std::str::from_utf8(data) {
        if let Some(cleaned) = pagetext::clean_bounded(text) {
            assert!(cleaned.len() <= text.len());
            let page = pagetext::select(&cleaned, 0, Some(200), Some("query"));
            assert!(page.text.chars().count() <= 200);
        }
    }
});
