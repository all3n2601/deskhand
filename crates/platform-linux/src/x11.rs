//! The X11 side of the focus watch (R5.2): which window the window manager calls active, how long the person
//! has been away, and a request to make a window active. A pure-Rust X connection (`x11rb`), so there is no
//! `xdotool` process per read: a read is one round trip on a Unix socket.
//!
//! Only on an X11 session. Wayland has no equivalent: a client cannot ask which window is in front and cannot
//! take the front, so none of this is attempted there (see `docs/focus.md`).
use x11rb::connection::Connection;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::shape::{ConnectionExt as _, SK};
use x11rb::protocol::res::{ClientIdMask, ClientIdSpec, ConnectionExt as _};
use crate::model::XWindow;
use deskhand_core::{Bounds, WindowOp};
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, ImageFormat, ImageOrder, MapState};
use x11rb::rust_connection::{ReplyError, RustConnection};
use std::time::Duration;

/// `_NET_ACTIVE_WINDOW` source indication: 1 is an application, 2 a pager (a person's tool). We are an application
/// and say so: a window manager with focus-stealing prevention may then refuse, and that refusal is respected.
const SOURCE_APPLICATION: u32 = 1;

pub struct X11 {
    conn: RustConnection,
    root: u32,
    /// Which of the server's screens `root` is (the one `DISPLAY` names).
    screen: usize,
    active_atom: u32,
    /// Why the last `capture` was refused, when there is more to say than its code (taken by `take_refusal`).
    refusal: std::sync::Mutex<Option<&'static str>>,
}

