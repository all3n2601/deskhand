//! Pictures of a window on Linux X11 (R2.5) and the OCR that reads them (R2.6).
//!
//! The window is one of the app's windows as the window manager lists them (`_NET_CLIENT_LIST`, the same list as
//! `list_windows`, R3.6): the active one, else the top one of the app's, else the first that is on the screen. Its client
//! area is read from the screen with the X server's `GetImage` on the root window (`A11y::x_capture`): an X server without a
//! compositing manager keeps no pixels for the covered part of a window, so the window alone cannot be read (macOS pictures
//! the window on its own). Whatever is stacked above the window (another app's window, a menu, a dialog) is painted black
//! in the picture, and so is whatever lies outside the window's own frame and SHAPE region. With a compositing manager that
//! sets `_NET_WM_CM_Sn` the read is refused (translucency). Limit: pixels the window has not painted yet (just after it was
//! mapped, or after a window over it went away) are whatever was on the screen before, possibly another app's; the bus waits
//! for a new window and asks for a repaint first (`XState::capture`), which makes that unlikely, not impossible. Nothing is
//! sent to the window but that repaint request (`ClearArea` with exposures; a window with a background of its own, such as xterm
//! or Tk, visibly clears and redraws): no key, no pointer, no raise. On X11 a pixel is a point, so `scale` is 1 unless the picture was shrunk to `max_side`.
//!
//! Wayland has no such read (a client cannot see other clients' pixels without asking the person through a portal), so
//! both tools say `unsupported` there, with the reason.
use crate::input::Session;
use crate::model::{A11y, AtspiPlatform, XWindow};
use deskhand_core::ocr::shot::{Failure, Shot, ShotOcr, WindowPicture};
use deskhand_core::ocr::WindowRect;
use deskhand_core::{ErrorCode, Image};
use std::sync::Arc;

/// Why there is no picture on a Wayland session.
pub const WAYLAND_NO_PICTURE: &str = "a Wayland session does not let a program take a picture of another program's window (only the desktop's own screenshot portal can, after asking the person), so there is no picture of a window to read text from; run the app in an X11 session (Xwayland, or a virtual display such as the deskhand sandbox)";

/// The window a picture is taken of: the active one, else the top one of the app's, else the first on the screen with a place.
pub(crate) fn pick_window(windows: &[XWindow]) -> Option<&XWindow> {
    let placed = |w: &&XWindow| !w.minimized && w.bounds.is_some_and(|b| b.w > 0 && b.h > 0);
    windows.iter().filter(placed).find(|w| w.active)
        .or_else(|| windows.iter().filter(placed).find(|w| w.on_top))
        .or_else(|| windows.iter().find(placed))
}

/// The size a `w` x `h` picture comes out at with its longer side at most `max_side`, proportions kept.
pub(crate) fn fit(w: u32, h: u32, max_side: u32) -> (u32, u32) {
    let long = w.max(h);
    if long <= max_side || long == 0 { return (w, h); }
    let k = f64::from(max_side) / f64::from(long);
    (((f64::from(w) * k).round() as u32).clamp(1, max_side), ((f64::from(h) * k).round() as u32).clamp(1, max_side))
}

