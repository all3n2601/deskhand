//! `zoom`: a rectangle of one app's main window, at the window's own pixel resolution (R2.5).
//!
//! The rectangle is in the window's points, measured from the window's top-left corner: the same unit a
//! `screenshot` reports (its picture is `scale` pixels per point, so a pixel `(px, py)` of a screenshot is the
//! window point `(px / scale, py / scale)`). Everything here is arithmetic and checks; the platform only
//! photographs the window and cuts the picture. Nothing outside the window can be asked for, because the
//! picture is of the window alone (never the display), and a rectangle that does not lie inside it is refused
//! before anything is captured or after the window's size is known, never clamped into something else.
use serde::{Deserialize, Serialize};

/// The longest side of a rectangle, in points. A window is never larger than the screens it spans, and a
/// bigger ask is a mistake (or an attempt to make the platform allocate).
pub const MAX_SIDE_PT: f64 = 4096.0;
/// The shortest side, in points: below this a picture shows no more than a few pixels.
pub const MIN_SIDE_PT: f64 = 4.0;
/// How far a corner may be from the window's origin, in points (a bound on the numbers, not on the window).
pub const MAX_COORD_PT: f64 = 100_000.0;
/// A `screenshot` reports a window's size rounded to whole points, so a rectangle that is the whole window as
/// reported may overshoot the real size by up to half a point. That much is accepted (and cut to the picture);
/// anything more is outside the window.
pub const EDGE_SLACK_PT: f64 = 0.5;
/// The default and the largest value of `max_side`, in pixels.
pub const DEFAULT_MAX_SIDE_PX: u32 = 1568;
pub const MAX_SIDE_PX: u32 = 4096;
pub const MIN_SIDE_PX: u32 = 64;

/// A rectangle in window points, origin at the window's top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ZoomRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Where a rectangle falls in a picture of the window: whole pixels (the picture is cut on pixel edges, so the
/// rectangle is widened outwards to them), and the same area in points, which is what the result reports.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crop {
    pub px: u32,
    pub py: u32,
    pub pw: u32,
    pub ph: u32,
    /// The window point of the cut's top-left corner, and its size in points: `px / sx`, `pw / sx`.
    pub x_pt: f64,
    pub y_pt: f64,
    pub w_pt: f64,
    pub h_pt: f64,
}

impl ZoomRect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    /// What can be said about the numbers alone, before any window is known: finite, a corner that is not
    /// outside the window's top-left, and a size between `MIN_SIDE_PT` and `MAX_SIDE_PT`.
    pub fn validate(&self) -> Result<(), String> {
        let named = [("x", self.x), ("y", self.y), ("w", self.w), ("h", self.h)];
        if let Some((n, _)) = named.iter().find(|(_, v)| !v.is_finite()) {
            return Err(format!("`{n}` is not a finite number"));
        }
        if self.x < 0.0 || self.y < 0.0 {
            return Err(
                "`x` and `y` are measured from the window's top-left corner and cannot be negative"
                    .into(),
            );
        }
        if self.x > MAX_COORD_PT || self.y > MAX_COORD_PT {
            return Err(format!("`x` and `y` are at most {MAX_COORD_PT} points"));
        }
        if self.w < MIN_SIDE_PT || self.h < MIN_SIDE_PT {
            return Err(format!("`w` and `h` are at least {MIN_SIDE_PT} points"));
        }
        if self.w > MAX_SIDE_PT || self.h > MAX_SIDE_PT {
            return Err(format!("`w` and `h` are at most {MAX_SIDE_PT} points"));
        }
        Ok(())
    }

    /// Whether the rectangle lies inside a window of `win_w` x `win_h` points (see `EDGE_SLACK_PT`).
    pub fn check_in_window(&self, win_w: f64, win_h: f64) -> Result<(), String> {
        self.validate()?;
        if !(win_w.is_finite() && win_h.is_finite() && win_w > 0.0 && win_h > 0.0) {
            return Err("the window has no size".into());
        }
        if self.x + self.w > win_w + EDGE_SLACK_PT || self.y + self.h > win_h + EDGE_SLACK_PT {
            return Err(format!("the rectangle ({}, {}, {}x{}) is not inside the window, which is {win_w:.0}x{win_h:.0} points", self.x, self.y, self.w, self.h));
        }
        Ok(())
    }

    /// The cut of a picture of the window that shows this rectangle. The picture is `img_w` x `img_h` pixels of a
    /// window of `win_w` x `win_h` points, so a point is `img_w / win_w` pixels across and `img_h / win_h` down.
    /// The rectangle is checked against the window first; the cut is widened to whole pixels and never leaves
    /// the picture.
    pub fn crop(&self, win_w: f64, win_h: f64, img_w: u32, img_h: u32) -> Result<Crop, String> {
        self.check_in_window(win_w, win_h)?;
        if img_w == 0 || img_h == 0 {
            return Err("the picture of the window is empty".into());
        }
        let (sx, sy) = (f64::from(img_w) / win_w, f64::from(img_h) / win_h);
        let x0 = (self.x * sx).floor().clamp(0.0, f64::from(img_w - 1));
        let y0 = (self.y * sy).floor().clamp(0.0, f64::from(img_h - 1));
        let x1 = ((self.x + self.w) * sx)
            .ceil()
            .clamp(x0 + 1.0, f64::from(img_w));
        let y1 = ((self.y + self.h) * sy)
            .ceil()
            .clamp(y0 + 1.0, f64::from(img_h));
        let (pw, ph) = ((x1 - x0) as u32, (y1 - y0) as u32);
        Ok(Crop {
            px: x0 as u32,
            py: y0 as u32,
            pw,
            ph,
            x_pt: x0 / sx,
            y_pt: y0 / sy,
            w_pt: f64::from(pw) / sx,
            h_pt: f64::from(ph) / sy,
        })
    }
}

