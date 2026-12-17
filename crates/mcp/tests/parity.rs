//! Keeps `docs/parity.md` honest and our tool text from drifting unnoticed.
//!
//! - every Munim tool (the recorded list) and every native deskhand tool must appear in the parity page;
//! - our native and compatibility-mode tool lists are compared with a stored snapshot. A change to a tool's
//!   name, description or schema is a change to what a model reads: update the snapshot on purpose with
//!   `UPDATE_SNAPSHOTS=1 cargo test -p deskhand-mcp --test parity`.
use deskhand_core::{Engine, FakePlatform, Policy};
use deskhand_mcp::{Backend, Legacy, Local};
use serde_json::Value;
use std::path::PathBuf;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..") }

fn local() -> Local<FakePlatform> { Local(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]))) }

fn names(list: &Value) -> Vec<String> {
    list.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
}

#[test]
fn the_parity_page_lists_every_munim_tool_and_every_native_tool() {
    let page = std::fs::read_to_string(root().join("docs/parity.md")).expect("docs/parity.md");
    let munim = std::fs::read_to_string(root().join("docs/parity/munim-0.18.0-tools.txt")).expect("the recorded Munim tool list");
    let munim: Vec<&str> = munim.split_whitespace().collect();
    assert_eq!(munim.len(), 42, "the recorded list is Munim 0.18.0's 42 tools");
    for t in &munim {
        assert!(page.contains(&format!("`{t}`")), "docs/parity.md has no row for Munim's `{t}`");
    }
    for t in names(&local().tool_list()) {
        assert!(page.contains(&format!("`{t}`")), "docs/parity.md does not mention our tool `{t}`");
    }
}

fn check_snapshot(file: &str, list: &Value) {
    let path = root().join("crates/mcp/tests/snapshots").join(file);
    let now = serde_json::to_string_pretty(list).unwrap() + "\n";
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, &now).unwrap();
        return;
    }
    // git on Windows may check the file out with CRLF line endings; the content is what counts
    let was = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("missing snapshot {file}: run with UPDATE_SNAPSHOTS=1")).replace("\r\n", "\n");
    assert!(was == now, "the tool list changed (a model reads this text). If that is intended, rerun with UPDATE_SNAPSHOTS=1 and review the diff of {file}.");
}

#[test]
fn the_native_tool_list_matches_its_snapshot() { check_snapshot("tools.native.json", &local().tool_list()); }

#[test]
fn the_compatibility_mode_tool_list_matches_its_snapshot() { check_snapshot("tools.legacy.json", &Legacy::new(local()).tool_list()); }

#[test]
fn every_tool_says_whether_it_changes_anything() {
    // the read-only hint is what a client (and a user stop) uses to decide what is safe to allow
    for list in [local().tool_list(), Legacy::new(local()).tool_list()] {
        for t in list.as_array().unwrap() {
            assert!(t["annotations"]["readOnlyHint"].is_boolean(), "{} has no readOnlyHint", t["name"]);
            assert_eq!(t["inputSchema"]["type"], "object", "{}", t["name"]);
        }
    }
}
