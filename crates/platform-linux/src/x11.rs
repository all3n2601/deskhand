//! The X11 side of the focus watch (R5.2): which window the window manager calls active, how long the person
//! has been away, and a request to make a window active. A pure-Rust X connection (`x11rb`), so there is no
//! `xdotool` process per read: a read is one round trip on a Unix socket.
//!
//! Only on an X11 session. Wayland has no equivalent: a client cannot ask which window is in front and cannot
//! take the front, so none of this is attempted there (see `docs/focus.md`).
use x11rb::connection::Connection;
use x11rb::protocol::screensaver::ConnectionExt as _;
use crate::model::XWindow;
use deskhand_core::{Bounds, WindowOp};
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

/// `_NET_MOVERESIZE_WINDOW` flags: bit 8 to 11 say which of x, y, width and height are set, bits 12 and 13 who is asking
/// (1: an application), and the low byte is the gravity. 10 is static gravity: x and y are the client area's corner, which
/// is also what `windows` reads back, so a move reads back as asked whatever the frame's decorations are.
const MOVERESIZE_X: u32 = 1 << 8;
const MOVERESIZE_Y: u32 = 1 << 9;
const MOVERESIZE_W: u32 = 1 << 10;
const MOVERESIZE_H: u32 = 1 << 11;
const MOVERESIZE_APPLICATION: u32 = 1 << 12;
const STATIC_GRAVITY: u32 = 10;
/// ICCCM `IconicState`, the state `WM_CHANGE_STATE` asks for to minimize.
const ICONIC_STATE: u32 = 3;
/// How many bytes of a title are read: a title is the app's text and the whole of it never needs to cross.
const TITLE_BYTES: u32 = 4096;

impl X11 {
    fn atom(&self, name: &str) -> Result<u32, ()> {
        self.conn.intern_atom(false, name.as_bytes()).map_err(|_| ())?.reply().map(|r| r.atom).map_err(|_| ())
    }

    /// A property of a window as 32-bit numbers; empty when it is not set (or the window is gone).
    fn prop32(&self, window: u32, property: u32, ty: impl Into<u32>, max: u32) -> Result<Vec<u32>, ()> {
        match self.conn.get_property(false, window, property, ty, 0, max).map_err(|_| ())?.reply() {
            Ok(r) => Ok(r.value32().map(|v| v.collect()).unwrap_or_default()),
            Err(ReplyError::X11Error(_)) => Ok(vec![]),
            Err(_) => Err(()),
        }
    }

    fn title(&self, window: u32) -> Result<String, ()> {
        let (name, utf8) = (self.atom("_NET_WM_NAME")?, self.atom("UTF8_STRING")?);
        let get = |property: u32, ty: u32| -> Result<Vec<u8>, ()> {
            match self.conn.get_property(false, window, property, ty, 0, TITLE_BYTES / 4).map_err(|_| ())?.reply() {
                Ok(r) => Ok(r.value),
                Err(ReplyError::X11Error(_)) => Ok(vec![]),
                Err(_) => Err(()),
            }
        };
        let t = get(name, utf8)?;
        let t = if t.is_empty() { get(u32::from(AtomEnum::WM_NAME), u32::from(AtomEnum::ANY))? } else { t };
        Ok(String::from_utf8_lossy(&t).into_owned())
    }

