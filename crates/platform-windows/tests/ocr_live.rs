//! `ocr` on a real window of a real Windows desktop (R2.6): `PrintWindow` of the app's main window, read by
//! `Windows.Media.Ocr`, through the same provider the engine uses. `#![cfg(windows)]` and `#[ignore]`: it needs a running app that
//! shows known text, which `ci/windows-uia-test.ps1` starts (`DH_OCR_APP` the WinForms fixture, whose `Save` button and `idle`
//! label are on screen) and an OCR language (`Language.OCR~~~en-US`). By hand:
//!
//! ```text
//! $env:DH_OCR_APP="deskhand-fixture"
//! cargo test -p deskhand-platform-windows --test ocr_live -- --ignored --nocapture
//! ```
//!
//! It does not bring the window forward: the picture is what the window paints, whatever is in front of it.
#![cfg(windows)]
use deskhand_core::Platform;
use deskhand_platform_windows::WindowsPlatform;

#[test]
#[ignore = "needs the app ci/windows-uia-test.ps1 starts"]
fn a_real_window_is_pictured_and_its_text_is_read_and_placed() {
    let app = std::env::var("DH_OCR_APP").expect("DH_OCR_APP must name a running app");
    let provider = WindowsPlatform::connect().pixel_provider().expect("the Windows backend has an OCR provider");
    let read = provider.read_region(&app).unwrap_or_else(|code| panic!("ocr of {app}: {code} ({:?})", provider.failure_detail()));
    for n in &read.nodes { println!("ocr: {:?} at {:?}", n.title, n.bounds); }
    let region = read.bounds.expect("the region is the window");
    assert!(region.w > 50 && region.h > 50, "{region:?}");
    let save = read.nodes.iter().find(|n| n.title.to_lowercase().contains("save")).unwrap_or_else(|| panic!("the Save button's caption was read: {:?}", read.nodes.iter().map(|n| &n.title).collect::<Vec<_>>()));
    let b = save.bounds.expect("a text has a box");
    assert!(b.x >= region.x && b.y >= region.y && b.x + b.w <= region.x + region.w && b.y + b.h <= region.y + region.h, "{b:?} inside {region:?}");
    assert!(b.w > 0 && b.h > 0 && b.w < region.w && b.h < region.h / 2, "a box about the size of a caption: {b:?}");
}
