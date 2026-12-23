#![no_main]
use deskhand_browser::host::{read_daemon_line, read_frame, write_frame, MAX_FROM_BROWSER, MAX_MESSAGE};
use libfuzzer_sys::fuzz_target;
use std::io::Cursor;

fuzz_target!(|data: &[u8]| {
    // 1. Browser -> host length-prefixed frame reader.
    let mut cursor = Cursor::new(data);
    if let Ok(Some(body)) = read_frame(&mut cursor) {
        assert!(body.len() <= MAX_FROM_BROWSER);
        assert!(body.len() <= data.len());
        // Round-trip when within the daemon -> browser frame cap.
        if body.len() <= MAX_MESSAGE {
            let mut out = Vec::new();
            write_frame(&mut out, &body).expect("write_frame must accept bodies <= MAX_MESSAGE");
            let mut back = Cursor::new(out);
            let decoded = read_frame(&mut back).expect("round-trip read_frame").expect("non-EOF");
            assert_eq!(decoded, body);
        }
    }

    // 2. Daemon -> host bounded line reader.
    let mut line_r = Cursor::new(data);
    let _ = read_daemon_line(&mut line_r);

    // 3. Direct write_frame cap enforcement.
    if data.len() > MAX_MESSAGE {
        let mut sink = std::io::sink();
        assert!(write_frame(&mut sink, data).is_err());
    }
});
