//! Runs the extension's JavaScript tests (real Chromium over CDP) when Node and a Chromium are
//! available, and says so loudly when they are not. With `DESKHAND_REQUIRE_CHROMIUM` set (CI sets it
//! where it installs Node and Chromium) a skip is a failure instead.
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..") }

fn skipped(why: &str) {
    assert!(std::env::var_os("DESKHAND_REQUIRE_CHROMIUM").is_none(), "skipped, but DESKHAND_REQUIRE_CHROMIUM is set: {why}");
    eprintln!("SKIPPED: {why}");
}

fn node(script: &str) -> Option<std::process::Output> {
    Command::new("node").arg(root().join(script)).output().ok()
}

#[test]
fn the_extension_ids_match_their_manifests() {
    let Some(o) = node("extension/test/id.mjs") else { eprintln!("SKIPPED: node is not installed"); return };
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn the_page_agent_works_in_a_real_browser() {
    let Some(o) = node("extension/test/run.mjs") else { return skipped("node is not installed") };
    match o.status.code() {
        Some(0) => {}
        Some(77) => skipped(String::from_utf8_lossy(&o.stdout).trim()),
        _ => panic!("{}", String::from_utf8_lossy(&o.stdout)),
    }
}

#[test]
fn the_page_agent_detects_captcha_and_bot_wall_fixtures_without_false_alarms() {
    let Some(o) = node("extension/test/captcha.mjs") else { eprintln!("SKIPPED: node is not installed"); return };
    match o.status.code() {
        Some(0) => {}
        Some(77) => eprintln!("SKIPPED: {}", String::from_utf8_lossy(&o.stdout).trim()),
        _ => panic!("{}", String::from_utf8_lossy(&o.stdout)),
    }
}

/// R6.2: frames of another origin (two hosts on one machine), through the page agent in a real headless Chromium.
#[test]
fn the_page_agent_reads_frames_of_another_origin_and_refuses_what_it_must() {
    let Some(o) = node("extension/test/xframes.mjs") else { return skipped("node is not installed") };
    match o.status.code() {
        Some(0) => {}
        Some(77) => skipped(String::from_utf8_lossy(&o.stdout).trim()),
        _ => panic!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)),
    }
}

/// The service worker against a fake `chrome` (no browser needed, only Node): tab ownership, what is
/// reported after a redirect, and what is closed when the daemon goes away.
#[test]
fn the_service_worker_only_touches_tabs_it_was_given_and_cleans_up() {
    let Some(o) = node("extension/test/background.mjs") else { eprintln!("SKIPPED: node is not installed"); return };
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn the_extension_packages_reproducibly_and_match_workspace_version() {
    let Some(o) = node("extension/test/package.mjs") else { eprintln!("SKIPPED: node is not installed"); return };
    match o.status.code() {
        Some(0) => {}
        Some(77) => eprintln!("SKIPPED: {}", String::from_utf8_lossy(&o.stdout).trim()),
        _ => panic!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)),
    }
}