/// A BGRA picture shrunk to `ow` x `oh` by averaging the pixels each output pixel covers (a box filter: text stays legible,
/// which nearest-neighbour sampling does not keep).
pub(crate) fn shrink(bgra: &[u8], w: u32, h: u32, ow: u32, oh: u32) -> Vec<u8> {
    if (ow, oh) == (w, h) { return bgra.to_vec(); }
    let (w, h, ow, oh) = (w as usize, h as usize, ow as usize, oh as usize);
    let mut out = Vec::with_capacity(ow * oh * 4);
    for oy in 0..oh {
        let (y0, y1) = (oy * h / oh, ((oy + 1) * h / oh).max(oy * h / oh + 1).min(h));
        for ox in 0..ow {
            let (x0, x1) = (ox * w / ow, ((ox + 1) * w / ow).max(ox * w / ow + 1).min(w));
            let mut sum = [0u64; 4];
            for y in y0..y1 {
                for px in bgra[(y * w + x0) * 4..(y * w + x1) * 4].as_chunks::<4>().0 {
                    for (s, v) in sum.iter_mut().zip(px) { *s += u64::from(*v); }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            out.extend(sum.map(|s| ((s + n / 2) / n) as u8));
        }
    }
    out
}

impl<B: A11y + 'static> AtspiPlatform<B> {
    /// The app's window and its pixels: `(title, picture)`.
    fn window_picture(&self, app: &str) -> Result<(String, crate::model::Picture), ErrorCode> {
        if self.a11y.session() != Session::X11 { return Err(ErrorCode::Unsupported); }
        let windows = self.a11y.x_windows(self.window_pid(app)?)?;
        // an app with windows, none of them on the screen (all minimized): nothing to picture now
        let w = pick_window(&windows).ok_or(ErrorCode::Unavailable)?;
        let area = w.bounds.ok_or(ErrorCode::Unavailable)?;
        Ok((w.title.clone(), self.a11y.x_capture(w.id, area)?))
    }

    /// `screenshot` (R2.5): the app's window as a PNG, its longer side at most `max_side` (see `deskhand_core::zoom::max_side`).
    pub(crate) fn screenshot(&self, app: &str, max_side: Option<u32>) -> Result<Image, ErrorCode> {
        let (title, p) = self.window_picture(app)?;
        let (ow, oh) = fit(p.width, p.height, deskhand_core::zoom::max_side(max_side));
        let shot = Shot::new(rect(&p.bounds), ow, oh, shrink(&p.bgra, p.width, p.height, ow, oh))?;
        Ok(Image {
            width_px: ow, height_px: oh, origin_x: f64::from(p.bounds.x), origin_y: f64::from(p.bounds.y),
            width_pt: f64::from(p.bounds.w), height_pt: f64::from(p.bounds.h), scale: f64::from(ow) / f64::from(p.bounds.w.max(1)),
            title, png_b64: deskhand_core::base64(&shot.to_png()),
        })
    }

    /// The reader `ocr` uses: the transport's recogniser over a picture of the app's window, full size.
    pub(crate) fn ocr_provider(&self) -> Option<Box<dyn deskhand_core::PixelProvider>> {
        let recognizer = self.a11y.ocr_recognizer()?;
        Some(Box::new(ShotOcr::new(Arc::new(AppWindow(self.handle())), recognizer)))
    }
}

fn rect(b: &deskhand_core::Bounds) -> WindowRect { WindowRect { x: f64::from(b.x), y: f64::from(b.y), w: f64::from(b.w), h: f64::from(b.h) } }

/// `WindowPicture` over the platform: the picture `screenshot` takes, unshrunk.
struct AppWindow<B: A11y>(AtspiPlatform<B>);

impl<B: A11y + 'static> WindowPicture for AppWindow<B> {
    fn capture(&self, app: &str) -> Result<Shot, Failure> {
        match self.0.window_picture(app) {
            Ok((_, p)) => Shot::new(rect(&p.bounds), p.width, p.height, p.bgra).map_err(Failure::from),
            Err(ErrorCode::Unsupported) if self.0.a11y.session() != Session::X11 => Err(Failure::new(ErrorCode::Unsupported, WAYLAND_NO_PICTURE)),
            Err(ErrorCode::Unavailable) => Err(Failure::new(ErrorCode::Unavailable, "the app has no window on the screen to take a picture of (minimized, or not mapped yet)")),
            Err(ErrorCode::NotFound) => Err(Failure::new(ErrorCode::NotFound, "the window went away while its picture was taken; read the app again")),
            Err(ErrorCode::Conflict) => Err(Failure::new(ErrorCode::Conflict, "the window moved or changed size while its picture was taken; try again")),
            // the X11 refusals say why (a compositing manager, the pixel layout, too many windows above or rectangles)
            Err(ErrorCode::Unsupported) => Err(self.0.a11y.capture_detail().map_or(ErrorCode::Unsupported.into(), |d| Failure::new(ErrorCode::Unsupported, d))),
            Err(c) => Err(c.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::Bounds;

    fn win(id: u32, active: bool, on_top: bool, minimized: bool, bounds: Option<Bounds>) -> XWindow {
        XWindow { id, title: format!("w{id}"), bounds, minimized, fullscreen: false, active, on_top }
    }

    #[test]
    fn the_active_window_is_pictured_then_the_top_one_then_any_on_the_screen() {
        let b = Some(Bounds::new(0, 0, 100, 100));
        let ws = [win(1, false, false, false, b), win(2, false, true, false, b), win(3, true, false, false, b)];
        assert_eq!(pick_window(&ws).unwrap().id, 3);
        assert_eq!(pick_window(&ws[..2]).unwrap().id, 2);
        assert_eq!(pick_window(&ws[..1]).unwrap().id, 1);
        // a minimized window, or one with no place, is never pictured, even when it is the active or top one
        let ws = [win(4, true, true, true, None), win(5, false, false, false, Some(Bounds::new(0, 0, 0, 10))), win(6, false, false, false, b)];
        assert_eq!(pick_window(&ws).unwrap().id, 6);
        assert!(pick_window(&ws[..2]).is_none());
        assert!(pick_window(&[]).is_none());
    }

    #[test]
    fn a_picture_is_shrunk_to_its_longer_side_with_its_proportions() {
        assert_eq!(fit(400, 300, 1568), (400, 300), "small enough already");
        assert_eq!(fit(3200, 1600, 1568), (1568, 784));
        assert_eq!(fit(1000, 3000, 300), (100, 300));
        assert_eq!(fit(5000, 1, 64), (64, 1), "never a side of nothing");
        for (w, h, m) in [(3200u32, 1600u32, 1568u32), (1000, 3000, 300), (1919, 1081, 1568)] {
            let (ow, oh) = fit(w, h, m);
            assert!(deskhand_core::zoom::is_shrink_of(w, h, ow, oh, m), "{w}x{h} to {m}: {ow}x{oh}");
        }
    }

    #[test]
    fn shrinking_averages_the_pixels_it_covers() {
        // 2x2 to 1x1: the mean of the four pixels
        let px = [[0u8, 0, 0, 255], [100, 100, 100, 255], [200, 200, 200, 255], [100, 100, 100, 255]].concat();
        assert_eq!(shrink(&px, 2, 2, 1, 1), vec![100, 100, 100, 255]);
        // the same size: unchanged
        assert_eq!(shrink(&px, 2, 2, 2, 2), px);
        // 3x1 to 2x1: every output pixel covers at least one input pixel, and the length is right
        let row = [[10u8, 20, 30, 255], [40, 50, 60, 255], [70, 80, 90, 255]].concat();
        let out = shrink(&row, 3, 1, 2, 1);
        assert_eq!(out.len(), 2 * 4);
        assert_eq!(&out[..4], &[10, 20, 30, 255]);
    }
}
