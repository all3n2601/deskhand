//! Pointer actions: click, hover, drag and scroll at a screen point or at an element's centre.
//!
//! The model's numbers are untrusted, so they are parsed and checked here once, for every backend and
//! every entry (MCP, the wire, a replayed trace). A backend only ever sees a `Pointer` that is already
//! well-formed: it still has to decide whether the point is somewhere it may deliver to.
//!
//! Wire spelling (`PointerArgs`, flat, whole numbers): `kind` is one of `click`, `double_click`,
//! `triple_click`, `right_click`, `hover`, `drag`, `scroll`; the place is `id` (an element id) or `x` and
//! `y` (screen points, the space of `Node.bounds`); a drag also has `to_id` or `to_x` and `to_y`; a scroll
//! has `dx` and `dy` (positive `dy` scrolls down, positive `dx` scrolls right) and `unit` (`lines`, the
//! default, or `pixels`).
//!
//! A third way to say where: an **anchor**, `id` with `rx` and `ry` (fractions of the element's width and
//! height, 0.0 to 1.0, from its top-left corner) and optionally `margin` (whole points kept clear inside
//! every edge); a drag's end is `to_id` with `to_rx`, `to_ry`, `to_margin`. It names a spot inside an
//! element that has no controls of its own (a canvas, a chart, a slider track, a timeline, a PDF page).
//! The fractions are checked here; the point itself is worked out by the engine when it acts, from the
//! element's bounds as they are then (see `Anchor::resolve`), so a window that moved or was resized since
//! the last read cannot leave the point stale. The resolved point goes through the same gate as any other.
use crate::{Bounds, ElementId};
use serde::{Deserialize, Serialize};

/// Coordinates beyond this are refused: no display is that large, so it is a mistake or an attack.
pub const MAX_COORD: i32 = 100_000;
/// The most one scroll may move, per axis, in lines or in pixels.
pub const MAX_SCROLL_LINES: i32 = 200;
pub const MAX_SCROLL_PIXELS: i32 = 5_000;

/// The most a margin may be, in points: no element is larger, so more is a mistake.
pub const MAX_MARGIN: i32 = 10_000;
/// A fraction is kept in millionths so that a pointer action stays comparable (`Eq`) and round-trips exactly.
const FRAC_ONE: u32 = 1_000_000;

/// Where a pointer action happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spot {
    /// A screen point, in points, top-left origin (the space of `Node.bounds`).
    Point { x: i32, y: i32 },
    /// The centre of an element's bounds, read by the backend when it acts.
    Element(ElementId),
    /// A spot inside an element, as fractions of its bounds; the engine turns it into a `Point` when it acts.
    Anchor(Anchor),
}

impl Spot {
    /// The element this spot is relative to, if it is (an element's centre or an anchor in one).
    pub fn element_id(&self) -> Option<&str> {
        match self {
            Spot::Element(ElementId(id)) | Spot::Anchor(Anchor { id: ElementId(id), .. }) => Some(id),
            Spot::Point { .. } => None,
        }
    }
}

/// "`rx` across and `ry` down inside this element", with `margin` points kept clear inside every edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub id: ElementId,
    /// Millionths of the width, 0 (left) to 1,000,000 (right).
    rx: u32,
    /// Millionths of the height, 0 (top) to 1,000,000 (bottom).
    ry: u32,
    /// Whole points inside each edge: 0 puts 0.0 on the edge itself, 5 puts it five points in.
    pub margin: i32,
}

/// Why an anchor could not be turned into a point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorError {
    /// The element is not in the app (any more).
    Gone,
    /// The backend reports no bounds for the element, so there is nothing to measure against.
    NoBounds,
    /// The element has no width or no height.
    ZeroSize,
    /// The margin leaves no room inside the element.
    MarginTooLarge,
    /// The point would not be inside the element, or is absurdly far out (a bounds the backend got wrong).
    OutsideElement,
}

impl AnchorError {
    pub fn code(self) -> crate::ErrorCode {
        match self {
            AnchorError::Gone => crate::ErrorCode::NotFound,
            AnchorError::NoBounds => crate::ErrorCode::Unsupported,
            AnchorError::ZeroSize | AnchorError::MarginTooLarge | AnchorError::OutsideElement => crate::ErrorCode::InvalidInput,
        }
    }

    pub fn explain(self) -> &'static str {
        match self {
            AnchorError::Gone => "the anchor's element is not in the app now; read the app again for current ids",
            AnchorError::NoBounds => "the anchor's element has no position on screen (read_tree with include_bounds shows which have one)",
            AnchorError::ZeroSize => "the anchor's element has no width or no height, so there is no inside to aim at",
            AnchorError::MarginTooLarge => "the margin is as large as the anchor's element: nothing is left inside it",
            AnchorError::OutsideElement => "the anchor's point would not be inside its element",
        }
    }
}

impl Anchor {
    /// `rx` and `ry` are fractions in 0.0 to 1.0 (finite), `margin` whole points from 0 to `MAX_MARGIN`.
    pub fn new(id: ElementId, rx: f64, ry: f64, margin: i32) -> Result<Anchor, String> {
        let frac = |v: f64, name: &str| -> Result<u32, String> {
            if !v.is_finite() || !(0.0..=1.0).contains(&v) { return Err(format!("`{name}` is a fraction from 0.0 to 1.0, not {v}")); }
            Ok((v * f64::from(FRAC_ONE)).round() as u32)
        };
        if !(0..=MAX_MARGIN).contains(&margin) { return Err(format!("`margin` is from 0 to {MAX_MARGIN} points, not {margin}")); }
        Ok(Anchor { id, rx: frac(rx, "rx")?, ry: frac(ry, "ry")?, margin })
    }