impl X11 {
    /// Connect to the display named by `DISPLAY`. `None` when there is none to reach.
    pub fn connect() -> Option<Self> {
        let (conn, screen) = RustConnection::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        let active_atom = conn.intern_atom(false, b"_NET_ACTIVE_WINDOW").ok()?.reply().ok()?.atom;
        Some(Self { conn, root, screen, active_atom, refusal: Default::default() })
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
        let xres = x11rb::connection::RequestConnection::extension_information(&self.conn, x11rb::protocol::res::X11_EXTENSION_NAME).map_err(|_| ())?.is_some();
        let mut mine = vec![];
        for &w in &clients {
            let claimed = self.prop32(w, pid_atom, AtomEnum::CARDINAL, 1)?.first().copied();
            let known = if xres { self.client_pid(w)? } else { None };
            if owner_pid(xres, known, claimed) == Some(pid) { mine.push(w); }
        }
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

    /// The process of the X client that created `window`, as the server knows it from the client's local connection
    /// (X-Resource `LOCAL_CLIENT_PID`); `None` when the server cannot tell (a remote client, an old server).
    pub fn client_pid(&self, window: u32) -> Result<Option<u32>, ()> {
        let spec = [ClientIdSpec { client: window, mask: ClientIdMask::LOCAL_CLIENT_PID }];
        let cookie = match self.conn.res_query_client_ids(&spec) { Ok(c) => c, Err(e) => return unsent_lookup(&e) };
        match cookie.reply() {
            Ok(r) => Ok(r.ids.iter().find(|i| i.spec.mask == ClientIdMask::LOCAL_CLIENT_PID).and_then(|i| i.value.first().copied())),
            Err(ReplyError::X11Error(_)) => Ok(None),
            Err(_) => Err(()),
        }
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

/// How the screen's pixels are laid out, from the connection setup: what `capture` checks before it reads any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PixelLayout {
    pub depth: u8,
    pub bits_per_pixel: u8,
    pub lsb_first: bool,
    pub masks: (u32, u32, u32),
}

impl PixelLayout {
    /// The one layout `capture` reads: 24 (or 32) bit true colour, four bytes a pixel, least significant byte first, red in
    /// the third byte. That is what Xvfb, Xorg and Xwayland give on every little-endian machine; anything else (a 16-bit
    /// display, a big-endian server) is refused rather than guessed at.
    pub fn is_bgrx(&self) -> bool {
        matches!(self.depth, 24 | 32) && self.bits_per_pixel == 32 && self.lsb_first && self.masks == (0x00ff_0000, 0x0000_ff00, 0x0000_00ff)
    }
}

/// The part of `area` (root coordinates) that is on a screen of `screen_w` x `screen_h` pixels, as `(x, y, w, h)`; `None`
/// when none of it is. A window partly off the screen is pictured as far as it is on it.
pub(crate) fn clip_to_screen(area: Bounds, screen_w: u16, screen_h: u16) -> Option<(i16, i16, u16, u16)> {
    let (sw, sh) = (i64::from(screen_w), i64::from(screen_h));
    let x0 = i64::from(area.x).clamp(0, sw);
    let y0 = i64::from(area.y).clamp(0, sh);
    let x1 = (i64::from(area.x) + i64::from(area.w.max(0))).clamp(0, sw);
    let y1 = (i64::from(area.y) + i64::from(area.h.max(0))).clamp(0, sh);
    if x1 <= x0 || y1 <= y0 { return None; }
    Some((x0 as i16, y0 as i16, (x1 - x0) as u16, (y1 - y0) as u16))
}

/// A `GetImage` answer in the BGRX layout as BGRA with every pixel opaque (the fourth byte of a 24-bit pixel is
/// whatever the server left there). `None` when the bytes are not `w * h * 4`.
pub(crate) fn bgrx_to_bgra(mut data: Vec<u8>, w: u16, h: u16) -> Option<Vec<u8>> {
    if data.len() != usize::from(w) * usize::from(h) * 4 { return None; }
    for px in data.as_chunks_mut::<4>().0 { px[3] = 0xff; }
    Some(data)
}

/// The most windows stacked above the pictured one (mapped or not) that a capture asks about, under the server grab.
pub const MAX_ABOVE: usize = 256;

pub const TOO_MANY_WINDOWS: &str = "there are more than 256 windows stacked above this one, so it is not pictured (asking about each would hold up the display)";
pub const TOO_MANY_RECTS: &str = "the windows over this one, or its shape, are made of more than 4096 rectangles, so it is not pictured";
pub const COMPOSITING: &str = "a compositing manager runs on this display (it owns _NET_WM_CM_Sn), and a translucent window could show what is under it, so no window is pictured here";
pub const PIXEL_LAYOUT: &str = "this display's pixel layout is not 32-bit true colour (BGRX), which is the only one read";

/// The children of the root stacked above `top` (bottom to top), `Ok(None)` when `top` is not one of them, `Err` when there
/// are more than `MAX_ABOVE`.
pub(crate) fn children_above(kids: &[u32], top: u32) -> Result<Option<&[u32]>, ()> {
    let Some(at) = kids.iter().position(|k| *k == top) else { return Ok(None) };
    let above = &kids[at + 1..];
    if above.len() > MAX_ABOVE { return Err(()); }
    Ok(Some(above))
}

/// Which process a window belongs to. Where the server has X-Resource, only what it knows of the client that made the window
/// counts: a window it cannot tell about belongs to no process, whatever it says of itself. Only on a server without
/// X-Resource is the window's own word taken (`_NET_WM_PID`, which any client can set to any number).
/// A process lookup that could not be sent: on a server without X-Resource the answer is "not known" (the connection is fine
/// and is kept); anything else means the connection broke.
pub(crate) fn unsent_lookup(e: &x11rb::errors::ConnectionError) -> Result<Option<u32>, ()> {
    match e { x11rb::errors::ConnectionError::UnsupportedExtension => Ok(None), _ => Err(()) }
}

/// What a failed reply means for a capture: the server refusing a request (a window that went away) is `NotFound`, which keeps
/// the connection; anything else is a broken connection (`Unavailable`, which drops it).
fn reply_code(e: ReplyError) -> deskhand_core::ErrorCode {
    match e { ReplyError::X11Error(_) => deskhand_core::ErrorCode::NotFound, _ => deskhand_core::ErrorCode::Unavailable }
}

pub(crate) fn owner_pid(xres: bool, known: Option<u32>, claimed: Option<u32>) -> Option<u32> { if xres { known } else { claimed } }

/// The most rectangles a picture is cut by (the windows above it, or one SHAPE region): more is refused rather than processed,
/// so a window with a pathological shape cannot make a capture slow.
pub const MAX_RECTS: usize = 4096;

/// What a capture read under the grab, before any pixel is touched.
struct Raw {
    clip: (i16, i16, u16, u16),
    data: Vec<u8>,
    above: Vec<Bounds>,
    masks: Vec<Vec<Bounds>>,
}

/// How many of `rects` (root coordinates) cover each pixel of a `clip`-sized picture: per row, +1 where a rectangle starts
/// and -1 where it ends, then a running sum. Linear in the picture and in the rectangles' heights.
fn coverage(clip: (i16, i16, u16, u16), rects: &[Bounds]) -> Vec<u32> {
    let (cx, cy, cw, ch) = (i64::from(clip.0), i64::from(clip.1), i64::from(clip.2), i64::from(clip.3));
    let w = cw as usize;
    let mut diff = vec![0i32; (w + 1) * ch as usize];
    for r in rects {
        let x0 = (i64::from(r.x) - cx).clamp(0, cw);
        let x1 = (i64::from(r.x) + i64::from(r.w.max(0)) - cx).clamp(0, cw);
        let y0 = (i64::from(r.y) - cy).clamp(0, ch);
        let y1 = (i64::from(r.y) + i64::from(r.h.max(0)) - cy).clamp(0, ch);
        if x1 <= x0 { continue; }
        for row in y0 as usize..y1 as usize {
            diff[row * (w + 1) + x0 as usize] += 1;
            diff[row * (w + 1) + x1 as usize] -= 1;
        }
    }
    let mut out = Vec::with_capacity(w * ch as usize);
    for row in diff.chunks_exact(w + 1) {
        let mut n = 0i32;
        for d in &row[..w] { n += d; out.push(n.max(0) as u32); }
    }
    out
}

/// Which pixels of a `clip`-sized picture may be kept: none that a window in `above` covers, and only those every mask (a
/// union of rectangles: the window's and its ancestors' rectangles and SHAPE regions) holds. `None` when there are more than
/// `MAX_RECTS` rectangles in `above` or in one mask.
pub(crate) fn keep_mask(clip: (i16, i16, u16, u16), above: &[Bounds], masks: &[Vec<Bounds>]) -> Option<Vec<bool>> {
    if above.len() > MAX_RECTS || masks.iter().any(|m| m.len() > MAX_RECTS) { return None; }
    let mut keep: Vec<bool> = coverage(clip, above).into_iter().map(|n| n == 0).collect();
    for m in masks {
        for (k, n) in keep.iter_mut().zip(coverage(clip, m)) { if n == 0 { *k = false; } }
    }
    Some(keep)
}

impl X11 {
    /// The screen's pixel layout, from the connection setup and the root window's visual.
    fn layout(&self) -> Option<PixelLayout> {
        let setup = self.conn.setup();
        let screen = setup.roots.get(self.screen)?;
        let depth = screen.root_depth;
        let bits_per_pixel = setup.pixmap_formats.iter().find(|f| f.depth == depth)?.bits_per_pixel;
        let visual = screen.allowed_depths.iter().filter(|d| d.depth == depth).flat_map(|d| d.visuals.iter()).find(|v| v.visual_id == screen.root_visual)?;
        Some(PixelLayout { depth, bits_per_pixel, lsb_first: setup.image_byte_order == ImageOrder::LSB_FIRST, masks: (visual.red_mask, visual.green_mask, visual.blue_mask) })
    }

    /// The child of the root window that holds `window` (the frame a reparenting window manager puts it in, or the window).
    fn top_level(&self, window: u32) -> Result<Option<u32>, ()> {
        let mut w = window;
        for _ in 0..32 {
            let t = match self.conn.query_tree(w).map_err(|_| ())?.reply() { Ok(t) => t, Err(ReplyError::X11Error(_)) => return Ok(None), Err(_) => return Err(()) };
            if t.parent == self.root || t.parent == 0 { return Ok(Some(w)); }
            w = t.parent;
        }
        Ok(None)
    }

    /// Whether a compositing manager runs on this screen (it owns `_NET_WM_CM_Sn`). Under one a window can be translucent,
    /// so what is below it would show in a read of the root window.
    fn compositing(&self) -> Result<bool, ()> {
        let atom = self.atom(&format!("_NET_WM_CM_S{}", self.screen))?;
        Ok(self.conn.get_selection_owner(atom).map_err(|_| ())?.reply().map_err(|_| ())?.owner != 0)
    }

    /// What of the screen `window` really shows, as masks for `keep_mask`: the rectangle of the window and of each of its
    /// ancestors up to `top` (a frame smaller than its client, as when it is shaded, cuts it), and the SHAPE bounding region
    /// of any of them that has one (rounded corners and the like, through which a window below would show).
    fn visible_masks(&self, window: u32, top: u32) -> Result<Vec<Vec<Bounds>>, deskhand_core::ErrorCode> {
        use deskhand_core::ErrorCode;
        let lost = |_| ErrorCode::Unavailable;
        let shape = x11rb::connection::RequestConnection::extension_information(&self.conn, x11rb::protocol::shape::X11_EXTENSION_NAME).map_err(lost)?.is_some();
        let mut masks = vec![];
        let mut w = window;
        for _ in 0..32 {
            let g = self.conn.get_geometry(w).map_err(lost)?.reply().map_err(reply_code)?;
            let t = self.conn.translate_coordinates(w, self.root, 0, 0).map_err(lost)?.reply().map_err(reply_code)?;
            let (ox, oy) = (i32::from(t.dst_x), i32::from(t.dst_y));
            masks.push(vec![Bounds::new(ox, oy, i32::from(g.width), i32::from(g.height))]);
            if shape && self.conn.shape_query_extents(w).map_err(lost)?.reply().map_err(reply_code)?.bounding_shaped {
                let rects = self.conn.shape_get_rectangles(w, SK::BOUNDING).map_err(lost)?.reply().map_err(reply_code)?.rectangles;
                masks.push(rects.iter().map(|r| Bounds::new(ox + i32::from(r.x), oy + i32::from(r.y), i32::from(r.width), i32::from(r.height))).collect());
            }
            if w == top { return Ok(masks); }
            w = self.conn.query_tree(w).map_err(lost)?.reply().map_err(reply_code)?.parent;
        }
        Err(ErrorCode::NotFound) // `top` is not above it: the tree changed under us
    }

    /// The outer rectangles of every mapped window stacked above `top` (a child of the root), override-redirect ones (menus,
    /// tooltips, notifications) included: everything that can lie over the pictured window. `Ok(None)`: `top` is not there.
    /// Runs under the server grab, so it is bounded: more than `MAX_ABOVE` windows above (mapped or not) is refused
    /// (`Unsupported`) before any of them is asked about, and the questions are sent all at once and then answered.
    fn windows_above(&self, top: u32) -> Result<Option<Vec<Bounds>>, deskhand_core::ErrorCode> {
        use deskhand_core::ErrorCode;
        let kids = self.conn.query_tree(self.root).map_err(|_| ErrorCode::Unavailable)?.reply().map_err(|_| ErrorCode::Unavailable)?.children; // bottom to top
        let above = match children_above(&kids, top) {
            Ok(Some(a)) => a,
            Ok(None) => return Ok(None),
            Err(()) => { self.refuse(TOO_MANY_WINDOWS); return Err(ErrorCode::Unsupported); }
        };
        let attrs: Vec<_> = above.iter().map(|k| self.conn.get_window_attributes(*k)).collect::<Result<_, _>>().map_err(|_| ErrorCode::Unavailable)?;
        let mut mapped = vec![];
        for (k, c) in above.iter().zip(attrs) {
            match c.reply() {
                Ok(a) if a.map_state == MapState::VIEWABLE => mapped.push(*k),
                Ok(_) | Err(ReplyError::X11Error(_)) => {} // not on the screen, or gone
                Err(_) => return Err(ErrorCode::Unavailable),
            }
        }
        let geoms: Vec<_> = mapped.iter().map(|k| self.conn.get_geometry(*k)).collect::<Result<_, _>>().map_err(|_| ErrorCode::Unavailable)?;
        let mut out = vec![];
        for c in geoms {
            match c.reply() {
                Ok(g) => {
                    let border = i32::from(g.border_width) * 2;
                    out.push(Bounds::new(i32::from(g.x), i32::from(g.y), i32::from(g.width) + border, i32::from(g.height) + border));
                }
                Err(ReplyError::X11Error(_)) => {}
                Err(_) => return Err(ErrorCode::Unavailable),
            }
        }
        Ok(Some(out))
    }

    fn refuse(&self, why: &'static str) { *self.refusal.lock().unwrap_or_else(|p| p.into_inner()) = Some(why); }

    /// Why the last `capture` was refused, if it said (taken).
    pub fn take_refusal(&self) -> Option<&'static str> { self.refusal.lock().unwrap_or_else(|p| p.into_inner()).take() }

    /// Ask the window to paint itself again: `ClearArea` with exposures over the whole window, which for a window with no
    /// background (most toolkits' windows) changes nothing on the screen and sends the window an `Expose`, so pixels it had
    /// not painted yet (left from whatever was there before it was mapped or uncovered) are painted over by the app. No key,
    /// no pointer, no focus. The app paints when it gets round to it: see `XState::capture` for the wait.
    pub fn request_repaint(&self, window: u32) -> Result<(), ()> {
        self.conn.clear_area(true, window, 0, 0, 0, 0).map_err(|_| ())?;
        self.conn.flush().map_err(|_| ())
    }

    /// What is on the screen in `area` (root coordinates: the client area of `window`, as `client_windows` gives it), as
    /// BGRA rows from the top: `(bounds actually pictured, width, height, pixels)`. It reads the root window, because an X
    /// server without a compositing manager keeps no pixels for the covered part of a window, so the window alone cannot
    /// be read. What lies over it is therefore taken out: every window stacked above `window`'s frame (another app's, a
    /// menu, a dialog of its own) is painted black where it overlaps, as found under the same server grab as the read. Pixels the
    /// window has not painted yet are not detected: they are whatever the screen held there, possibly another app's (see
    /// `XState::capture` for the wait and repaint request that make that unlikely). Nothing is sent to any window and
    /// nothing changes on the screen. `Err(Unsupported)`: a pixel layout this does not read; `Err(NotFound)`: the window is gone or the area
    /// is off the screen; `Err(Conflict)`: the window is not mapped or its client area is not `area` (it moved);
    /// `Err(Unavailable)`: the connection failed. The server is grabbed for the checks and the read, so nothing on the screen
    /// changes in between.
    ///
    /// What lies BELOW the window does not show through: everything outside the window's and its frame's rectangles and
    /// SHAPE bounding regions is painted black too (a shaded window, rounded corners), and with a compositing manager that sets `_NET_WM_CM_Sn`
    /// running, where a translucent window would show what is beneath it, the read is refused (`Unsupported`); one that
    /// does not set it is not detected. Reading the window's own
    /// pixmap through the Composite extension would allow it there, and is not built.
    pub fn capture(&self, window: u32, area: Bounds) -> Result<(Bounds, u16, u16, Vec<u8>), deskhand_core::ErrorCode> {
        use deskhand_core::ErrorCode;
        let layout = self.layout().ok_or(ErrorCode::Unsupported)?;
        if !layout.is_bgrx() { self.refuse(PIXEL_LAYOUT); return Err(ErrorCode::Unsupported); }
        let screen = self.conn.setup().roots.get(self.screen).ok_or(ErrorCode::Unavailable)?;
        // Nothing on the screen may change between the checks and the read: the server is grabbed (other clients wait) for the
        // requests only, and let go on every path before any pixel is touched here.
        self.conn.grab_server().map_err(|_| ErrorCode::Unavailable)?;
        let r = self.capture_grabbed(window, area, screen.width_in_pixels, screen.height_in_pixels);
        let _ = self.conn.ungrab_server();
        let _ = self.conn.flush();
        let raw = r?;
        let (x, y, w, h) = raw.clip;
        let mut bgra = bgrx_to_bgra(raw.data, w, h).ok_or(ErrorCode::Unavailable)?;
        // another window over it, or anything outside the window's own region, is painted black (see `keep_mask`)
        let Some(keep) = keep_mask(raw.clip, &raw.above, &raw.masks) else { self.refuse(TOO_MANY_RECTS); return Err(ErrorCode::Unsupported) };
        for (px, k) in bgra.as_chunks_mut::<4>().0.iter_mut().zip(keep) { if !k { *px = [0, 0, 0, 0xff]; } }
        Ok((Bounds::new(i32::from(x), i32::from(y), i32::from(w), i32::from(h)), w, h, bgra))
    }

    fn capture_grabbed(&self, window: u32, area: Bounds, sw: u16, sh: u16) -> Result<Raw, deskhand_core::ErrorCode> {
        use deskhand_core::ErrorCode;
        // the window must be on the screen (mapped, its frame too) and where the caller saw it, before and after the read: a
        // window that was unmapped, moved or resized would make the rectangle someone else's pixels
        // A window that is gone is `NotFound` (the connection is fine and kept); one unmapped, moved or resized is `Conflict`.
        let here = || -> Result<(), ErrorCode> {
            match self.client_area(window).map_err(|_| ErrorCode::Unavailable)? {
                None => return Err(ErrorCode::NotFound),
                Some(a) if a != area => return Err(ErrorCode::Conflict),
                Some(_) => {}
            }
            if !self.viewable(window).map_err(|_| ErrorCode::Unavailable)? { return Err(ErrorCode::Conflict); }
            Ok(())
        };
        // under a compositing manager a translucent window shows what is below it, which nothing here can take out: refused
        // until the window's own pixmap is read through the Composite extension
        if self.compositing().map_err(|_| ErrorCode::Unavailable)? { self.refuse(COMPOSITING); return Err(ErrorCode::Unsupported); }
        here()?;
        let clip = clip_to_screen(area, sw, sh).ok_or(ErrorCode::NotFound)?;
        let top = self.top_level(window).map_err(|_| ErrorCode::Unavailable)?.ok_or(ErrorCode::NotFound)?;
        // The server is grabbed: no other client's request runs until the ungrab, so the stack, the window and its place read
        // here are the ones the pixels were read with, and one pass over the windows above is enough.
        let above = self.windows_above(top)?.ok_or(ErrorCode::NotFound)?;
        let (x, y, w, h) = clip;
        let reply = self.conn.get_image(ImageFormat::Z_PIXMAP, self.root, x, y, w, h, !0).map_err(|_| ErrorCode::Unavailable)?.reply().map_err(reply_code)?;
        let masks = self.visible_masks(window, top)?;
        Ok(Raw { clip, data: reply.data, above, masks })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_four_byte_little_endian_true_colour_layout_is_read() {
        let bgrx = PixelLayout { depth: 24, bits_per_pixel: 32, lsb_first: true, masks: (0xff0000, 0xff00, 0xff) };
        assert!(bgrx.is_bgrx());
        assert!(PixelLayout { depth: 32, ..bgrx }.is_bgrx());
        assert!(!PixelLayout { depth: 16, bits_per_pixel: 16, masks: (0xf800, 0x7e0, 0x1f), ..bgrx }.is_bgrx(), "a 16-bit display");
        assert!(!PixelLayout { lsb_first: false, ..bgrx }.is_bgrx(), "a big-endian server");
        assert!(!PixelLayout { masks: (0xff, 0xff00, 0xff0000), ..bgrx }.is_bgrx(), "red and blue the other way round");
        assert!(!PixelLayout { bits_per_pixel: 24, ..bgrx }.is_bgrx(), "three bytes a pixel");
    }

    #[test]
    fn an_area_is_cut_to_the_screen_and_one_off_it_is_none() {
        assert_eq!(clip_to_screen(Bounds::new(10, 20, 300, 200), 1280, 800), Some((10, 20, 300, 200)));
        assert_eq!(clip_to_screen(Bounds::new(-50, -10, 300, 200), 1280, 800), Some((0, 0, 250, 190)), "partly above and left of the screen");
        assert_eq!(clip_to_screen(Bounds::new(1200, 700, 300, 200), 1280, 800), Some((1200, 700, 80, 100)), "partly below and right of it");
        assert_eq!(clip_to_screen(Bounds::new(2000, 10, 300, 200), 1280, 800), None, "wholly off it");
        assert_eq!(clip_to_screen(Bounds::new(10, 10, 0, 200), 1280, 800), None, "no width");
        assert_eq!(clip_to_screen(Bounds::new(10, 10, -5, 200), 1280, 800), None, "a negative width");
    }

    #[test]
    fn windows_above_and_what_is_outside_the_windows_region_are_not_kept() {
        let clip = (10i16, 20i16, 4u16, 2u16); // a 4x2 picture at (10, 20)
        let at = |k: &[bool], x: usize, y: usize| k[y * 4 + x];
        // a window over the right two columns (and far past the picture)
        let k = keep_mask(clip, &[Bounds::new(12, 0, 1000, 1000)], &[]).unwrap();
        assert_eq!(k, vec![true, true, false, false, true, true, false, false]);
        // the frame is the left three columns, a shape keeps only the top row; a mask that holds everything changes nothing
        let k = keep_mask(clip, &[], &[vec![Bounds::new(10, 20, 3, 2)], vec![Bounds::new(0, 0, 13, 21)], vec![Bounds::new(0, 0, 100, 100)]]).unwrap();
        assert_eq!((at(&k, 0, 0), at(&k, 2, 0), at(&k, 3, 0), at(&k, 0, 1)), (true, true, false, false));
        // a mask of two rectangles is their union; overlapping rectangles count once
        let k = keep_mask(clip, &[], &[vec![Bounds::new(10, 20, 2, 2), Bounds::new(11, 20, 3, 1)]]).unwrap();
        assert_eq!(k, vec![true, true, true, true, true, true, false, false]);
        // a window above with no size, or wholly elsewhere, covers nothing
        assert!(keep_mask(clip, &[Bounds::new(11, 20, 0, 5), Bounds::new(900, 900, 5, 5)], &[]).unwrap().iter().all(|k| *k));
        // too many rectangles: refused, not processed
        assert!(keep_mask(clip, &vec![Bounds::new(0, 0, 1, 1); MAX_RECTS + 1], &[]).is_none());
        assert!(keep_mask(clip, &[], &[vec![Bounds::new(0, 0, 1, 1); MAX_RECTS + 1]]).is_none());
    }

    #[test]
    fn too_many_windows_above_are_refused_before_any_is_asked_about() {
        let kids: Vec<u32> = (1..=10).collect();
        assert_eq!(children_above(&kids, 7), Ok(Some(&kids[7..])));
        assert_eq!(children_above(&kids, 10), Ok(Some(&kids[10..])), "the top one has none above");
        assert_eq!(children_above(&kids, 99), Ok(None), "not a child of the root");
        let many: Vec<u32> = (0..=(MAX_ABOVE as u32 + 1)).collect();
        assert_eq!(children_above(&many, 0), Err(()), "{} above", MAX_ABOVE + 1);
        assert_eq!(children_above(&many, 1).map(|a| a.map(<[u32]>::len)), Ok(Some(MAX_ABOVE)), "exactly the cap is asked about");
    }

    #[test]
    fn a_server_without_x_resource_does_not_know_the_owner_and_keeps_the_connection() {
        use x11rb::errors::ConnectionError;
        assert_eq!(unsent_lookup(&ConnectionError::UnsupportedExtension), Ok(None), "no X-Resource: not known, connection kept");
        assert_eq!(unsent_lookup(&ConnectionError::UnknownError), Err(()), "a broken connection is still dropped");
    }

    #[test]
    fn a_window_that_went_away_is_not_found_and_a_broken_connection_is_unavailable() {
        use deskhand_core::ErrorCode;
        use x11rb::errors::ConnectionError;
        let bad_window = x11rb::x11_utils::X11Error {
            error_kind: x11rb::protocol::ErrorKind::Window, error_code: 3, sequence: 0, bad_value: 0x123,
            minor_opcode: 0, major_opcode: 14, extension_name: None, request_name: Some("GetGeometry"),
        };
        assert_eq!(reply_code(ReplyError::X11Error(bad_window)), ErrorCode::NotFound, "BadWindow: gone, connection kept");
        assert_eq!(reply_code(ReplyError::ConnectionError(ConnectionError::UnknownError)), ErrorCode::Unavailable);
    }

    #[test]
    fn a_window_belongs_to_the_process_the_server_knows_not_the_one_it_names() {
        assert_eq!(owner_pid(true, Some(7), Some(9)), Some(7), "a window claiming another app's pid");
        assert_eq!(owner_pid(true, None, Some(9)), None, "the server has X-Resource but cannot tell: no process, not the window's word");
        assert_eq!(owner_pid(true, Some(7), None), Some(7));
        assert_eq!(owner_pid(false, None, Some(9)), Some(9), "no X-Resource: the window's own word");
        assert_eq!(owner_pid(false, Some(7), Some(9)), Some(9));
        assert_eq!(owner_pid(false, None, None), None);
    }

    #[test]
    fn every_pixel_comes_out_opaque_and_a_short_answer_is_refused() {
        assert_eq!(bgrx_to_bgra(vec![1, 2, 3, 0, 4, 5, 6, 7], 2, 1), Some(vec![1, 2, 3, 255, 4, 5, 6, 255]));
        assert_eq!(bgrx_to_bgra(vec![1, 2, 3, 0], 2, 1), None);
    }
}
