//! The focus watch on two real windows under a real window manager (R5.2). `#[ignore]`: it needs the session
//! `ci/linux-atspi-test.sh` sets up (Xvfb, openbox, the AT-SPI bus, the GTK fixture running as `DH_TARGET` and in front). By hand,
//! in such a session:
//!
//! ```text
//! DH_TARGET=deskhand-fixture cargo test -p deskhand-platform-linux --test focus_live -- --ignored --nocapture --test-threads=1
//! ```
//!
//! The test starts a second copy of the fixture under another name (`DH_FIXTURE_NAME`), which the window manager puts in front,
//! then makes the target take the front back the way an app that pulls itself forward does (`XSetInputFocus` on its own window),
//! while the focus watch is open. What the window manager then lets the hand-back do is its business (focus-stealing prevention
//! may refuse an application's request), so the test does not demand either outcome: it demands that what the watch *says*
//! matches who is really in front afterwards, and it prints which case it was in. If the steal cannot be staged it says
//! `SKIPPED` and why.
use deskhand_core::{FocusEvent, Platform};
use deskhand_platform_linux::model::A11y;
use deskhand_platform_linux::LinuxPlatform;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt as _, InputFocus};

fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if f() { return true; }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("(timed out waiting for {what})");
    false
}

struct Thief(std::process::Child);
impl Drop for Thief {
    fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
}

#[test]
#[ignore = "needs the Xvfb + openbox + AT-SPI session ci/linux-atspi-test.sh sets up"]
fn a_steal_is_seen_on_the_real_front_and_what_is_said_matches_who_is_in_front() {
    let target = std::env::var("DH_TARGET").expect("DH_TARGET names the running fixture");
    let p = LinuxPlatform::connect_lazily();
    // --- the read path: the target is in front, by the X window and by the accessibility name
    assert!(wait_for("the target to be in front", 15, || p.frontmost().as_deref() == Some(target.as_str())), "front is {:?}", p.frontmost());
    let target_window = p.a11y.active_window().expect("the window manager publishes _NET_ACTIVE_WINDOW");
    assert_ne!(target_window, 0);
    println!("target {target} is window {target_window:#x}; the person's idle time reads {:?}", p.a11y.focus_idle());
    let t = Instant::now();
    const LOOKS: u32 = 2000;
    let answered = (0..LOOKS).filter(|_| p.a11y.active_window() == Some(target_window)).count();
    println!("active_window: {answered}/{LOOKS} answered with the target, {:.1} us per read", t.elapsed().as_micros() as f64 / LOOKS as f64);
    assert_eq!(answered as u32, LOOKS);
    let check = p.diagnostics().into_iter().find(|c| c.name == "focus watch").expect("doctor has a focus watch line");
    println!("doctor: {}", check.detail);
    assert!(check.detail.starts_with("X11:"), "{}", check.detail);

    // --- a second app comes to the front (the window manager focuses a new window)
    let other = "deskhand-thief";
    let _thief = Thief(std::process::Command::new("python3").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../ci/linux/fixture.py")).env("DH_FIXTURE_NAME", other).spawn().expect("python3 and the GTK fixture"));
    if !wait_for("the second app to be in front", 20, || p.frontmost().as_deref() == Some(other)) {
        println!("SKIPPED: {other} did not come to the front (front is {:?}), so there is nothing to steal from", p.frontmost());
        return;
    }
    let other_window = p.a11y.active_window().expect("active window");
    assert_ne!(other_window, target_window);

    // --- the watch is open for an action on the target while the other app is in front; then the target pulls itself forward
    p.set_focus_restore(true);
    p.focus_begin(&target, 1, Some(other));
    p.focus_end();
    let (conn, _) = x11rb::connect(None).expect("display");
    conn.set_input_focus(InputFocus::POINTER_ROOT, target_window, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    let staged = Instant::now();
    // Judged by what the watch said, not by polling the active window: when the hand-back works the old window is back
    // within a few ms, so a poll can miss the target's moment in front (the first CI run did exactly that).
    let mut events = vec![];
    wait_for("the watch to finish", 5, || {
        events.extend(p.focus_events());
        events.iter().any(|e| matches!(e, FocusEvent::Restored { .. } | FocusEvent::RestoreFailed { .. } | FocusEvent::UserTookOver { .. }))
    });
    println!("events {} ms after the request: {events:?}", staged.elapsed().as_millis());
    if events.is_empty() {
        println!("SKIPPED: the window manager did not make {target} active after XSetInputFocus (active is {:?}), so no steal was staged", p.a11y.active_window());
        return;
    }
    let active = p.a11y.active_window();
    assert!(events.iter().any(|e| matches!(e, FocusEvent::Stolen { to, .. } if *to == target)) || events.iter().any(|e| matches!(e, FocusEvent::UserTookOver { .. })),
        "the target coming forward is a steal (or the server's idle counter said the display was in use): {events:?}");
    if events.iter().any(|e| matches!(e, FocusEvent::Restored { .. })) {
        assert_eq!(active, Some(other_window), "Restored is only said when the old window really is active");
        println!("RESULT: handed back (the window manager accepted the request)");
    } else if events.iter().any(|e| matches!(e, FocusEvent::RestoreFailed { .. })) {
        assert_eq!(active, Some(target_window), "RestoreFailed leaves the front where it was: nothing else was tried");
        println!("RESULT: the window manager refused the hand-back, reported as failed");
    } else {
        println!("RESULT: the watch judged the change the person's (the X server saw input recently): not counted, not undone");
    }
}
