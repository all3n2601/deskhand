//! Off-screen pruning, shared by every backend that knows where its elements are: what is outside the
//! window, or scrolled out of a scroll area, is left out of the compact view and counted instead.
//! The macOS backend has the same rules over its own `f64` rectangle; the Linux and Windows backends
//! use these.
use crate::Bounds;

impl Bounds {
    /// Whether the rectangle covers any area. Zero-size elements (web content overflows zero-size wrappers,
    /// toolkits report 0x0 for what they cannot place) are never judged.
    pub fn has_area(&self) -> bool { self.w > 0 && self.h > 0 }

    /// The part the two rectangles share (zero-size when they share none).
    pub fn intersection(&self, o: &Bounds) -> Bounds {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = ((self.x + self.w).min(o.x + o.w), (self.y + self.h).min(o.y + o.h));
        Bounds { x, y, w: (r - x).max(0), h: (b - y).max(0) }
    }
}

/// Roles whose own rectangle is the visible viewport of what they hold (a scroll area, not the list
/// inside it, whose rectangle is its full content height).
const CLIPPING: [&str; 1] = ["AXScrollArea"];

/// Whether an element is scrolled out of view: it has a real rectangle, there is a visible area to
/// compare with, and the two share no point. No rectangle, a zero-size one, or no visible area: no verdict.
pub fn off_screen(bounds: Option<Bounds>, clip: Option<Bounds>) -> bool {
    matches!((bounds, clip), (Some(b), Some(c)) if b.has_area() && !b.overlaps(&c))
}

/// The visible area for the children of an element at `depth` (0 is the app, 1 a window): the window's
/// own rectangle, narrowed by every scroll area on the way down. An element with no usable rectangle
/// leaves the area as it was. A window below the top level (a dialog that UI Automation or the toolkit lists under the
/// window that owns it) is a window of its own: its area is its own rectangle, not the owner's, so a dialog that sticks
/// out of its owner (or sits on another monitor) keeps all its controls.
pub fn clip_for_children(depth: usize, role: &str, bounds: Option<Bounds>, clip: Option<Bounds>) -> Option<Bounds> {
    let Some(b) = bounds.filter(Bounds::has_area) else { return clip };
    if depth == 1 {
        Some(clip.map_or(b, |c| c.intersection(&b)))
    } else if role == "AXWindow" {
        Some(b)
    } else if CLIPPING.contains(&role) {
        Some(clip.map_or(b, |c| c.intersection(&b)))
    } else {
        clip
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: Bounds = Bounds { x: 0, y: 0, w: 800, h: 600 };
    fn r(y: i32, h: i32) -> Option<Bounds> { Some(Bounds::new(10, y, 100, h)) }

    #[test]
    fn only_what_is_clear_of_the_visible_area_counts_as_scrolled_out() {
        assert!(!off_screen(r(100, 20), Some(WIN)), "inside");
        assert!(!off_screen(r(590, 40), Some(WIN)), "half in view is in view");
        assert!(off_screen(r(700, 20), Some(WIN)), "below the window");
        assert!(off_screen(r(600, 20), Some(WIN)), "touching an edge is not overlapping");
        assert!(off_screen(r(-30, 20), Some(WIN)), "above it");
        assert!(!off_screen(r(700, 0), Some(WIN)), "zero-size wrappers are never judged");
        assert!(!off_screen(None, Some(WIN)), "no rectangle, no verdict");
        assert!(!off_screen(r(700, 20), None), "nothing to compare with");
    }

    #[test]
    fn the_visible_area_narrows_through_the_window_and_scroll_areas_only() {
        let scroll = Bounds::new(0, 50, 400, 300);
        let content = Bounds::new(0, -2000, 400, 6000);
        let in_window = clip_for_children(1, "AXWindow", Some(WIN), None);
        assert_eq!(in_window, Some(WIN));
        let in_scroll = clip_for_children(3, "AXScrollArea", Some(scroll), in_window);
        assert_eq!(in_scroll, Some(scroll));
        // the list inside a scroll area is as tall as its whole content: it must not widen the view
        assert_eq!(clip_for_children(4, "AXList", Some(content), in_scroll), in_scroll);
        // a group with no rectangle, or none with any area, leaves the area alone
        assert_eq!(clip_for_children(5, "AXGroup", None, in_scroll), in_scroll);
        assert_eq!(clip_for_children(3, "AXScrollArea", Some(Bounds::new(0, 0, 0, 0)), in_scroll), in_scroll);
        // a scroll area larger than the window is cut to the window
        assert_eq!(clip_for_children(2, "AXScrollArea", Some(Bounds::new(-50, -50, 2000, 2000)), in_window), Some(WIN));
        // the app itself (depth 0) sets no area
        assert_eq!(clip_for_children(0, "AXApplication", Some(WIN), None), None);
    }

    #[test]
    fn a_window_below_the_top_level_is_clipped_to_itself_and_not_to_its_owner() {
        let owner = clip_for_children(1, "AXWindow", Some(Bounds::new(0, 0, 400, 300)), None);
        // a dialog half outside its owner, and one wholly beside it (another monitor)
        let half = Bounds::new(300, 200, 400, 300);
        let beside = Bounds::new(2000, 100, 300, 200);
        assert_eq!(clip_for_children(2, "AXWindow", Some(half), owner), Some(half));
        assert_eq!(clip_for_children(2, "AXWindow", Some(beside), owner), Some(beside));
        // the controls in it are judged against the dialog: an OK button outside the owner is in view
        let ok = Some(Bounds::new(2100, 250, 80, 30));
        assert!(!off_screen(ok, clip_for_children(2, "AXWindow", Some(beside), owner)));
        assert!(off_screen(ok, owner), "(and was judged scrolled out against the owner's area)");
        // a window with no usable rectangle leaves the area as it was; a scroll area inside it narrows that
        assert_eq!(clip_for_children(2, "AXWindow", None, owner), owner);
        let in_dialog = clip_for_children(2, "AXWindow", Some(half), owner);
        assert_eq!(clip_for_children(3, "AXScrollArea", Some(Bounds::new(310, 210, 100, 100)), in_dialog), Some(Bounds::new(310, 210, 100, 100)));
    }

    #[test]
    fn intersection_is_the_shared_part_and_empty_when_nothing_is_shared() {
        assert_eq!(WIN.intersection(&Bounds::new(700, 500, 400, 400)), Bounds::new(700, 500, 100, 100));
        assert!(!WIN.intersection(&Bounds::new(900, 0, 10, 10)).has_area());
    }
}