/// Whether a picture of `ow` x `oh` pixels is the cut `pw` x `ph` as it should have come out: the cut itself when its
/// longer side is within `max_side`, else that cut shrunk to `max_side` on the longer side with its proportions
/// (within a pixel). A tool that cut something else (a part of the part, or the whole window) fails this.
pub fn is_shrink_of(pw: u32, ph: u32, ow: u32, oh: u32, max_side: u32) -> bool {
    if pw.max(ph) <= max_side {
        return (ow, oh) == (pw, ph);
    }
    let k = f64::from(max_side) / f64::from(pw.max(ph));
    ow.max(oh) == max_side
        && (f64::from(ow) - (f64::from(pw) * k).round()).abs() <= 1.0
        && (f64::from(oh) - (f64::from(ph) * k).round()).abs() <= 1.0
}

/// The longest side a result may have, in pixels, from what was asked.
pub fn max_side(asked: Option<u32>) -> u32 {
    asked
        .unwrap_or(DEFAULT_MAX_SIDE_PX)
        .clamp(MIN_SIDE_PX, MAX_SIDE_PX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f64, y: f64, w: f64, h: f64) -> ZoomRect {
        ZoomRect::new(x, y, w, h)
    }

    #[test]
    fn the_numbers_alone_are_checked_strictly() {
        assert!(r(10.0, 20.0, 300.0, 200.0).validate().is_ok());
        assert!(
            r(0.0, 0.0, MIN_SIDE_PT, MIN_SIDE_PT).validate().is_ok(),
            "the smallest allowed"
        );
        assert!(
            r(0.0, 0.0, MAX_SIDE_PT, MAX_SIDE_PT).validate().is_ok(),
            "the largest allowed"
        );
        let bad = [
            ("NaN", r(f64::NAN, 0.0, 10.0, 10.0)),
            ("infinite x", r(f64::INFINITY, 0.0, 10.0, 10.0)),
            ("NaN width", r(0.0, 0.0, f64::NAN, 10.0)),
            ("infinite height", r(0.0, 0.0, 10.0, f64::INFINITY)),
            ("negative x", r(-1.0, 0.0, 10.0, 10.0)),
            ("negative y", r(0.0, -0.1, 10.0, 10.0)),
            ("zero width", r(0.0, 0.0, 0.0, 10.0)),
            ("negative height", r(0.0, 0.0, 10.0, -5.0)),
            ("a sliver", r(0.0, 0.0, 3.9, 10.0)),
            ("too wide", r(0.0, 0.0, MAX_SIDE_PT + 1.0, 10.0)),
            ("too tall", r(0.0, 0.0, 10.0, MAX_SIDE_PT + 1.0)),
            ("far away", r(MAX_COORD_PT + 1.0, 0.0, 10.0, 10.0)),
        ];
        for (why, rect) in bad {
            assert!(rect.validate().is_err(), "{why}: {rect:?}");
        }
    }

    #[test]
    fn a_rectangle_must_lie_inside_the_window() {
        let win = (800.0, 600.0);
        assert!(
            r(0.0, 0.0, 800.0, 600.0)
                .check_in_window(win.0, win.1)
                .is_ok(),
            "the whole window"
        );
        assert!(
            r(700.0, 500.0, 100.0, 100.0)
                .check_in_window(win.0, win.1)
                .is_ok(),
            "the bottom-right corner"
        );
        for (why, rect) in [
            ("past the right edge", r(701.0, 0.0, 100.0, 10.0)),
            ("past the bottom", r(0.0, 501.0, 10.0, 100.0)),
            ("wholly outside", r(900.0, 700.0, 10.0, 10.0)),
            ("bigger than the window", r(0.0, 0.0, 801.0, 600.0)),
        ] {
            assert!(rect.check_in_window(win.0, win.1).is_err(), "{why}");
        }
        // a window size reported rounded to whole points: half a point over is the same window, more is not
        assert!(r(0.0, 0.0, 800.5, 600.0)
            .check_in_window(win.0, win.1)
            .is_ok());
        assert!(r(0.0, 0.0, 800.51, 600.0)
            .check_in_window(win.0, win.1)
            .is_err());
        assert!(r(0.0, 0.0, 800.0, 600.51)
            .check_in_window(win.0, win.1)
            .is_err());
        // the numbers are checked here too, and a window with no size has nothing inside it
        assert!(r(-1.0, 0.0, 10.0, 10.0)
            .check_in_window(win.0, win.1)
            .is_err());
        for (w, h) in [(0.0, 600.0), (800.0, -1.0), (f64::NAN, 600.0)] {
            assert!(r(0.0, 0.0, 10.0, 10.0).check_in_window(w, h).is_err());
        }
    }

    #[test]
    fn the_cut_follows_the_pixels_per_point_of_the_picture() {
        // a retina window: 400x300 points photographed as 800x600 pixels
        let c = r(10.0, 5.0, 20.0, 10.0)
            .crop(400.0, 300.0, 800, 600)
            .unwrap();
        assert_eq!((c.px, c.py, c.pw, c.ph), (20, 10, 40, 20));
        assert_eq!((c.x_pt, c.y_pt, c.w_pt, c.h_pt), (10.0, 5.0, 20.0, 10.0));
        // the whole window is the whole picture
        let c = r(0.0, 0.0, 400.0, 300.0)
            .crop(400.0, 300.0, 800, 600)
            .unwrap();
        assert_eq!((c.px, c.py, c.pw, c.ph), (0, 0, 800, 600));
        // one pixel per point
        let c = r(100.0, 50.0, 200.0, 100.0)
            .crop(400.0, 300.0, 400, 300)
            .unwrap();
        assert_eq!((c.px, c.py, c.pw, c.ph), (100, 50, 200, 100));
    }

    #[test]
    fn the_cut_is_widened_to_whole_pixels_and_never_leaves_the_picture() {
        // 1.5 pixels per point: the rectangle (1, 1, 5, 5) is pixels 1.5 to 9, widened to 1..9
        let c = r(1.0, 1.0, 5.0, 5.0).crop(100.0, 100.0, 150, 150).unwrap();
        assert_eq!((c.px, c.py, c.pw, c.ph), (1, 1, 8, 8));
        assert!(
            c.x_pt <= 1.0 && c.x_pt + c.w_pt >= 6.0,
            "what is shown covers what was asked: {c:?}"
        );
        // half a point over the edge is cut to the picture, not past it
        let c = r(396.0, 296.0, 4.5, 4.5)
            .crop(400.0, 300.0, 800, 600)
            .unwrap();
        assert_eq!((c.px + c.pw, c.py + c.ph), (800, 600));
        // the window and the picture can disagree by a pixel (a window of 100.4 points photographed in 100 pixels)
        let c = r(0.0, 0.0, 100.4, 50.0).crop(100.4, 50.0, 100, 50).unwrap();
        assert_eq!((c.pw, c.ph), (100, 50));
        // a nonsense picture is refused rather than divided by
        assert!(r(0.0, 0.0, 10.0, 10.0).crop(100.0, 100.0, 0, 10).is_err());
    }

    #[test]
    fn a_cut_of_a_rectangle_that_is_not_in_the_window_is_refused_not_clamped() {
        assert!(r(390.0, 0.0, 20.0, 20.0)
            .crop(400.0, 300.0, 800, 600)
            .is_err());
        assert!(r(0.0, 0.0, 10.0, 0.0).crop(400.0, 300.0, 800, 600).is_err());
    }

    #[test]
    fn what_came_out_is_checked_against_what_was_asked() {
        assert!(is_shrink_of(400, 200, 400, 200, 1568), "the cut as it is");
        assert!(
            !is_shrink_of(400, 200, 800, 400, 1568),
            "the whole window instead of the part"
        );
        assert!(
            !is_shrink_of(400, 200, 399, 200, 1568),
            "a part that was cut short"
        );
        assert!(
            is_shrink_of(3000, 1500, 1568, 784, 1568),
            "shrunk to fit, proportions kept"
        );
        assert!(
            is_shrink_of(3000, 1500, 1568, 783, 1568),
            "a pixel of rounding"
        );
        assert!(!is_shrink_of(3000, 1500, 1568, 700, 1568), "squashed");
        assert!(
            !is_shrink_of(3000, 1500, 3000, 1500, 1568),
            "not shrunk at all"
        );
    }

    #[test]
    fn max_side_is_bounded() {
        assert_eq!(max_side(None), 1568);
        assert_eq!(max_side(Some(1)), MIN_SIDE_PX);
        assert_eq!(max_side(Some(100_000)), MAX_SIDE_PX);
        assert_eq!(max_side(Some(1000)), 1000);
    }

    #[test]
    fn the_wire_shape_is_flat_numbers() {
        let j = serde_json::to_string(&r(1.0, 2.0, 3.5, 4.0)).unwrap();
        assert_eq!(j, r#"{"x":1.0,"y":2.0,"w":3.5,"h":4.0}"#);
        assert_eq!(
            serde_json::from_str::<ZoomRect>(r#"{"x":1,"y":2,"w":3,"h":4}"#).unwrap(),
            r(1.0, 2.0, 3.0, 4.0),
            "whole numbers read as points"
        );
    }
}