    pub fn rx(&self) -> f64 { f64::from(self.rx) / f64::from(FRAC_ONE) }
    pub fn ry(&self) -> f64 { f64::from(self.ry) / f64::from(FRAC_ONE) }

    /// The screen point this anchor names inside `bounds`, the element's bounds as read now: the box is
    /// shrunk by `margin` on every side and the fractions run across what is left, from its first point
    /// to its last. Refuses (rather than clamps) an element with no bounds, no size, or no room inside
    /// the margin, and never returns a point that is not inside `bounds`.
    pub fn resolve(&self, bounds: Option<Bounds>) -> Result<(i32, i32), AnchorError> {
        let b = bounds.ok_or(AnchorError::NoBounds)?;
        if b.w <= 0 || b.h <= 0 { return Err(AnchorError::ZeroSize); }
        let m = i64::from(self.margin);
        let (iw, ih) = (i64::from(b.w) - 2 * m, i64::from(b.h) - 2 * m);
        if iw < 1 || ih < 1 { return Err(AnchorError::MarginTooLarge); }
        let along = |frac: u32, len: i64| (i64::from(frac) * (len - 1) + i64::from(FRAC_ONE) / 2) / i64::from(FRAC_ONE);
        let (x, y) = (i64::from(b.x) + m + along(self.rx, iw), i64::from(b.y) + m + along(self.ry, ih));
        let inside = x >= i64::from(b.x) && y >= i64::from(b.y) && x < i64::from(b.x) + i64::from(b.w) && y < i64::from(b.y) + i64::from(b.h);
        if !inside || x.abs() > i64::from(MAX_COORD) || y.abs() > i64::from(MAX_COORD) { return Err(AnchorError::OutsideElement); }
        Ok((x as i32, y as i32))
    }

    /// `e12 72%,18%` (with the margin when there is one): for the audit log, results and dry runs.
    pub fn describe(&self) -> String {
        let pct = |f: u32| f64::from(f) / 10_000.0;
        let m = if self.margin > 0 { format!(" margin {}", self.margin) } else { String::new() };
        format!("{} at {}%,{}%{m}", self.id.0, pct(self.rx), pct(self.ry))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button { Left, Right }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollUnit { Lines, Pixels }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pointer {
    /// `count` is 1 to 3 (single, double, triple); a right click is always single.
    Click { at: Spot, button: Button, count: u8 },
    /// Move the pointer over a spot, so hover states and tooltips can appear.
    Hover { at: Spot },
    /// Press at `from`, move to `to`, release.
    Drag { from: Spot, to: Spot },
    /// Positive `dy` scrolls down (shows what is below), positive `dx` scrolls right.
    Scroll { at: Spot, dx: i32, dy: i32, unit: ScrollUnit },
}

/// A fraction as it travels (a plain JSON number). Compared by its bits, so that `PointerArgs` stays `Eq`:
/// the same number is equal to itself, and two spellings of a value that differ are different.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Fraction(pub f64);

impl PartialEq for Fraction { fn eq(&self, o: &Self) -> bool { self.0.to_bits() == o.0.to_bits() } }
impl Eq for Fraction {}

/// The flat wire and trace form of a `Pointer`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointerArgs {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_y: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dx: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dy: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    // --- anchored targets: `id` + `rx` + `ry` (+ `margin`); a drag's end is `to_id` + `to_rx` + `to_ry` (+ `to_margin`) ---
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rx: Option<Fraction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ry: Option<Fraction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_rx: Option<Fraction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_ry: Option<Fraction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_margin: Option<i32>,
}

/// The place named by a flat form's `id`, `x`, `y` and the anchor fields (`rx`, `ry`, `margin`).
struct Place<'a> { id: &'a Option<String>, x: Option<i32>, y: Option<i32>, rx: Option<Fraction>, ry: Option<Fraction>, margin: Option<i32> }

fn spot(p: Place, what: &str) -> Result<Spot, String> {
    let Place { id, x, y, rx, ry, margin } = p;
    let element = |id: &String| -> Result<ElementId, String> {
        if id.is_empty() || id.len() > 200 || id.chars().any(char::is_control) { return Err(format!("{what}: not an element id")); }
        Ok(ElementId(id.clone()))
    };
    if rx.is_some() || ry.is_some() || margin.is_some() {
        let Some(id) = id else { return Err(format!("{what}: `rx`, `ry` and `margin` go with an element id")) };
        if x.is_some() || y.is_some() { return Err(format!("{what}: give an anchor (id, rx, ry) or x and y, not both")); }
        let (Some(rx), Some(ry)) = (rx, ry) else { return Err(format!("{what}: an anchor needs both `rx` and `ry` (to aim at the centre, leave them out)")) };
        return Anchor::new(element(id)?, rx.0, ry.0, margin.unwrap_or(0)).map(Spot::Anchor).map_err(|e| format!("{what}: {e}"));
    }
    match (id, x, y) {
        (Some(id), None, None) => Ok(Spot::Element(element(id)?)),
        (None, Some(x), Some(y)) => {
            if x.unsigned_abs() > MAX_COORD as u32 || y.unsigned_abs() > MAX_COORD as u32 { return Err(format!("{what}: a coordinate is beyond {MAX_COORD}")); }
            Ok(Spot::Point { x, y })
        }
        (Some(_), _, _) if x.is_some() || y.is_some() => Err(format!("{what}: give an element id or x and y, not both")),
        (None, Some(_), None) | (None, None, Some(_)) => Err(format!("{what}: x and y go together")),
        _ => Err(format!("{what}: give an element id, or x and y")),
    }
}

