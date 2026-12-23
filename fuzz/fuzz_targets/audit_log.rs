#![no_main]
use deskhand_rpc::{cut_torn_tail_bytes, scan_audit_bytes, AUDIT_MAX_RECORD_LINE};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // 1. In-memory audit JSONL scanner & hash-chain verifier.
    let res = scan_audit_bytes(data);
    if data.len() > AUDIT_MAX_RECORD_LINE && !data[..=AUDIT_MAX_RECORD_LINE].contains(&b'\n') {
        assert!(res.is_err());
    }

    // 2. Torn-tail detection must never return an offset past `data.len()`.
    if let Some(keep) = cut_torn_tail_bytes(data) {
        assert!(keep <= data.len());
    }
});