    /// The windows of process `pid` that the window manager manages, with their state. `Ok(None)`: no window manager
    /// publishes `_NET_CLIENT_LIST` (there is none, or it is not an EWMH one), so no window can be listed. `Err`: the
    /// connection failed, and a new one is needed.
    pub fn client_windows(&self, pid: u32) -> Result<Option<Vec<XWindow>>, ()> {
        let (list, stacking, pid_atom, state, hidden, full) = (
            self.atom("_NET_CLIENT_LIST")?, self.atom("_NET_CLIENT_LIST_STACKING")?, self.atom("_NET_WM_PID")?,
            self.atom("_NET_WM_STATE")?, self.atom("_NET_WM_STATE_HIDDEN")?, self.atom("_NET_WM_STATE_FULLSCREEN")?,
        );
        let wm_state = self.atom("WM_STATE")?;
        let r = self.conn.get_property(false, self.root, list, AtomEnum::WINDOW, 0, 4096).map_err(|_| ())?.reply().map_err(|_| ())?;
        if r.type_ != u32::from(AtomEnum::WINDOW) { return Ok(None); }
        let clients: Vec<u32> = r.value32().map(|v| v.collect()).unwrap_or_default();
        let stack = self.prop32(self.root, stacking, AtomEnum::WINDOW, 4096)?;
        let active = self.active_window()?.unwrap_or(0);
        // the process's windows, in stacking order (bottom to top), so the last one is the top
        let mine: Vec<u32> = clients.iter().copied().filter(|w| self.prop32(*w, pid_atom, AtomEnum::CARDINAL, 1).ok().and_then(|v| v.first().copied()) == Some(pid)).collect();
        let top = stack.iter().rev().copied().find(|w| mine.contains(w));
        let mut out = Vec::with_capacity(mine.len());
        for w in mine {
            let states = self.prop32(w, state, AtomEnum::ATOM, 64)?;
            // ICCCM's own record of iconic state backs up the EWMH one: a window manager may set either
            let iconic = self.prop32(w, wm_state, wm_state, 2)?.first() == Some(&ICONIC_STATE);
            let minimized = states.contains(&hidden) || iconic;
            let bounds = if minimized { None } else { self.client_area(w)? };
            out.push(XWindow { id: w, title: self.title(w)?, bounds, minimized, fullscreen: states.contains(&full), active: w == active, on_top: top == Some(w) });
        }
        out.sort_by_key(|w| w.id);
        Ok(Some(out))
    }

    /// Where a window's client area is on the screen: its size, and its corner translated to the root window (the
    /// geometry the server keeps is relative to the frame a reparenting window manager puts it in).
    fn client_area(&self, window: u32) -> Result<Option<Bounds>, ()> {
        let g = match self.conn.get_geometry(window).map_err(|_| ())?.reply() { Ok(g) => g, Err(ReplyError::X11Error(_)) => return Ok(None), Err(_) => return Err(()) };
        let t = match self.conn.translate_coordinates(window, self.root, 0, 0).map_err(|_| ())?.reply() { Ok(t) => t, Err(ReplyError::X11Error(_)) => return Ok(None), Err(_) => return Err(()) };
        Ok(Some(Bounds::new(i32::from(t.dst_x), i32::from(t.dst_y), i32::from(g.width), i32::from(g.height))))
    }

    /// A client message to the root window, in the form a window manager reads as a request from an application.
    fn request(&self, window: u32, message: u32, data: [u32; 5]) -> Result<(), ()> {
        let ev = ClientMessageEvent::new(32, window, message, data);
        self.conn.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev).map_err(|_| ())?;
        self.conn.flush().map_err(|_| ())
    }

    /// One window operation, as the EWMH request an application sends and nothing else: no key, no pointer, no
    /// `_NET_ACTIVE_WINDOW` (so nothing here asks for the keyboard focus). The window manager decides; the caller reads
    /// `client_windows` afterwards.
    pub fn window_op(&self, window: u32, op: &WindowOp) -> Result<(), ()> {
        let app = MOVERESIZE_APPLICATION | STATIC_GRAVITY;
        match *op {
            WindowOp::Move { x, y } => self.request(window, self.atom("_NET_MOVERESIZE_WINDOW")?, [app | MOVERESIZE_X | MOVERESIZE_Y, x as u32, y as u32, 0, 0])?,
            WindowOp::Resize { w, h } => self.request(window, self.atom("_NET_MOVERESIZE_WINDOW")?, [app | MOVERESIZE_W | MOVERESIZE_H, 0, 0, w as u32, h as u32])?,
            WindowOp::Minimize => self.request(window, self.atom("WM_CHANGE_STATE")?, [ICONIC_STATE, 0, 0, 0, 0])?,
            // ICCCM: a client takes its window out of the iconic state by mapping it
            WindowOp::Restore => { self.conn.map_window(window).map_err(|_| ())?; self.conn.flush().map_err(|_| ())?; }
            WindowOp::Close => self.request(window, self.atom("_NET_CLOSE_WINDOW")?, [0, 1, 0, 0, 0])?,
            WindowOp::Raise => self.request(window, self.atom("_NET_RESTACK_WINDOW")?, [1, 0, 0 /* Above */, 0, 0])?,
            WindowOp::Fullscreen | WindowOp::ExitFullscreen => {
                let add = u32::from(matches!(op, WindowOp::Fullscreen));
                self.request(window, self.atom("_NET_WM_STATE")?, [add, self.atom("_NET_WM_STATE_FULLSCREEN")?, 0, 1, 0])?;
            }
        }
        Ok(())
    }
}