impl Pointer {
    /// Check and build an action from its flat form. Fields that do not belong to the kind are refused
    /// rather than ignored, so a mistyped call cannot do something other than what it says.
    pub fn parse(a: &PointerArgs) -> Result<Pointer, String> {
        let has_to = a.to_id.is_some() || a.to_x.is_some() || a.to_y.is_some() || a.to_rx.is_some() || a.to_ry.is_some() || a.to_margin.is_some();
        let has_scroll = a.dx.is_some() || a.dy.is_some() || a.unit.is_some();
        let kind = a.kind.as_str();
        let no_extras = |to: bool, scroll: bool| -> Result<(), String> {
            if to && has_to { return Err(format!("{kind} has no destination (`to_id`, `to_x`, `to_y` and the `to_` anchor fields are for drag)")); }
            if scroll && has_scroll { return Err(format!("{kind} has no amount (`dx`, `dy`, `unit` are for scroll)")); }
            Ok(())
        };
        let at = || spot(Place { id: &a.id, x: a.x, y: a.y, rx: a.rx, ry: a.ry, margin: a.margin }, "the place");
        Ok(match kind {
            "click" | "double_click" | "triple_click" | "right_click" => {
                no_extras(true, true)?;
                let (button, count) = match kind {
                    "click" => (Button::Left, 1),
                    "double_click" => (Button::Left, 2),
                    "triple_click" => (Button::Left, 3),
                    _ => (Button::Right, 1),
                };
                Pointer::Click { at: at()?, button, count }
            }
            "hover" => { no_extras(true, true)?; Pointer::Hover { at: at()? } }
            "drag" => {
                no_extras(false, true)?;
                let from = spot(Place { id: &a.id, x: a.x, y: a.y, rx: a.rx, ry: a.ry, margin: a.margin }, "the start")?;
                let to = spot(Place { id: &a.to_id, x: a.to_x, y: a.to_y, rx: a.to_rx, ry: a.to_ry, margin: a.to_margin }, "the end")?;
                if from == to { return Err("the start and the end are the same place".into()); }
                Pointer::Drag { from, to }
            }
            "scroll" => {
                no_extras(true, false)?;
                let unit = match a.unit.as_deref() {
                    None | Some("lines") => ScrollUnit::Lines,
                    Some("pixels") => ScrollUnit::Pixels,
                    Some(u) => return Err(format!("unit {u:?} is not `lines` or `pixels`")),
                };
                let (dx, dy) = (a.dx.unwrap_or(0), a.dy.unwrap_or(0));
                if dx == 0 && dy == 0 { return Err("give a non-zero `dy` (down) and/or `dx` (right)".into()); }
                let max = match unit { ScrollUnit::Lines => MAX_SCROLL_LINES, ScrollUnit::Pixels => MAX_SCROLL_PIXELS };
                if dx.unsigned_abs() > max as u32 || dy.unsigned_abs() > max as u32 { return Err(format!("a scroll is at most {max} {} per axis", if unit == ScrollUnit::Lines { "lines" } else { "pixels" })); }
                Pointer::Scroll { at: at()?, dx, dy, unit }
            }
            other => return Err(format!("unknown pointer kind {other:?}")),
        })
    }

    /// The flat form; `parse(&p.args()) == Ok(p)`.
    pub fn args(&self) -> PointerArgs {
        let mut a = PointerArgs { kind: self.kind().into(), ..Default::default() };
        let place = |s: &Spot, id: &mut Option<String>, x: &mut Option<i32>, y: &mut Option<i32>, an: (&mut Option<Fraction>, &mut Option<Fraction>, &mut Option<i32>)| match s {
            Spot::Point { x: px, y: py } => { *x = Some(*px); *y = Some(*py); }
            Spot::Element(ElementId(e)) => *id = Some(e.clone()),
            Spot::Anchor(n) => {
                *id = Some(n.id.0.clone());
                (*an.0, *an.1, *an.2) = (Some(Fraction(n.rx())), Some(Fraction(n.ry())), (n.margin > 0).then_some(n.margin));
            }
        };
        match self {
            Pointer::Click { at, .. } | Pointer::Hover { at } => place(at, &mut a.id, &mut a.x, &mut a.y, (&mut a.rx, &mut a.ry, &mut a.margin)),
            Pointer::Drag { from, to } => {
                place(from, &mut a.id, &mut a.x, &mut a.y, (&mut a.rx, &mut a.ry, &mut a.margin));
                place(to, &mut a.to_id, &mut a.to_x, &mut a.to_y, (&mut a.to_rx, &mut a.to_ry, &mut a.to_margin));
            }
            Pointer::Scroll { at, dx, dy, unit } => {
                place(at, &mut a.id, &mut a.x, &mut a.y, (&mut a.rx, &mut a.ry, &mut a.margin));
                (a.dx, a.dy) = ((*dx != 0).then_some(*dx), (*dy != 0).then_some(*dy));
                a.unit = Some(if *unit == ScrollUnit::Lines { "lines" } else { "pixels" }.into());
            }
        }
        a
    }

