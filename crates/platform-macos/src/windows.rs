//! Window management through accessibility (R3.6): the windows an app lists under its root, and one write at a
//! time to one of them. No private API and no pointer or key events: `AXRaise`, `AXPosition`, `AXSize`,
//! `AXMinimized`, `AXFullScreen` and a press of the window's own `AXCloseButton`. The sequence around the
//! writes (wait for the person, check which window, read back, compare) is `deskhand_core::apply_window`, shared
//! with the fake backend and tested there; this file only reads and writes attributes.
//!
//! Limits, from how accessibility works: only windows on the current Space are listed, and a window id is its
//! position under the app root (so closing a window renumbers the others; the engine tells windows apart by
//! title before acting). Not run against a real app by the author: see the manual checklist in the PR.
use super::{ax, resolve, yield_to_human};
use core_foundation::base::CFType;
use deskhand_core::{apply_window, child_id, parse_path, Bounds, ErrorCode, Outcome, WindowInfo, WindowOp, WindowSystem};

struct Mac<'a> { app: &'a str }

fn label_of(el: &CFType) -> Option<String> {
    ["AXTitle", "AXDescription"].into_iter().filter_map(|n| ax::string_attr(el, n)).find(|t| !t.is_empty())
}

impl Mac<'_> {
    fn root(&self) -> Result<CFType, ErrorCode> { resolve(self.app, &[]) }

    /// The window at `id`: refuses anything that is not a window, so a window write can never be a press on
    /// some other element.
    fn window(&self, id: &str) -> Result<CFType, ErrorCode> {
        let path = parse_path(id).filter(|p| p.len() == 1).ok_or(ErrorCode::InvalidInput)?;
        let el = resolve(self.app, &path)?;
        if ax::string_attr(&el, "AXRole").as_deref() != Some("AXWindow") { return Err(ErrorCode::InvalidInput); }
        Ok(el)
    }
}

impl WindowSystem for Mac<'_> {
    fn windows(&self) -> Result<Vec<WindowInfo>, ErrorCode> {
        let root = self.root()?;
        let hidden = ax::bool_attr(&root, "AXHidden").unwrap_or(false);
        let focused = ax::attr(&root, "AXFocusedWindow");
        let mut out = vec![];
        for (i, el) in ax::children(&root).into_iter().enumerate() {
            if ax::string_attr(&el, "AXRole").as_deref() != Some("AXWindow") { continue; }
            let minimized = ax::bool_attr(&el, "AXMinimized").unwrap_or(false);
            let mut w = WindowInfo::new(child_id("", i), ax::string_attr(&el, "AXTitle").unwrap_or_default());
            w.bounds = ax::frame_of(&el).map(|(x, y, ww, h)| Bounds::new(x.round() as i32, y.round() as i32, ww.round() as i32, h.round() as i32));
            w.minimized = minimized;
            w.fullscreen = ax::bool_attr(&el, "AXFullScreen").unwrap_or(false);
            w.main = ax::bool_attr(&el, "AXMain").unwrap_or(false);
            w.focused = focused.as_ref().is_some_and(|f| *f == el);
            w.on_screen = !minimized && !hidden;
            w.close_label = ax::attr(&el, "AXCloseButton").and_then(|b| label_of(&b));
            out.push(w);
        }
        Ok(out)
    }

    fn write(&self, id: &str, op: &WindowOp) -> Result<(), ErrorCode> {
        let el = self.window(id)?;
        let ok = match *op {
            WindowOp::Raise => ax::perform(&el, "AXRaise"),
            WindowOp::Move { x, y } => ax::set_pair(&el, "AXPosition", 1, f64::from(x), f64::from(y)),
            WindowOp::Resize { w, h } => ax::set_pair(&el, "AXSize", 2, f64::from(w), f64::from(h)),
            WindowOp::Minimize => ax::set_bool(&el, "AXMinimized", true),
            WindowOp::Restore => ax::set_bool(&el, "AXMinimized", false),
            WindowOp::Fullscreen => ax::set_bool(&el, "AXFullScreen", true),
            WindowOp::ExitFullscreen => ax::set_bool(&el, "AXFullScreen", false),
            WindowOp::Close => {
                // the window's own close button, pressed through accessibility: never a key
                let button = ax::attr(&el, "AXCloseButton").ok_or(ErrorCode::Unsupported)?;
                if ax::bool_attr(&button, "AXEnabled") == Some(false) { return Err(ErrorCode::Conflict); }
                ax::press(&button)
            }
        };
        if ok { Ok(()) } else { Err(ErrorCode::Unsupported) }
    }

    fn pause(&self, ms: u64) { std::thread::sleep(std::time::Duration::from_millis(ms)); }
}

/// The windows of `app`.
pub fn list(app: &str) -> Result<Vec<WindowInfo>, ErrorCode> { Mac { app }.windows() }

/// One window operation, with the person's keyboard and mouse given priority (every operation changes what
/// is on their screen).
pub fn act(app: &str, id: &str, title: Option<&str>, op: &WindowOp) -> Result<Outcome, ErrorCode> {
    apply_window(&Mac { app }, id, title, op, yield_to_human)
}
