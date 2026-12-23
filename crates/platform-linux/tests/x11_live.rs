//! The X11 side of the focus watch against a real X server (R5.2). `#[ignore]`: it needs a display. Run by the `linux-atspi`
//! CI job under Xvfb, or by hand:
//!
//! ```text
//! cargo test -p deskhand-platform-linux --test x11_live -- --ignored --nocapture --test-threads=1
//! ```
//!
//! These are the calls `x11.rs` makes (`_NET_ACTIVE_WINDOW` read, MIT-SCREEN-SAVER idle read, the EWMH activation request).
//! The test plays the window manager where there is none, so the wire format of each is checked against a real server and
//! not only against a mock. Where a window manager is running (CI runs openbox) the parts that need to be the window
//! manager say so and are skipped.
use deskhand_platform_linux::bus::LazyBus;
use deskhand_platform_linux::input::Session;
use deskhand_platform_linux::model::A11y;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, WindowClass};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::COPY_DEPTH_FROM_PARENT;

fn connect() -> (RustConnection, u32) {
    let (conn, screen) = x11rb::connect(None).expect("a display to connect to (DISPLAY)");
    let root = conn.setup().roots[screen].root;
    (conn, root)
}

fn atom(conn: &RustConnection, name: &str) -> u32 { conn.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom }

fn window(conn: &RustConnection, root: u32) -> u32 {
    let id = conn.generate_id().unwrap();
    conn.create_window(COPY_DEPTH_FROM_PARENT, id, root, 0, 0, 20, 20, 0, WindowClass::INPUT_OUTPUT, 0, &CreateWindowAux::new()).unwrap();
    conn.map_window(id).unwrap();
    conn.flush().unwrap();
    id
}

fn has_window_manager(conn: &RustConnection, root: u32) -> bool {
    let check = atom(conn, "_NET_SUPPORTING_WM_CHECK");
    conn.get_property(false, root, check, AtomEnum::WINDOW, 0, 1).unwrap().reply().unwrap().value_len > 0
}

#[test]
#[ignore = "needs an X display"]
fn the_front_and_the_idle_time_are_read_from_the_server_and_cheaply() {
    assert_eq!(LazyBus::default().session(), Session::X11, "run this with DISPLAY set and no WAYLAND_DISPLAY");
    let bus = LazyBus::default();
    let idle = bus.focus_idle();
    println!("focus_idle: {idle:?}");
    assert!(idle.is_some(), "the X server answers the MIT-SCREEN-SAVER idle query");
    // one look at the front is one property read; the focus watch makes about 65 a second while an action is watched
    const LOOKS: u32 = 2000;
    let t = Instant::now();
    let mut answered = 0;
    for _ in 0..LOOKS { if bus.active_window().is_some() { answered += 1; } }
    let per = t.elapsed().as_micros() as f64 / LOOKS as f64;
    println!("active_window: {answered}/{LOOKS} answered, {per:.1} us per read");
    let t = Instant::now();
    for _ in 0..LOOKS { let _ = bus.focus_idle(); }
    println!("focus_idle: {:.1} us per read", t.elapsed().as_micros() as f64 / LOOKS as f64);
    assert!(per < 3000.0, "a read of the active window should be well under 3 ms, was {per:.1} us");
}

#[test]
#[ignore = "needs an X display"]
fn the_active_window_is_what_the_window_manager_published() {
    let (conn, root) = connect();
    if has_window_manager(&conn, root) {
        println!("SKIPPED: a window manager is running and owns _NET_ACTIVE_WINDOW (the CI fixture test checks it with real windows)");
        return;
    }
    let bus = LazyBus::default();
    let active = atom(&conn, "_NET_ACTIVE_WINDOW");
    assert_eq!(bus.active_window(), None, "no window manager has published the property: blind, not a guess");
    let (a, b) = (window(&conn, root), window(&conn, root));
    conn.change_property32(PropMode::REPLACE, root, active, AtomEnum::WINDOW, &[a]).unwrap();
    conn.flush().unwrap();
    assert_eq!(bus.active_window(), Some(a));
    conn.change_property32(PropMode::REPLACE, root, active, AtomEnum::WINDOW, &[b]).unwrap();
    conn.flush().unwrap();
    assert_eq!(bus.active_window(), Some(b));
    conn.change_property32(PropMode::REPLACE, root, active, AtomEnum::WINDOW, &[0]).unwrap();
    conn.flush().unwrap();
    assert_eq!(bus.active_window(), Some(0), "no window is active");
    assert!(bus.window_viewable(a) && bus.window_viewable(b), "mapped windows are viewable");
    conn.destroy_window(a).unwrap();
    conn.flush().unwrap();
    assert!(!bus.window_viewable(a), "a destroyed window is not one to hand the front to");
}

#[test]
#[ignore = "needs an X display"]
fn a_hand_back_request_is_the_ewmh_message_an_application_sends() {
    let (wm, root) = connect();
    let bus = LazyBus::default();
    let w = window(&wm, root);
    // become the window manager, if there is none: only one client may select SubstructureRedirect on the root window
    let selected = wm.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY)).unwrap().check();
    if selected.is_err() {
        println!("SKIPPED: a window manager is running and already owns SubstructureRedirect");
        return;
    }
    bus.request_active_window(w).expect("the request goes out");
    let active = atom(&wm, "_NET_ACTIVE_WINDOW");
    let deadline = Instant::now() + Duration::from_secs(3);
    let msg = loop {
        match wm.poll_for_event().unwrap() {
            Some(Event::ClientMessage(m)) if m.type_ == active => break m,
            Some(_) => {}
            None if Instant::now() > deadline => panic!("the window manager never saw the request"),
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    let data = msg.data.as_data32();
    println!("received: window {:#x}, source indication {}, timestamp {}, format {}", msg.window, data[0], data[1], msg.format);
    assert_eq!((msg.window, msg.format), (w, 32), "it names the window to activate");
    assert_eq!(data[0], 1, "source indication 1: an application, which is what we are (a pager would be 2)");
}
