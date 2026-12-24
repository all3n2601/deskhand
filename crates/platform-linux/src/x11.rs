//! The X11 side of the focus watch (R5.2): which window the window manager calls active, how long the person
//! has been away, and a request to make a window active. A pure-Rust X connection (`x11rb`), so there is no
//! `xdotool` process per read: a read is one round trip on a Unix socket.
//!
//! Only on an X11 session. Wayland has no equivalent: a client cannot ask which window is in front and cannot
//! take the front, so none of this is attempted there (see `docs/focus.md`).
use x11rb::connection::Connection;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::shape::{ConnectionExt as _, SK};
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
}

impl X11 {
    /// Connect to the display named by `DISPLAY`. `None` when there is none to reach.
    pub fn connect() -> Option<Self> {
        let (conn, screen) = RustConnection::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        let active_atom = conn.intern_atom(false, b"_NET_ACTIVE_WINDOW").ok()?.reply().ok()?.atom;
        Some(Self { conn, root, screen, active_atom })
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

/// Rectangles (root coordinates) of `area` that other windows cover, as `(x, y, w, h)` relative to `area`'s corner: what
/// `blank` paints over. `above` are the outer rectangles of the windows stacked above the pictured one.
pub(crate) fn covered(area: (i16, i16, u16, u16), above: &[Bounds]) -> Vec<(u32, u32, u32, u32)> {
    let (ax, ay, aw, ah) = (i64::from(area.0), i64::from(area.1), i64::from(area.2), i64::from(area.3));
    above.iter().filter_map(|b| {
        let x0 = i64::from(b.x).max(ax);
        let y0 = i64::from(b.y).max(ay);
        let x1 = (i64::from(b.x) + i64::from(b.w.max(0))).min(ax + aw);
        let y1 = (i64::from(b.y) + i64::from(b.h.max(0))).min(ay + ah);
        (x1 > x0 && y1 > y0).then(|| ((x0 - ax) as u32, (y0 - ay) as u32, (x1 - x0) as u32, (y1 - y0) as u32))
    }).collect()
}

/// Paint the rectangles opaque black in a `w`-pixel-wide BGRA picture, so another window's pixels never leave `capture`.
pub(crate) fn blank(bgra: &mut [u8], w: u32, rects: &[(u32, u32, u32, u32)]) {
    let w = w as usize;
    for &(x, y, rw, rh) in rects {
        for row in y as usize..(y + rh) as usize {
            let (a, b) = ((row * w + x as usize) * 4, (row * w + (x + rw) as usize) * 4);
            if b > bgra.len() { break; }
            for px in bgra[a..b].as_chunks_mut::<4>().0 { *px = [0, 0, 0, 0xff]; }
        }
    }
}

/// Paint black every pixel of a `clip`-sized BGRA picture (root coordinates `clip`) that is outside any of `masks`: each mask
/// is a union of rectangles (root coordinates) and a pixel is kept only if every mask holds it. A mask that holds the whole
/// picture costs nothing.
pub(crate) fn blank_outside(bgra: &mut [u8], clip: (i16, i16, u16, u16), masks: &[Vec<Bounds>]) {
    let (cx, cy, cw, ch) = (i32::from(clip.0), i32::from(clip.1), i32::from(clip.2), i32::from(clip.3));
    let holds = |r: &Bounds, x: i32, y: i32| x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h;
    let whole = |m: &Vec<Bounds>| m.iter().any(|r| r.x <= cx && r.y <= cy && r.x + r.w >= cx + cw && r.y + r.h >= cy + ch);
    let masks: Vec<&Vec<Bounds>> = masks.iter().filter(|m| !whole(m)).collect();
    if masks.is_empty() { return; }
    for py in 0..ch {
        for px in 0..cw {
            let (x, y) = (cx + px, cy + py);
            if masks.iter().all(|m| m.iter().any(|r| holds(r, x, y))) { continue; }
            let i = ((py * cw + px) * 4) as usize;
            if let Some(p) = bgra.get_mut(i..i + 4) { p.copy_from_slice(&[0, 0, 0, 0xff]); }
        }
    }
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

    /// What of the screen `window` really shows, as masks for `blank_outside`: the rectangle of the window and of each of its
    /// ancestors up to `top` (a frame smaller than its client, as when it is shaded, cuts it), and the SHAPE bounding region
    /// of any of them that has one (rounded corners and the like, through which a window below would show).
    fn visible_masks(&self, window: u32, top: u32) -> Result<Vec<Vec<Bounds>>, ()> {
        let shape = x11rb::connection::RequestConnection::extension_information(&self.conn, x11rb::protocol::shape::X11_EXTENSION_NAME).map_err(|_| ())?.is_some();
        let mut masks = vec![];
        let mut w = window;
        for _ in 0..32 {
            let g = self.conn.get_geometry(w).map_err(|_| ())?.reply().map_err(|_| ())?;
            let t = self.conn.translate_coordinates(w, self.root, 0, 0).map_err(|_| ())?.reply().map_err(|_| ())?;
            let (ox, oy) = (i32::from(t.dst_x), i32::from(t.dst_y));
            masks.push(vec![Bounds::new(ox, oy, i32::from(g.width), i32::from(g.height))]);
            if shape && self.conn.shape_query_extents(w).map_err(|_| ())?.reply().map_err(|_| ())?.bounding_shaped {
                let rects = self.conn.shape_get_rectangles(w, SK::BOUNDING).map_err(|_| ())?.reply().map_err(|_| ())?.rectangles;
                masks.push(rects.iter().map(|r| Bounds::new(ox + i32::from(r.x), oy + i32::from(r.y), i32::from(r.width), i32::from(r.height))).collect());
            }
            if w == top { return Ok(masks); }
            w = self.conn.query_tree(w).map_err(|_| ())?.reply().map_err(|_| ())?.parent;
        }
        Err(())
    }

    /// The outer rectangles of every mapped window stacked above `top` (a child of the root), override-redirect ones (menus,
    /// tooltips, notifications) included: everything that can lie over the pictured window. `None`: `top` is not there.
    fn windows_above(&self, top: u32) -> Result<Option<Vec<Bounds>>, ()> {
        let kids = self.conn.query_tree(self.root).map_err(|_| ())?.reply().map_err(|_| ())?.children; // bottom to top
        let Some(at) = kids.iter().position(|k| *k == top) else { return Ok(None) };
        let mut out = vec![];
        for &k in &kids[at + 1..] {
            if !self.viewable(k)? { continue; }
            let g = match self.conn.get_geometry(k).map_err(|_| ())?.reply() { Ok(g) => g, Err(ReplyError::X11Error(_)) => continue, Err(_) => return Err(()) };
            let border = i32::from(g.border_width) * 2;
            out.push(Bounds::new(i32::from(g.x), i32::from(g.y), i32::from(g.width) + border, i32::from(g.height) + border));
        }
        Ok(Some(out))
    }

    /// What is on the screen in `area` (root coordinates: the client area of `window`, as `client_windows` gives it), as
    /// BGRA rows from the top: `(bounds actually pictured, width, height, pixels)`. It reads the root window, because an X
    /// server without a compositing manager keeps no pixels for the covered part of a window, so the window alone cannot
    /// be read. What lies over it is therefore taken out: every window stacked above `window`'s frame (another app's, a
    /// menu, a dialog of its own) is painted black where it overlaps, as found before and again after the read, so the
    /// picture never carries pixels of a window the policy did not judge. Nothing is sent to any window and nothing changes
    /// on the screen. `Err(Unsupported)`: a pixel layout this does not read; `Err(NotFound)`: the window is gone or the area
    /// is off the screen; `Err(Conflict)`: the window is not mapped or its client area is not `area` (it moved);
    /// `Err(Unavailable)`: the connection failed. The server is grabbed for the checks and the read, so nothing on the screen
    /// changes in between.
    ///
    /// What lies BELOW the window cannot show: everything outside the window's and its frame's rectangles and SHAPE bounding
    /// regions is painted black too (a shaded window, rounded corners), and with a compositing manager running, where a
    /// translucent window would show what is beneath it, the read is refused (`Unsupported`). Reading the window's own
    /// pixmap through the Composite extension would allow it there, and is not built.
    pub fn capture(&self, window: u32, area: Bounds) -> Result<(Bounds, u16, u16, Vec<u8>), deskhand_core::ErrorCode> {
        use deskhand_core::ErrorCode;
        let layout = self.layout().ok_or(ErrorCode::Unsupported)?;
        if !layout.is_bgrx() { return Err(ErrorCode::Unsupported); }
        let screen = self.conn.setup().roots.get(self.screen).ok_or(ErrorCode::Unavailable)?;
        // Nothing on the screen may change between the checks and the read: the server is grabbed (other clients wait, for one
        // image) and let go on every path.
        self.conn.grab_server().map_err(|_| ErrorCode::Unavailable)?;
        let r = self.capture_grabbed(window, area, screen.width_in_pixels, screen.height_in_pixels);
        let _ = self.conn.ungrab_server();
        let _ = self.conn.flush();
        r
    }

    fn capture_grabbed(&self, window: u32, area: Bounds, sw: u16, sh: u16) -> Result<(Bounds, u16, u16, Vec<u8>), deskhand_core::ErrorCode> {
        use deskhand_core::ErrorCode;
        // the window must be on the screen (mapped, its frame too) and where the caller saw it, before and after the read: a
        // window that was unmapped, moved or resized would make the rectangle someone else's pixels
        let here = || -> Result<(), ErrorCode> {
            if !self.viewable(window).map_err(|_| ErrorCode::Unavailable)? { return Err(ErrorCode::Conflict); }
            if self.client_area(window).map_err(|_| ErrorCode::Unavailable)? != Some(area) { return Err(ErrorCode::Conflict); }
            Ok(())
        };
        // under a compositing manager a translucent window shows what is below it, which nothing here can take out: refused
        // until the window's own pixmap is read through the Composite extension
        if self.compositing().map_err(|_| ErrorCode::Unavailable)? { return Err(ErrorCode::Unsupported); }
        here()?;
        let clip = clip_to_screen(area, sw, sh).ok_or(ErrorCode::NotFound)?;
        let top = self.top_level(window).map_err(|_| ErrorCode::Unavailable)?.ok_or(ErrorCode::NotFound)?;
        let before = self.windows_above(top).map_err(|_| ErrorCode::Unavailable)?.ok_or(ErrorCode::NotFound)?;
        let (x, y, w, h) = clip;
        let reply = self.conn.get_image(ImageFormat::Z_PIXMAP, self.root, x, y, w, h, !0).map_err(|_| ErrorCode::Unavailable)?.reply().map_err(|_| ErrorCode::Unavailable)?;
        // what came over the window while it was read is taken out too; a window that went away cannot be told apart
        let after = self.windows_above(top).map_err(|_| ErrorCode::Unavailable)?.ok_or(ErrorCode::NotFound)?;
        here()?;
        let mut bgra = bgrx_to_bgra(reply.data, w, h).ok_or(ErrorCode::Unavailable)?;
        let mut over = covered(clip, &before);
        over.extend(covered(clip, &after));
        blank(&mut bgra, u32::from(w), &over);
        let masks = self.visible_masks(window, top).map_err(|_| ErrorCode::Unavailable)?;
        blank_outside(&mut bgra, clip, &masks);
        Ok((Bounds::new(i32::from(x), i32::from(y), i32::from(w), i32::from(h)), w, h, bgra))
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
    fn what_lies_over_the_window_is_cut_to_the_picture_and_painted_black() {
        let area = (100i16, 50i16, 200u16, 100u16);
        // one window over the right half and below the picture, one wholly elsewhere, one with no size
        let above = [Bounds::new(250, 120, 300, 300), Bounds::new(900, 900, 10, 10), Bounds::new(120, 60, 0, 40)];
        assert_eq!(covered(area, &above), vec![(150, 70, 50, 30)]);
        assert_eq!(covered(area, &[Bounds::new(0, 0, 1000, 1000)]), vec![(0, 0, 200, 100)], "covered all over");
        let mut px = vec![9u8; 3 * 2 * 4];
        blank(&mut px, 3, &[(1, 0, 2, 1)]);
        assert_eq!(px, [[9, 9, 9, 9], [0, 0, 0, 255], [0, 0, 0, 255], [9, 9, 9, 9], [9, 9, 9, 9], [9, 9, 9, 9]].concat());
    }

    #[test]
    fn what_is_outside_the_windows_own_region_is_painted_black() {
        let px = |b: &[u8], x: usize, y: usize| b[(y * 4 + x) * 4];
        // a 4x2 picture at (10, 20); the frame is the left three columns, and a shape keeps only the top row of those
        let mut b = vec![9u8; 4 * 2 * 4];
        blank_outside(&mut b, (10, 20, 4, 2), &[vec![Bounds::new(10, 20, 3, 2)], vec![Bounds::new(0, 0, 13, 21)], vec![Bounds::new(0, 0, 100, 100)]]);
        assert_eq!((px(&b, 0, 0), px(&b, 2, 0), px(&b, 3, 0)), (9, 9, 0), "outside the frame");
        assert_eq!((px(&b, 0, 1), px(&b, 2, 1)), (0, 0), "outside the shape");
        // masks that hold the whole picture change nothing
        let mut b = vec![9u8; 4 * 2 * 4];
        blank_outside(&mut b, (10, 20, 4, 2), &[vec![Bounds::new(0, 0, 100, 100)], vec![Bounds::new(5, 5, 2, 2), Bounds::new(10, 20, 4, 2)]]);
        assert!(b.iter().all(|v| *v == 9));
    }

    #[test]
    fn every_pixel_comes_out_opaque_and_a_short_answer_is_refused() {
        assert_eq!(bgrx_to_bgra(vec![1, 2, 3, 0, 4, 5, 6, 7], 2, 1), Some(vec![1, 2, 3, 255, 4, 5, 6, 255]));
        assert_eq!(bgrx_to_bgra(vec![1, 2, 3, 0], 2, 1), None);
    }
}
