//! The focus watch against two real windows on a real Windows desktop (R5.2). `#![cfg(windows)]` and `#[ignore]`: it needs
//! two running apps, which `ci/windows-uia-test.ps1` starts (`DH_TARGET` the fixture, `DH_OTHER` a second copy of it under
//! another process name, in front). By hand:
//!
//! ```text
//! $env:DH_TARGET="deskhand-fixture"; $env:DH_OTHER="deskhand-thief"
//! cargo test -p deskhand-platform-windows --test focus_live -- --ignored --nocapture
//! ```
//!
//! What it can prove depends on what Windows lets this process do, and the test says which case it was in rather than
//! pretend: pulling the target to the front from here is itself a `SetForegroundWindow` the foreground lock may refuse
//! (then the steal cannot be staged and the test prints `SKIPPED`), and so may the hand-back (then it is `RestoreFailed`, which
//! is a correct outcome, not a failure). What it asserts is that the watch's claim always matches the real front afterwards.
#![cfg(windows)]
use deskhand_core::{FocusEvent, Platform};
use deskhand_platform_windows::model::Uia;
use deskhand_platform_windows::WindowsPlatform;
use std::time::{Duration, Instant};

fn env(name: &str) -> String { std::env::var(name).unwrap_or_else(|_| panic!("{name} must name a running app")) }

fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if f() { return true; }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("(timed out waiting for {what})");
    false
}

#[test]
#[ignore = "needs the apps ci/windows-uia-test.ps1 starts"]
fn the_foreground_is_read_cheaply_and_a_steal_is_judged_against_the_real_front() {
    let (target, other) = (env("DH_TARGET"), env("DH_OTHER"));
    let p = WindowsPlatform::connect();
    // --- the read path, on a real desktop
    let apps = p.apps().expect("the apps on the desktop");
    assert!(apps.contains(&target) && apps.contains(&other), "both apps are running: {apps:?}");
    const LOOKS: u32 = 2000;
    let t = Instant::now();
    let answered = (0..LOOKS).filter(|_| p.uia.foreground_window().is_some()).count();
    let per_read = t.elapsed().as_micros() as f64 / LOOKS as f64;
    println!("foreground_window: {answered}/{LOOKS} answered, {per_read:.1} us per read (GetForegroundWindow + process name)");
    let t = Instant::now();
    for _ in 0..LOOKS { let _ = p.user_idle_secs(); }
    println!("user_idle_secs: {:.1} us per read; now {:?}", t.elapsed().as_micros() as f64 / LOOKS as f64, p.user_idle_secs());
    assert!(per_read < 3000.0, "one look at the front should be well under 3 ms, was {per_read:.1} us");
    let check = p.diagnostics().into_iter().find(|c| c.name == "focus watch").expect("doctor has a focus watch line");
    println!("doctor: {}", check.detail);

    // --- a steal, if Windows lets us stage one
    if !wait_for("the second app to be in front", 10, || p.frontmost().as_deref() == Some(other.as_str())) {
        println!("SKIPPED: {other} is not in front (front is {:?}), so there is nothing to steal from", p.frontmost());
        return;
    }
    let before = p.frontmost();
    p.set_focus_restore(true);
    p.focus_begin(&target, 1, before.as_deref());
    p.focus_end();
    let window = p.uia.windows(&target).expect("the target's windows").into_iter().next().expect("the target has a window");
    let staged_at = Instant::now();
    let _ = p.uia.activate_window(&window); // the target "pulls itself forward"; the foreground lock may say no
    if !wait_for("the target to come forward", 2, || p.frontmost().as_deref() == Some(target.as_str())) {
        println!("SKIPPED: Windows did not let this process bring {target} to the front (the foreground lock), so no steal was staged; front is {:?}", p.frontmost());
        // what the watch saw during the failed attempt is printed, not asserted: Windows can pass through a transient
        // foreground window while it refuses a request, and that is the real front changing, whatever staged it
        println!("events during the failed attempt: {:?}", p.focus_events());
        return;
    }
    println!("staged: {target} is in front {} ms after the request", staged_at.elapsed().as_millis());
    let mut events = vec![];
    wait_for("the watch to finish", 4, || {
        events.extend(p.focus_events());
        events.iter().any(|e| matches!(e, FocusEvent::Restored { .. } | FocusEvent::RestoreFailed { .. } | FocusEvent::UserTookOver { .. }))
    });
    println!("events: {events:?}");
    let front = p.frontmost();
    assert!(events.iter().any(|e| matches!(e, FocusEvent::Stolen { to, .. } if *to == target)) || events.iter().any(|e| matches!(e, FocusEvent::UserTookOver { .. })),
        "the target coming to the front is a steal (or the machine was in use): {events:?}");
    if events.iter().any(|e| matches!(e, FocusEvent::Restored { .. })) {
        assert_eq!(front.as_deref(), Some(other.as_str()), "Restored is only said when the front really is back");
        println!("RESULT: handed back (Windows allowed SetForegroundWindow)");
    } else if events.iter().any(|e| matches!(e, FocusEvent::RestoreFailed { .. })) {
        assert_eq!(front.as_deref(), Some(target.as_str()), "RestoreFailed leaves the front where it was: nothing else was tried");
        println!("RESULT: Windows refused the hand-back (foreground lock), reported as failed");
    } else {
        println!("RESULT: the watch judged the change the person's (input was recent on this machine): not counted, not undone");
    }
}
