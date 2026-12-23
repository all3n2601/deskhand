//! Deterministic property and seed-corpus tests for the policy file parser, app name
//! folding, and site host canonicalizer (roadmap R4.7).
use deskhand_core::sites::{host_of, normalize_site_entry, origin_of, private_network};
use deskhand_core::{ForegroundRule, Policy, PolicyFile, ASK_KINDS, MAX_POLICY_BYTES};
use serde_json::json;
use std::path::PathBuf;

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

#[test]
fn policy_corpus_seeds_never_panic_and_hosts_are_idempotent() {
    for (_path, data) in corpus_files("policy_file") {
        let Ok(text) = std::str::from_utf8(&data) else { continue };
        let _ = PolicyFile::parse(text);
        if let Some(h) = host_of(text) {
            let _ = private_network(&h);
            assert_eq!(host_of(&format!("https://{h}/")).as_deref(), Some(h.as_str()));
        }
        let _ = origin_of(text);
        if let Ok(entry) = normalize_site_entry(text) {
            assert_eq!(host_of(&format!("https://{entry}/")).as_deref(), Some(entry.as_str()));
        }
    }
}

#[test]
fn policy_file_rejects_oversize_input_with_error() {
    let big = format!(r#"{{"deny":["{}"]}}"#, "a".repeat(MAX_POLICY_BYTES));
    assert!(big.len() > MAX_POLICY_BYTES);
    let err = PolicyFile::parse(&big).unwrap_err();
    assert!(err.contains("too large"), "unexpected error: {err}");
}

#[test]
fn policy_file_round_trips_generated_valid_configs() {
    let mut rng = Rng(0xc0de_f00d_1111_2222);
    let apps = ["TextEdit", "Mail", "Notes", "Terminal", "Finder"];
    let sites = ["example.com", "bank.example", "*.shop.example", "bücher.example", "[::1]"];
    let fg = [None, Some(ForegroundRule::Block), Some(ForegroundRule::Ask), Some(ForegroundRule::Allow)];
    for _ in 0..200 {
        let allow: Option<Vec<String>> = (rng.usize(2) == 0).then(|| {
            (0..rng.usize(4)).map(|_| apps[rng.usize(apps.len())].to_string()).collect()
        });
        let deny: Vec<String> = (0..rng.usize(4)).map(|_| apps[rng.usize(apps.len())].to_string()).collect();
        let ask_apps: Vec<String> = (0..rng.usize(3)).map(|_| apps[rng.usize(apps.len())].to_string()).collect();
        let ask_sites: Vec<String> = (0..rng.usize(3)).map(|_| sites[rng.usize(sites.len())].to_string()).collect();
        let ask_actions: Vec<String> = (0..rng.usize(4)).map(|_| ASK_KINDS[rng.usize(ASK_KINDS.len())].to_string()).collect();
        let risky = rng.usize(2) == 0;
        let f = fg[rng.usize(fg.len())];
        let mut obj = json!({
            "version": 1,
            "deny": deny,
            "ask": {
                "apps": ask_apps,
                "sites": ask_sites,
                "actions": ask_actions,
                "risky": risky,
            }
        });
        if let Some(a) = &allow {
            obj["allow"] = json!(a);
        }
        if let Some(rule) = f {
            obj["foreground"] = json!(rule.as_str());
        }
        let text = obj.to_string();
        let pf = PolicyFile::parse(&text).unwrap_or_else(|e| panic!("failed on {text}: {e}"));
        assert_eq!(pf.allow, allow);
        assert_eq!(pf.deny, deny);
        assert_eq!(pf.ask.apps, ask_apps);
        assert_eq!(pf.ask.actions, ask_actions);
        assert_eq!(pf.risky_ask, risky);
        assert_eq!(pf.foreground, f);
        // Every normalized site matches host_of idempotently.
        for s in &pf.ask.sites {
            assert_eq!(host_of(&format!("https://{s}/")).as_deref(), Some(s.as_str()));
        }
        let policy = Policy::new(pf.allow, pf.deny).with_ask(pf.ask);
        let _ = policy.allows("TextEdit");
    }
}

#[test]
fn policy_and_site_parsers_deterministic_fuzz_never_panic() {
    let mut rng = Rng(0x7777_8888_9999_0004);
    let pieces = [
        "http://", "https://", "file://", "[", "]", ":", ".", "..", "-", "_", "@", "/", "\\", "?",
        "#", "%25", "xn--", "bücher", "日本語", "ｂａｎｋ", "。", "127", "0", "ffff", "::", "65536",
        "80", "\u{200b}", "\u{0}", "\n", "{", "}", "\"", ",", "allow", "deny", "ask", "version",
        "foreground", "risky", "sites", "apps", "actions", "null", "true", "[]", "1", "2",
    ];
    for iter in 0..1000 {
        let n = rng.usize(16);
        let s: String = (0..n).map(|_| pieces[rng.usize(pieces.len())]).collect();
        let _ = PolicyFile::parse(&s);
        if let Some(h) = host_of(&s) {
            let _ = private_network(&h);
            assert_eq!(
                host_of(&format!("https://{h}/")).as_deref(),
                Some(h.as_str()),
                "iter {iter}: non-idempotent host {h:?} from {s:?}"
            );
        }
        let _ = origin_of(&s);
        if let Ok(entry) = normalize_site_entry(&s) {
            assert_eq!(
                host_of(&format!("https://{entry}/")).as_deref(),
                Some(entry.as_str()),
                "iter {iter}: non-idempotent entry {entry:?} from {s:?}"
            );
        }
    }
}
