#![no_main]
use deskhand_core::sites::{host_of, normalize_site_entry, origin_of, private_network};
use deskhand_core::{Policy, PolicyFile, MAX_POLICY_BYTES};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };

    // 1. Policy file parser (must reject oversize files cleanly and never panic).
    let parsed = PolicyFile::parse(text);
    if text.len() > MAX_POLICY_BYTES {
        assert!(parsed.is_err());
    }
    if let Ok(pf) = parsed {
        let p = Policy::new(pf.allow, pf.deny).with_ask(pf.ask);
        let _ = p.allows("TextEdit");
        let _ = p.allows_names(&[text, "Mail"], &[text]);
        let _ = p.asks_app(&[text]);
        let _ = p.asks_site(text);
        let _ = p.deny_for_an_instance_of(&[text]);
    }

    // 2. Site host & entry canonicalizers (also exercised by PolicyFile::parse).
    if let Some(host) = host_of(text) {
        let _ = private_network(&host);
        assert_eq!(host_of(&format!("https://{host}/")).as_deref(), Some(host.as_str()));
    }
    let _ = origin_of(text);
    if let Ok(entry) = normalize_site_entry(text) {
        assert_eq!(host_of(&format!("https://{entry}/")).as_deref(), Some(entry.as_str()));
    }
});
