use deskhand_core::{FakePlatform, Node};

/// Same app, different UI. `Shifted` models the UI changing under a recorded script:
/// extra chrome is inserted (so positional ids move) and, in forms, fields swap places.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Normal,
    /// The UI is different from the start.
    Shifted,
    /// The UI is as expected until the agent's first action, then changes underneath it.
    Drift,
}

impl Variant {
    pub fn name(self) -> &'static str {
        match self { Variant::Normal => "normal", Variant::Shifted => "shifted", Variant::Drift => "drift" }
    }
}

pub const APP: &str = "Pages";

fn group(title: &str) -> Node { Node::new("", "AXGroup").with_title(title) }
fn button(title: &str) -> Node { Node::new("", "AXButton").with_title(title) }
fn field(title: &str) -> Node { Node::new("", "AXTextField").with_title(title).with_value("") }
fn editor() -> Node { Node::new("", "AXTextArea").with_title("Body").with_value("") }
fn window(title: &str, children: Vec<Node>) -> Node { Node::new("", "AXWindow").with_title(title).with_children(children) }

fn app(windows: Vec<Node>) -> Node {
    Node::new("", "AXApplication").with_title(APP).with_children(windows)
}

/// Build the fake app for a scenario name + variant. Unknown names are `None`.
pub fn build_platform(scenario: &str, variant: Variant) -> Option<FakePlatform> {
    let shifted = variant == Variant::Shifted;
    let banner = || group("Banner");

    let (mut tree, effects): (Node, Vec<(&str, &str, &str)>) = match scenario {
        // one window, one editor
        "notes" => {
            let mut kids = vec![editor()];
            if shifted { kids.insert(0, banner()); }
            (app(vec![window("Notes", kids)]), vec![])
        }
        // a form: two fields, a status area, Submit fills the status
        "form" => {
            let mut fields = vec![field("Name"), field("Email")];
            if shifted { fields.reverse(); fields.insert(0, banner()); }
            let mut kids = fields;
            kids.push(Node::new("", "AXTextArea").with_title("Status").with_value(""));
            kids.push(button("Submit"));
            (app(vec![window("Sign up", kids)]), vec![("Submit", "Status", "OK")])
        }
        // a toolbar; Stamp appends a marker to the editor
        "stamp" => {
            let mut bar = vec![button("Bold"), button("Italic"), button("Stamp")];
            if shifted { bar.insert(0, button("Undo")); }
            (app(vec![window("Doc", vec![group("Toolbar").with_children(bar), editor()])]), vec![("Stamp", "Body", "[stamp]")])
        }
        // two windows; the editor lives in the second
        "windows" => {
            let mut wins = vec![window("Inspector", vec![group("Info")]), window("Doc", vec![editor()])];
            if shifted { wins.insert(0, window("Palette", vec![button("Color")])); }
            (app(wins), vec![])
        }
        _ => return None,
    };
    tree.assign_ids();

    let mut p = FakePlatform::with_tree(APP, tree);
    for (button, target, text) in effects {
        p = p.on_click_named(button, target, text); // by title, so it still works when ids move
    }
    if variant == Variant::Drift {
        // after the first action, extra chrome appears at the top and every id below it moves down
        let windows = scenario == "windows";
        p = p.drift_after(1, move |t| {
            let extra = if windows { window("Palette", vec![button("Color")]) } else { group("Banner") };
            match t.children.first_mut() {
                Some(first) if !windows => first.children.insert(0, extra),
                _ => t.children.insert(0, extra),
            }
            t.assign_ids();
        });
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::Platform;

    #[test]
    fn every_scenario_builds_in_both_variants_with_consistent_ids() {
        for s in ["notes", "form", "stamp", "windows"] {
            for v in [Variant::Normal, Variant::Shifted, Variant::Drift] {
                let p = build_platform(s, v).unwrap_or_else(|| panic!("{s}"));
                let t = p.tree(APP).unwrap();
                fn check(n: &Node, id: String) {
                    assert_eq!(n.id, id);
                    for (i, c) in n.children.iter().enumerate() { check(c, deskhand_core::child_id(&id, i)); }
                }
                check(&t, String::new());
            }
        }
        assert!(build_platform("nope", Variant::Normal).is_none());
    }

    #[test]
    fn shifting_really_moves_the_ids() {
        let find = |v| build_platform("notes", v).unwrap().tree(APP).unwrap().find("AXTextArea", None).unwrap().id.clone();
        assert_eq!(find(Variant::Normal), "0.0");
        assert_eq!(find(Variant::Shifted), "0.1");
    }
}
