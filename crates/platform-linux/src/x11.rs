//! The X11 side of the focus watch (R5.2): which window the window manager calls active, how long the person
//! has been away, and a request to make a window active. A pure-Rust X connection (`x11rb`), so there is no
//! `xdotool` process per read: a read is one round trip on a Unix socket.
//!
//! Only on an X11 session. Wayland has no equivalent: a client cannot ask which window is in front and cannot
//! take the front, so none of this is attempted there (see `docs/focus.md`).
use x11rb::connection::Connection;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, MapState};
use x11rb::rust_connection::{ReplyError, RustConnection};
use std::time::Duration;

/// `_NET_ACTIVE_WINDOW` source indication: 1 is an application, 2 a pager (a person's tool). We are an application
/// and say so: a window manager with focus-stealing prevention may then refuse, and that refusal is respected.
const SOURCE_APPLICATION: u32 = 1;

pub struct X11 {
    conn: RustConnection,
    root: u32,
    active_atom: u32,
}

impl X11 {
    /// Connect to the display named by `DISPLAY`. `None` when there is none to reach.
    pub fn connect() -> Option<Self> {
        let (conn, screen) = RustConnection::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        let active_atom = conn.intern_atom(false, b"_NET_ACTIVE_WINDOW").ok()?.reply().ok()?.atom;
        Some(Self { conn, root, active_atom })
    }

    /// The window the window manager says is active: `Ok(Some(0))` none is, `Ok(None)` the property is not there (no window
    /// manager that publishes it). `Err`: the connection failed, and a new one is needed.
    pub fn active_window(&self) -> Result<Option<u32>, ()> {
        let r = self.conn.get_property(false, self.root, self.active_atom, AtomEnum::WINDOW, 0, 1).map_err(|_| ())?.reply().map_err(|_| ())?;
        if r.type_ != u32::from(AtomEnum::WINDOW) { return Ok(None); }
        Ok(Some(r.value32().and_then(|mut v| v.next()).unwrap_or(0)))
    }

    /// Time since the last keyboard or mouse event the X server saw (MIT-SCREEN-SAVER), input sent through XTEST
    /// included: see `input::human_idle_ms`. `Ok(None)`: the server has no such extension.
    pub fn idle(&self) -> Result<Option<Duration>, ()> {
        match self.conn.screensaver_query_info(self.root).map_err(|_| ())?.reply() {
            Ok(r) => Ok(Some(Duration::from_millis(r.ms_since_user_input as u64))),
            Err(ReplyError::X11Error(_)) => Ok(None),
            Err(_) => Err(()),
        }
    }

    /// Whether the window exists and is on screen (a window that was closed or iconified is not one to hand the front to).
    pub fn viewable(&self, window: u32) -> Result<bool, ()> {
        match self.conn.get_window_attributes(window).map_err(|_| ())?.reply() {
            Ok(a) => Ok(a.map_state == MapState::VIEWABLE),
            Err(ReplyError::X11Error(_)) => Ok(false), // BadWindow: it is gone
            Err(_) => Err(()),
        }
    }

    /// Ask the window manager to make `window` active: the EWMH client message to the root window, as an application,
    /// with no timestamp. The window manager decides; the caller reads `active_window` afterwards.
    pub fn request_active(&self, window: u32) -> Result<(), ()> {
        let ev = ClientMessageEvent::new(32, window, self.active_atom, [SOURCE_APPLICATION, 0, 0, 0, 0]);
        self.conn.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev).map_err(|_| ())?;
        self.conn.flush().map_err(|_| ())
    }
}