    /// The wire and trace spelling of what kind of action this is.
    pub fn kind(&self) -> &'static str {
        match self {
            Pointer::Click { button: Button::Right, .. } => "right_click",
            Pointer::Click { count: 2, .. } => "double_click",
            Pointer::Click { count: 3, .. } => "triple_click",
            Pointer::Click { .. } => "click",
            Pointer::Hover { .. } => "hover",
            Pointer::Drag { .. } => "drag",
            Pointer::Scroll { .. } => "scroll",
        }
    }

    /// Every place the action touches, in order (a drag has two).
    pub fn spots(&self) -> Vec<&Spot> {
        match self {
            Pointer::Click { at, .. } | Pointer::Hover { at } | Pointer::Scroll { at, .. } => vec![at],
            Pointer::Drag { from, to } => vec![from, to],
        }
    }

    /// The same action with every element id passed through `f` (self-heal re-aims stale ids).
    pub fn map_elements(&self, mut f: impl FnMut(&str) -> String) -> Pointer {
        let mut m = |s: &Spot| match s {
            Spot::Element(ElementId(id)) => Spot::Element(ElementId(f(id))),
            Spot::Anchor(a) => Spot::Anchor(Anchor { id: ElementId(f(&a.id.0)), ..a.clone() }),
            p => p.clone(),
        };
        match self {
            Pointer::Click { at, button, count } => Pointer::Click { at: m(at), button: *button, count: *count },
            Pointer::Hover { at } => Pointer::Hover { at: m(at) },
            Pointer::Drag { from, to } => { let from = m(from); Pointer::Drag { from, to: m(to) } }
            Pointer::Scroll { at, dx, dy, unit } => Pointer::Scroll { at: m(at), dx: *dx, dy: *dy, unit: *unit },
        }
    }

    /// Whether any place is an anchor, which the engine must turn into a point before a backend sees it.
    pub fn has_anchor(&self) -> bool { self.spots().into_iter().any(|s| matches!(s, Spot::Anchor(_))) }

    /// The same action with every anchor replaced by the point `f` makes of it (an error from `f` is
    /// returned unchanged and nothing is built). Other places are left as they are.
    pub fn resolve_anchors<E>(&self, mut f: impl FnMut(&Anchor) -> Result<(i32, i32), E>) -> Result<Pointer, E> {
        let mut m = |s: &Spot| -> Result<Spot, E> {
            Ok(match s {
                Spot::Anchor(a) => { let (x, y) = f(a)?; Spot::Point { x, y } }
                other => other.clone(),
            })
        };
        Ok(match self {
            Pointer::Click { at, button, count } => Pointer::Click { at: m(at)?, button: *button, count: *count },
            Pointer::Hover { at } => Pointer::Hover { at: m(at)? },
            Pointer::Drag { from, to } => { let from = m(from)?; Pointer::Drag { from, to: m(to)? } }
            Pointer::Scroll { at, dx, dy, unit } => Pointer::Scroll { at: m(at)?, dx: *dx, dy: *dy, unit: *unit },
        })
    }

    /// The same action with every place passed through `f` (an error from `f` is returned and nothing is built).
    pub fn try_map_spots<E>(&self, mut f: impl FnMut(&Spot) -> Result<Spot, E>) -> Result<Pointer, E> {
        Ok(match self {
            Pointer::Click { at, button, count } => Pointer::Click { at: f(at)?, button: *button, count: *count },
            Pointer::Hover { at } => Pointer::Hover { at: f(at)? },
            Pointer::Drag { from, to } => { let from = f(from)?; Pointer::Drag { from, to: f(to)? } }
            Pointer::Scroll { at, dx, dy, unit } => Pointer::Scroll { at: f(at)?, dx: *dx, dy: *dy, unit: *unit },
        })
    }

    /// A line for the audit log and the trace: kind and place, never anything an app said.
    pub fn describe(&self) -> String {
        let place = |s: &Spot| match s {
            Spot::Point { x, y } => format!("({x}, {y})"),
            Spot::Element(ElementId(id)) => id.clone(),
            Spot::Anchor(a) => a.describe(),
        };
        match self {
            Pointer::Click { at, .. } | Pointer::Hover { at } => format!("pointer {} {}", self.kind(), place(at)),
            Pointer::Drag { from, to } => format!("pointer drag {} to {}", place(from), place(to)),
            Pointer::Scroll { at, dx, dy, unit } => format!("pointer scroll {} by dx {dx} dy {dy} {}", place(at), if *unit == ScrollUnit::Lines { "lines" } else { "pixels" }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(kind: &str) -> PointerArgs { PointerArgs { kind: kind.into(), ..Default::default() } }
    fn at(kind: &str, x: i32, y: i32) -> PointerArgs { PointerArgs { x: Some(x), y: Some(y), ..args(kind) } }
    fn on(kind: &str, id: &str) -> PointerArgs { PointerArgs { id: Some(id.into()), ..args(kind) } }
    fn pt(x: i32, y: i32) -> Spot { Spot::Point { x, y } }

    #[test]
    fn clicks_parse_with_their_button_and_count() {
        let c = |_: &str, b, n| Pointer::Click { at: pt(10, 20), button: b, count: n };
        assert_eq!(Pointer::parse(&at("click", 10, 20)), Ok(c("click", Button::Left, 1)));
        assert_eq!(Pointer::parse(&at("double_click", 10, 20)), Ok(c("", Button::Left, 2)));
        assert_eq!(Pointer::parse(&at("triple_click", 10, 20)), Ok(c("", Button::Left, 3)));
        assert_eq!(Pointer::parse(&at("right_click", 10, 20)), Ok(c("", Button::Right, 1)));
        assert_eq!(Pointer::parse(&on("click", "0.2.1")), Ok(Pointer::Click { at: Spot::Element(ElementId("0.2.1".into())), button: Button::Left, count: 1 }));
        assert_eq!(Pointer::parse(&at("hover", -5, 0)), Ok(Pointer::Hover { at: pt(-5, 0) }), "other displays have negative coordinates");
    }

    #[test]
    fn a_place_is_an_element_or_a_point_never_both_or_half() {
        let mut both = at("click", 1, 2);
        both.id = Some("0.1".into());
        let mut half_x = args("click"); half_x.x = Some(3);
        let mut half_y = args("click"); half_y.y = Some(3);
        let mut empty_id = args("click"); empty_id.id = Some(String::new());
        let mut ctl_id = args("click"); ctl_id.id = Some("0.1\n".into());
        let mut long_id = args("click"); long_id.id = Some("1".repeat(201));
        for (name, a) in [("both", both), ("only x", half_x), ("only y", half_y), ("nothing", args("click")), ("empty id", empty_id), ("control char", ctl_id), ("long id", long_id)] {
            assert!(Pointer::parse(&a).is_err(), "{name}");
        }
    }

    #[test]
    fn coordinates_are_bounded() {
        assert!(Pointer::parse(&at("click", MAX_COORD, -MAX_COORD)).is_ok());
        for (x, y) in [(MAX_COORD + 1, 0), (0, MAX_COORD + 1), (-MAX_COORD - 1, 0), (0, i32::MIN), (i32::MAX, i32::MAX)] {
            assert!(Pointer::parse(&at("click", x, y)).is_err(), "{x},{y}");
            assert!(Pointer::parse(&at("scroll", x, y)).is_err());
            assert!(Pointer::parse(&at("hover", x, y)).is_err());
        }
    }

    #[test]
    fn fields_that_do_not_belong_to_the_kind_are_refused() {
        let mut a = at("click", 1, 2); a.to_x = Some(3);
        assert!(Pointer::parse(&a).unwrap_err().contains("destination"));
        let mut a = at("hover", 1, 2); a.dy = Some(3);
        assert!(Pointer::parse(&a).unwrap_err().contains("amount"));
        let mut a = at("drag", 1, 2); a.to_x = Some(5); a.to_y = Some(6); a.unit = Some("lines".into());
        assert!(Pointer::parse(&a).unwrap_err().contains("amount"));
        let mut a = at("scroll", 1, 2); a.dy = Some(3); a.to_id = Some("0".into());
        assert!(Pointer::parse(&a).unwrap_err().contains("destination"));
        assert!(Pointer::parse(&at("tap", 1, 2)).is_err());
        assert!(Pointer::parse(&at("", 1, 2)).is_err());
        assert!(Pointer::parse(&at("Click", 1, 2)).is_err(), "case matters, like Verb");
    }

    #[test]
    fn a_drag_has_two_places_that_differ() {
        let mut a = at("drag", 1, 2); a.to_x = Some(30); a.to_y = Some(40);
        assert_eq!(Pointer::parse(&a), Ok(Pointer::Drag { from: pt(1, 2), to: pt(30, 40) }));
        let mut a = on("drag", "0.1"); a.to_id = Some("0.2".into());
        assert_eq!(Pointer::parse(&a), Ok(Pointer::Drag { from: Spot::Element(ElementId("0.1".into())), to: Spot::Element(ElementId("0.2".into())) }));
        let mut a = at("drag", 1, 2); a.to_id = Some("0.2".into());
        assert!(Pointer::parse(&a).is_ok(), "a point to an element is fine");
        let mut same = at("drag", 5, 5); same.to_x = Some(5); same.to_y = Some(5);
        assert!(Pointer::parse(&same).unwrap_err().contains("same"));
        assert!(Pointer::parse(&at("drag", 1, 2)).is_err(), "no end");
        let mut half = at("drag", 1, 2); half.to_x = Some(1);
        assert!(Pointer::parse(&half).is_err(), "half an end");
    }

    #[test]
    fn scroll_has_an_amount_in_a_unit() {
        let mut a = at("scroll", 10, 10); a.dy = Some(5);
        assert_eq!(Pointer::parse(&a), Ok(Pointer::Scroll { at: pt(10, 10), dx: 0, dy: 5, unit: ScrollUnit::Lines }));
        a.dx = Some(-2); a.unit = Some("pixels".into());
        assert_eq!(Pointer::parse(&a), Ok(Pointer::Scroll { at: pt(10, 10), dx: -2, dy: 5, unit: ScrollUnit::Pixels }));
        assert!(Pointer::parse(&at("scroll", 10, 10)).is_err(), "no amount");
        let mut zero = at("scroll", 10, 10); zero.dx = Some(0); zero.dy = Some(0);
        assert!(Pointer::parse(&zero).is_err(), "zero is not a scroll");
        let mut bad = at("scroll", 10, 10); bad.dy = Some(1); bad.unit = Some("pages".into());
        assert!(Pointer::parse(&bad).is_err());
        let mut big = at("scroll", 10, 10); big.dy = Some(MAX_SCROLL_LINES);
        assert!(Pointer::parse(&big).is_ok());
        big.dy = Some(MAX_SCROLL_LINES + 1);
        assert!(Pointer::parse(&big).is_err());
        big.unit = Some("pixels".into());
        assert!(Pointer::parse(&big).is_ok(), "pixels have their own, larger limit");
        big.dx = Some(-MAX_SCROLL_PIXELS - 1);
        assert!(Pointer::parse(&big).is_err());
        let mut min = at("scroll", 10, 10); min.dy = Some(i32::MIN);
        assert!(Pointer::parse(&min).is_err(), "abs of the minimum must not overflow");
    }

    #[test]
    fn every_action_round_trips_through_its_flat_form() {
        let mut drag = at("drag", 1, 2); drag.to_id = Some("0.4".into());
        let mut scroll = on("scroll", "0.3"); scroll.dx = Some(-4); scroll.unit = Some("pixels".into());
        for a in [at("click", 1, 2), at("double_click", 1, 2), at("triple_click", 1, 2), on("right_click", "0.7"), at("hover", 3, 4), drag, scroll] {
            let p = Pointer::parse(&a).unwrap();
            assert_eq!(p.args().kind, a.kind);
            assert_eq!(Pointer::parse(&p.args()), Ok(p), "{a:?}");
        }
        // JSON, as it travels
        let j = serde_json::to_value(Pointer::parse(&at("click", 1, 2)).unwrap().args()).unwrap();
        assert_eq!(j, serde_json::json!({"kind": "click", "x": 1, "y": 2}));
        let back: PointerArgs = serde_json::from_value(serde_json::json!({"kind": "scroll", "id": "0.1", "dy": 3})).unwrap();
        assert_eq!(Pointer::parse(&back).unwrap(), Pointer::Scroll { at: Spot::Element(ElementId("0.1".into())), dx: 0, dy: 3, unit: ScrollUnit::Lines });
    }

    #[test]
    fn element_ids_can_be_re_aimed() {
        let mut a = on("drag", "0.1"); a.to_x = Some(9); a.to_y = Some(9);
        let p = Pointer::parse(&a).unwrap();
        assert_eq!(p.map_elements(|id| format!("{id}.5")), Pointer::Drag { from: Spot::Element(ElementId("0.1.5".into())), to: pt(9, 9) });
        assert_eq!(p.spots().len(), 2);
        assert_eq!(Pointer::parse(&at("hover", 1, 1)).unwrap().map_elements(|_| unreachable!()), Pointer::Hover { at: pt(1, 1) });
    }

    #[test]
    fn the_audit_line_names_kind_and_place_only() {
        assert_eq!(Pointer::parse(&at("double_click", 5, 6)).unwrap().describe(), "pointer double_click (5, 6)");
        let mut s = on("scroll", "0.3"); s.dy = Some(4);
        assert_eq!(Pointer::parse(&s).unwrap().describe(), "pointer scroll 0.3 by dx 0 dy 4 lines");
    }

    // --- anchored targets: begin
    fn anchor(id: &str, rx: f64, ry: f64, margin: i32) -> Spot { Spot::Anchor(Anchor::new(ElementId(id.into()), rx, ry, margin).unwrap()) }
    fn anchored(kind: &str, id: &str, rx: f64, ry: f64) -> PointerArgs { PointerArgs { id: Some(id.into()), rx: Some(Fraction(rx)), ry: Some(Fraction(ry)), ..args(kind) } }
    fn b(x: i32, y: i32, w: i32, h: i32) -> Option<Bounds> { Some(Bounds::new(x, y, w, h)) }
    fn at_of(a: &Spot) -> &Anchor { match a { Spot::Anchor(a) => a, other => panic!("{other:?}") } }

    #[test]
    fn an_anchor_parses_for_every_kind_and_for_both_ends_of_a_drag() {
        assert_eq!(Pointer::parse(&anchored("click", "0.3", 0.72, 0.18)), Ok(Pointer::Click { at: anchor("0.3", 0.72, 0.18, 0), button: Button::Left, count: 1 }));
        assert_eq!(Pointer::parse(&anchored("right_click", "0.3", 0.0, 1.0)), Ok(Pointer::Click { at: anchor("0.3", 0.0, 1.0, 0), button: Button::Right, count: 1 }));
        assert_eq!(Pointer::parse(&anchored("hover", "0.3", 0.5, 0.5)), Ok(Pointer::Hover { at: anchor("0.3", 0.5, 0.5, 0) }));
        let mut s = anchored("scroll", "0.3", 0.5, 0.5); s.dy = Some(3); s.margin = Some(4);
        assert_eq!(Pointer::parse(&s), Ok(Pointer::Scroll { at: anchor("0.3", 0.5, 0.5, 4), dx: 0, dy: 3, unit: ScrollUnit::Lines }));
        // a drag along a slider track: both ends anchored in the same element
        let mut d = anchored("drag", "0.3", 0.1, 0.5);
        (d.to_id, d.to_rx, d.to_ry, d.to_margin) = (Some("0.3".into()), Some(Fraction(0.9)), Some(Fraction(0.5)), Some(2));
        assert_eq!(Pointer::parse(&d), Ok(Pointer::Drag { from: anchor("0.3", 0.1, 0.5, 0), to: anchor("0.3", 0.9, 0.5, 2) }));
        // an anchor at one end and anything else at the other
        let mut m = anchored("drag", "0.3", 0.1, 0.5); m.to_x = Some(40); m.to_y = Some(50);
        assert_eq!(Pointer::parse(&m), Ok(Pointer::Drag { from: anchor("0.3", 0.1, 0.5, 0), to: pt(40, 50) }));
        let mut e = at("drag", 1, 2); e.to_id = Some("0.4".into()); e.to_rx = Some(Fraction(0.2)); e.to_ry = Some(Fraction(0.8));
        assert_eq!(Pointer::parse(&e), Ok(Pointer::Drag { from: pt(1, 2), to: anchor("0.4", 0.2, 0.8, 0) }));
    }

    #[test]
    fn a_badly_formed_anchor_is_refused_at_either_end() {
        let bad = |f: &dyn Fn(&mut PointerArgs)| { let mut a = anchored("click", "0.3", 0.5, 0.5); f(&mut a); Pointer::parse(&a) };
        assert!(bad(&|a| a.rx = Some(Fraction(-0.01))).unwrap_err().contains("`rx`"));
        assert!(bad(&|a| a.ry = Some(Fraction(1.01))).unwrap_err().contains("`ry`"));
        for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 2.0, -1.0] {
            assert!(bad(&|a| a.rx = Some(Fraction(v))).is_err(), "rx {v}");
            assert!(bad(&|a| a.ry = Some(Fraction(v))).is_err(), "ry {v}");
        }
        assert!(bad(&|a| a.ry = None).unwrap_err().contains("both `rx` and `ry`"));
        assert!(bad(&|a| a.rx = None).unwrap_err().contains("both `rx` and `ry`"));
        assert!(bad(&|a| a.margin = Some(-1)).unwrap_err().contains("margin"));
        assert!(bad(&|a| a.margin = Some(MAX_MARGIN + 1)).unwrap_err().contains("margin"));
        assert!(bad(&|a| a.margin = Some(MAX_MARGIN)).is_ok());
        assert!(bad(&|a| a.id = None).unwrap_err().contains("go with an element id"));
        assert!(bad(&|a| { a.x = Some(1); a.y = Some(1); }).unwrap_err().contains("not both"));
        assert!(bad(&|a| a.id = Some("0.1\n".into())).is_err(), "the id is checked as any other");
        let mut only_margin = on("click", "0.3"); only_margin.margin = Some(3);
        assert!(Pointer::parse(&only_margin).unwrap_err().contains("both `rx` and `ry`"), "a margin alone is not an anchor");
        // the end of a drag is held to the same rules, and says it is the end
        let mut d = at("drag", 1, 2); d.to_id = Some("0.4".into()); d.to_rx = Some(Fraction(1.5)); d.to_ry = Some(Fraction(0.5));
        assert!(Pointer::parse(&d).unwrap_err().starts_with("the end:"));
        d.to_rx = Some(Fraction(0.5)); d.to_ry = None;
        assert!(Pointer::parse(&d).unwrap_err().starts_with("the end:"));
        let mut start = anchored("drag", "0.3", 2.0, 0.5); start.to_x = Some(1); start.to_y = Some(1);
        assert!(Pointer::parse(&start).unwrap_err().starts_with("the start:"));
        // the end's fields do not belong to anything but a drag; the start's anchor fields do not leak to it
        let mut c = anchored("click", "0.3", 0.5, 0.5); c.to_rx = Some(Fraction(0.5));
        assert!(Pointer::parse(&c).unwrap_err().contains("destination"));
        // the same anchor at both ends is not a drag
        let mut same = anchored("drag", "0.3", 0.5, 0.5);
        (same.to_id, same.to_rx, same.to_ry) = (Some("0.3".into()), Some(Fraction(0.5)), Some(Fraction(0.5)));
        assert!(Pointer::parse(&same).unwrap_err().contains("same"));
    }

    #[test]
    fn an_anchor_round_trips_through_its_flat_form_and_json() {
        let mut d = anchored("drag", "0.3", 0.123456, 0.5); d.margin = Some(3);
        (d.to_id, d.to_rx, d.to_ry) = (Some("0.3".into()), Some(Fraction(0.9)), Some(Fraction(0.25)));
        let mut sc = anchored("scroll", "0.9", 0.72, 0.18); sc.dy = Some(2);
        for a in [anchored("click", "0.3", 0.72, 0.18), anchored("hover", "0.3", 0.0, 1.0), d, sc] {
            let p = Pointer::parse(&a).unwrap();
            assert_eq!(Pointer::parse(&p.args()), Ok(p.clone()), "{a:?}");
            let j = serde_json::to_string(&p.args()).unwrap();
            let back: PointerArgs = serde_json::from_str(&j).unwrap();
            assert_eq!(Pointer::parse(&back), Ok(p), "{j}");
        }
        let j = serde_json::to_value(Pointer::parse(&anchored("click", "0.3", 0.72, 0.18)).unwrap().args()).unwrap();
        assert_eq!(j, serde_json::json!({"kind": "click", "id": "0.3", "rx": 0.72, "ry": 0.18}), "flat, and nothing extra when there is no margin");
        let wire: PointerArgs = serde_json::from_value(serde_json::json!({"kind": "click", "id": "0.3", "rx": 1, "ry": 0, "margin": 2})).unwrap();
        assert_eq!(Pointer::parse(&wire), Ok(Pointer::Click { at: anchor("0.3", 1.0, 0.0, 2), button: Button::Left, count: 1 }), "whole numbers are fine");
    }

    #[test]
    fn an_anchor_is_re_aimed_listed_and_described_like_an_element() {
        let mut a = anchored("drag", "0.1", 0.25, 0.5); a.to_x = Some(9); a.to_y = Some(9);
        let p = Pointer::parse(&a).unwrap();
        assert!(p.has_anchor() && !Pointer::parse(&at("click", 1, 1)).unwrap().has_anchor() && !Pointer::parse(&on("click", "0.1")).unwrap().has_anchor());
        let moved = p.map_elements(|id| format!("{id}.5"));
        let Pointer::Drag { from, .. } = &moved else { panic!() };
        assert_eq!((at_of(from).id.0.as_str(), at_of(from).rx(), at_of(from).ry()), ("0.1.5", 0.25, 0.5), "the id moves, the fractions stay");
        assert_eq!(p.spots()[0].element_id(), Some("0.1"));
        assert_eq!(p.spots()[1].element_id(), None);
        assert_eq!(p.describe(), "pointer drag 0.1 at 25%,50% to (9, 9)");
        let mut m = anchored("click", "0.2", 0.72, 0.18); m.margin = Some(5);
        assert_eq!(Pointer::parse(&m).unwrap().describe(), "pointer click 0.2 at 72%,18% margin 5");
    }

    #[test]
    fn resolving_replaces_anchors_by_points_and_stops_at_the_first_refusal() {
        let mut a = anchored("drag", "0.1", 0.0, 0.0); a.to_id = Some("0.2".into()); a.to_rx = Some(Fraction(1.0)); a.to_ry = Some(Fraction(1.0));
        let p = Pointer::parse(&a).unwrap();
        let r = p.resolve_anchors(|n| n.resolve(if n.id.0 == "0.1" { b(0, 0, 10, 10) } else { b(100, 100, 10, 10) })).unwrap();
        assert_eq!(r, Pointer::Drag { from: pt(0, 0), to: pt(109, 109) });
        let mut calls = 0;
        let r: Result<Pointer, AnchorError> = p.resolve_anchors(|_| { calls += 1; Err(AnchorError::ZeroSize) });
        assert_eq!((r, calls), (Err(AnchorError::ZeroSize), 1));
        // places that are not anchors are not asked about
        let plain = Pointer::parse(&on("click", "0.1")).unwrap();
        assert_eq!(plain.resolve_anchors(|_| -> Result<(i32, i32), ()> { unreachable!() }), Ok(plain));
    }

    #[test]
    fn an_anchor_resolves_inside_the_bounds_it_is_given() {
        // (bounds, rx, ry, margin) -> point, from the element's own corner and size
        let cases = [
            (b(100, 50, 200, 100), 0.0, 0.0, 0, Ok((100, 50))),
            (b(100, 50, 200, 100), 1.0, 1.0, 0, Ok((299, 149))),
            (b(100, 50, 200, 100), 0.5, 0.5, 0, Ok((200, 100))),
            (b(100, 50, 200, 100), 0.72, 0.18, 0, Ok((243, 68))),
            (b(100, 50, 200, 100), 0.0, 0.0, 10, Ok((110, 60))),
            (b(100, 50, 200, 100), 1.0, 1.0, 10, Ok((289, 139))),
            (b(100, 50, 200, 100), 0.5, 0.5, 49, Ok((200, 100))),
            (b(-400, -300, 80, 60), 0.5, 1.0, 0, Ok((-360, -241))),
            (b(7, 7, 1, 1), 1.0, 1.0, 0, Ok((7, 7))),
            (b(7, 7, 1, 1), 0.3, 0.9, 0, Ok((7, 7))),
            (b(0, 0, 0, 40), 0.5, 0.5, 0, Err(AnchorError::ZeroSize)),
            (b(0, 0, 40, 0), 0.5, 0.5, 0, Err(AnchorError::ZeroSize)),
            (b(0, 0, -5, 40), 0.5, 0.5, 0, Err(AnchorError::ZeroSize)),
            (None, 0.5, 0.5, 0, Err(AnchorError::NoBounds)),
            (b(0, 0, 20, 100), 0.5, 0.5, 10, Err(AnchorError::MarginTooLarge)),
            (b(0, 0, 21, 100), 0.5, 0.5, 10, Ok((10, 50))),
        ];
        for (bounds, rx, ry, margin, want) in cases {
            let a = Anchor::new(ElementId("0.1".into()), rx, ry, margin).unwrap();
            assert_eq!(a.resolve(bounds), want, "{bounds:?} {rx} {ry} margin {margin}");
        }
    }

    #[test]
    fn a_point_that_would_leave_the_element_or_the_screen_range_is_refused_not_clamped() {
        let a = |rx, ry| Anchor::new(ElementId("0.1".into()), rx, ry, 0).unwrap();
        // bounds a backend got wrong: so far out that no display holds them
        assert_eq!(a(0.5, 0.5).resolve(b(MAX_COORD, 0, 10, 10)), Err(AnchorError::OutsideElement));
        assert_eq!(a(0.5, 0.5).resolve(b(0, -MAX_COORD - 50, 10, 10)), Err(AnchorError::OutsideElement));
        assert_eq!(a(0.0, 0.0).resolve(b(MAX_COORD, MAX_COORD, 10, 10)), Ok((MAX_COORD, MAX_COORD)));
        // extreme numbers must not overflow or panic
        assert!(a(1.0, 1.0).resolve(b(i32::MAX - 5, i32::MAX - 5, i32::MAX, i32::MAX)).is_err());
        assert!(a(0.5, 0.5).resolve(b(i32::MIN, i32::MIN, i32::MAX, i32::MAX)).is_err());
        assert_eq!(Anchor::new(ElementId("0.1".into()), 0.5, 0.5, MAX_MARGIN).unwrap().resolve(b(0, 0, i32::MAX, i32::MAX)), Err(AnchorError::OutsideElement));
    }

    #[test]
    fn every_fraction_and_margin_lands_inside_the_element() {
        let boxes = [b(0, 0, 1, 1), b(3, 9, 2, 2), b(-50, 20, 7, 301), b(1000, 1000, 640, 480), b(10, 10, 50_000, 3)];
        let mut n = 0;
        for bounds in boxes {
            let bb = bounds.unwrap();
            for margin in [0, 1, 2, 7] {
                for i in 0..=40 {
                    for j in 0..=40 {
                        let a = Anchor::new(ElementId("0.1".into()), f64::from(i) / 40.0, f64::from(j) / 40.0, margin).unwrap();
                        match a.resolve(bounds) {
                            Ok((x, y)) => {
                                n += 1;
                                assert!(bb.contains(x, y), "{bb:?} {i}/40 {j}/40 margin {margin} -> ({x}, {y})");
                                assert!(x >= bb.x + margin && y >= bb.y + margin && x < bb.x + bb.w - margin && y < bb.y + bb.h - margin, "the margin is kept clear: ({x}, {y}) in {bb:?} margin {margin}");
                            }
                            Err(e) => assert_eq!(e, AnchorError::MarginTooLarge, "{bb:?} margin {margin}"),
                        }
                    }
                }
            }
        }
        assert!(n > 5_000, "{n}");
    }

    #[test]
    fn each_refusal_has_a_code_and_a_reason() {
        for (e, code) in [(AnchorError::Gone, "not_found"), (AnchorError::NoBounds, "unsupported"), (AnchorError::ZeroSize, "invalid_input"), (AnchorError::MarginTooLarge, "invalid_input"), (AnchorError::OutsideElement, "invalid_input")] {
            assert_eq!(e.code().as_str(), code);
            assert!(e.explain().starts_with("the "), "{e:?}");
        }
    }
    // --- anchored targets: end
}
