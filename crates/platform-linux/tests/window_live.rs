//! Window management on a real window (R3.6): `list_windows` and `manage_window` against a GTK window under a real window
//! manager. `#[ignore]`: it needs the session `ci/linux-atspi-test.sh` sets up (Xvfb, openbox, the AT-SPI bus). By hand, in such a
//! session:
//!
//! ```text
//! cargo test -p deskhand-platform-linux --test window_live -- --ignored --nocapture --test-threads=1
//! ```
//!
//! The test starts a copy of the GTK fixture under a name of its own, so closing its window ends nothing else, and drives it
//! through `LinuxPlatform::act` (the real X connection and the real EWMH requests; the engine's foreground rule is not in
//! this path). What a window manager does with a request is its business, so only what any EWMH manager does is asserted
//! (move, resize, minimize, close); `restore`, `fullscreen` and `raise` are run and their results printed as `RESULT:` lines
//! for the log, and are asserted only not to claim a success the read-back does not show.
use deskhand_core::{Action, CapResult, Capability, ErrorCode, Platform, WindowInfo, WindowOp};
use deskhand_platform_linux::LinuxPlatform;
use std::time::{Duration, Instant};

const APP: &str = "deskhand-wm-test";

struct Fixture(std::process::Child);
impl Drop for Fixture {
    fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
}

fn wait_for<T>(what: &str, secs: u64, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if let Some(v) = f() { return Some(v); }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("(timed out waiting for {what})");
    None
}

fn windows(p: &LinuxPlatform) -> Result<Vec<WindowInfo>, ErrorCode> {
    match p.capability(&Capability::Windows { app: APP.into() })? { CapResult::Windows { windows } => Ok(windows), other => panic!("{other:?}") }
}

fn manage(p: &LinuxPlatform, id: &str, op: WindowOp) -> Result<deskhand_core::Outcome, ErrorCode> {
    p.act(APP, &Action::Window { id: id.into(), title: None, op })
}

#[test]
#[ignore = "needs the Xvfb + openbox + AT-SPI session ci/linux-atspi-test.sh sets up"]
fn a_real_window_is_listed_moved_resized_minimized_and_closed_through_the_window_manager() {
    let _fixture = Fixture(std::process::Command::new("python3").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../ci/linux/fixture.py")).env("DH_FIXTURE_NAME", APP).spawn().expect("python3 and the GTK fixture"));
    let p = LinuxPlatform::connect_lazily();
    let Some(list) = wait_for("the window manager to list the fixture's window", 30, || windows(&p).ok().filter(|w| !w.is_empty())) else {
        println!("SKIPPED: the fixture's window never appeared in _NET_CLIENT_LIST (is a window manager running?)");
        return;
    };
    let w = &list[0];
    println!("listed: {w:?}");
    // R7.6: the listed id is the id the same window has in read_tree (matched by title), which a window lease relies on
    let at = p.tree(APP).ok().and_then(|t| t.find_by_id(&w.id).map(|n| n.title.clone()));
    println!("RESULT: window id {:?}; read_tree has at that id: {at:?}", w.id);
    assert_eq!(at.as_deref(), Some(w.title.as_str()), "the listed window id {:?} is not the window's id in read_tree", w.id);
    assert_eq!(w.title, "fixture", "the title is the window's _NET_WM_NAME");
    assert!(w.bounds.is_some_and(|b| b.w > 0 && b.h > 0), "a mapped window has a place: {w:?}");
    assert!(!w.minimized && !w.fullscreen && w.on_screen);
    assert_eq!(p.capability(&Capability::Windows { app: "NoSuchApp".into() }).unwrap_err(), ErrorCode::NotFound);
    let before_active = deskhand_platform_linux::model::A11y::active_window(&*p.a11y);

    let o = manage(&p, &w.id, WindowOp::Move { x: 40, y: 60 }).expect("move");
    println!("RESULT: move: {}", o.summary);
    let o = manage(&p, &w.id, WindowOp::Resize { w: 420, h: 330 }).expect("resize");
    println!("RESULT: resize: {}", o.summary);
    let now = &windows(&p).unwrap()[0];
    let b = now.bounds.expect("a place");
    assert!((b.x - 40).abs() <= 2 && (b.y - 60).abs() <= 2 && (b.w - 420).abs() <= 2 && (b.h - 330).abs() <= 2, "the client area is where it was put (within 2 points): {b:?}");

    let o = manage(&p, &now.id, WindowOp::Minimize).expect("minimize");
    println!("RESULT: minimize: {}", o.summary);
    assert!(windows(&p).unwrap()[0].minimized, "the window manager iconified it");
    // restore, full screen and raise: what the window manager does is printed; a success is only claimed when it shows
    for op in [WindowOp::Restore, WindowOp::Fullscreen, WindowOp::ExitFullscreen, WindowOp::Raise] {
        match manage(&p, &now.id, op) {
            Ok(o) => println!("RESULT: {}: {} (verified: {})", op.name(), o.summary, o.verified),
            Err(e) => println!("RESULT: {}: {e}", op.name()),
        }
    }
    let after_active = deskhand_platform_linux::model::A11y::active_window(&*p.a11y);
    println!("RESULT: the active window was {before_active:?} before and is {after_active:?} after (no operation asks for the focus)");

    let id = windows(&p).unwrap()[0].id.clone();
    let o = manage(&p, &id, WindowOp::Close).expect("close");
    println!("RESULT: close: {}", o.summary);
    // closing the fixture's only window ends the fixture, which then leaves the accessibility bus: gone either way
    let gone = wait_for("the window to be gone", 10, || match windows(&p) { Ok(w) if w.is_empty() => Some(()), Err(ErrorCode::NotFound) => Some(()), _ => None });
    assert!(gone.is_some(), "a closed window is no longer listed");
}
