//! Headless smoke test for generated viewer HTML (skipped without Node + Chromium, unless
//! `DESKHAND_REQUIRE_CHROMIUM` is set: CI sets it where it installs both, and then a skip fails).
use std::path::PathBuf;
use std::process::Command;

fn skipped(why: &str) {
    assert!(std::env::var_os("DESKHAND_REQUIRE_CHROMIUM").is_none(), "skipped, but DESKHAND_REQUIRE_CHROMIUM is set: {why}");
    eprintln!("SKIPPED: {why}");
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn generated_viewer_loads_in_headless_chromium() {
    use deskhand_core::{Action, Api, ElementId, Engine, FakePlatform, Policy};
    use deskhand_trace::{render_html, Header, Recorder, ViewInput, ViewOptions};
    let mut r = Recorder::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])));
    r.tree("TextEdit").unwrap();
    r.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), "hi".into())).unwrap();
    r.tree("TextEdit").unwrap();
    let t = r.into_trace(Header::new("fake", Some("default"), 0));
    let html = render_html(&ViewInput::Trace(t), ViewOptions::default());
    let path = std::env::temp_dir().join(format!("dh-viewer-{}.html", std::process::id()));
    std::fs::write(&path, &html).unwrap();
    let script = root().join("extension/test/viewer.mjs");
    let Some(o) = Command::new("node").arg(&script).arg(&path).output().ok() else {
        let _ = std::fs::remove_file(&path);
        return skipped("node is not installed");
    };
    let _ = std::fs::remove_file(&path);
    match o.status.code() {
        Some(0) => {}
        Some(77) => skipped(String::from_utf8_lossy(&o.stdout).trim()),
        _ => panic!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)),
    }
}