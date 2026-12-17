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
use crate::ElementId;
use serde::{Deserialize, Serialize};

/// Coordinates beyond this are refused: no display is that large, so it is a mistake or an attack.
pub const MAX_COORD: i32 = 100_000;
/// The most one scroll may move, per axis, in lines or in pixels.
pub const MAX_SCROLL_LINES: i32 = 200;
pub const MAX_SCROLL_PIXELS: i32 = 5_000;

/// Where a pointer action happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spot {
    /// A screen point, in points, top-left origin (the space of `Node.bounds`).
    Point { x: i32, y: i32 },
    /// The centre of an element's bounds, read by the backend when it acts.
    Element(ElementId),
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
}

fn spot(id: &Option<String>, x: Option<i32>, y: Option<i32>, what: &str) -> Result<Spot, String> {
    match (id, x, y) {
        (Some(id), None, None) => {
            if id.is_empty() || id.len() > 200 || id.chars().any(char::is_control) { return Err(format!("{what}: not an element id")); }
            Ok(Spot::Element(ElementId(id.clone())))
        }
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
        let has_to = a.to_id.is_some() || a.to_x.is_some() || a.to_y.is_some();
        let has_scroll = a.dx.is_some() || a.dy.is_some() || a.unit.is_some();
        let kind = a.kind.as_str();
        let no_extras = |to: bool, scroll: bool| -> Result<(), String> {
            if to && has_to { return Err(format!("{kind} has no destination (`to_id`, `to_x`, `to_y` are for drag)")); }
            if scroll && has_scroll { return Err(format!("{kind} has no amount (`dx`, `dy`, `unit` are for scroll)")); }
            Ok(())
        };
        let at = || spot(&a.id, a.x, a.y, "the place");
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
                let from = spot(&a.id, a.x, a.y, "the start")?;
                let to = spot(&a.to_id, a.to_x, a.to_y, "the end")?;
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
        let place = |s: &Spot, id: &mut Option<String>, x: &mut Option<i32>, y: &mut Option<i32>| match s {
            Spot::Point { x: px, y: py } => { *x = Some(*px); *y = Some(*py); }
            Spot::Element(ElementId(e)) => *id = Some(e.clone()),
        };
        match self {
            Pointer::Click { at, .. } | Pointer::Hover { at } => place(at, &mut a.id, &mut a.x, &mut a.y),
            Pointer::Drag { from, to } => {
                place(from, &mut a.id, &mut a.x, &mut a.y);
                place(to, &mut a.to_id, &mut a.to_x, &mut a.to_y);
            }
            Pointer::Scroll { at, dx, dy, unit } => {
                place(at, &mut a.id, &mut a.x, &mut a.y);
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
            p => p.clone(),
        };
        match self {
            Pointer::Click { at, button, count } => Pointer::Click { at: m(at), button: *button, count: *count },
            Pointer::Hover { at } => Pointer::Hover { at: m(at) },
            Pointer::Drag { from, to } => { let from = m(from); Pointer::Drag { from, to: m(to) } }
            Pointer::Scroll { at, dx, dy, unit } => Pointer::Scroll { at: m(at), dx: *dx, dy: *dy, unit: *unit },
        }
    }

    /// A line for the audit log and the trace: kind and place, never anything an app said.
    pub fn describe(&self) -> String {
        let place = |s: &Spot| match s {
            Spot::Point { x, y } => format!("({x}, {y})"),
            Spot::Element(ElementId(id)) => id.clone(),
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
}
