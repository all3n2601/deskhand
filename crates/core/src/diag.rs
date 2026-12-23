//! Diagnostics attached to suspicious reads and `unavailable` results (R4.9).
//!
//! Pure helpers that detect empty or near-empty trees and truncated visible-row reads,
//! and format short, plain-sentence `note` strings naming the likely cause and one fix step.
//! Normal healthy reads get no note at all so output size does not grow.

use crate::Node;

/// Why a read of a running app came back empty or near-empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyTreeCause {
    /// Accessibility permission is missing or inactive for the process running deskhand.
    MissingAccessibility,
    /// Electron or Chromium app needs the manual-accessibility opt-in.
    ElectronOptIn,
    /// App is running under another user account or higher/different integrity level.
    OtherAccountOrIntegrity,
    /// App's window is minimized.
    WindowMinimized,
}

/// Note attached when a read was cut off by the visible-rows rule (`AXVisibleRows`).
pub const VISIBLE_ROWS_NOTE: &str =
    "only visible rows were read; more rows are hidden. Pass include_menus=true or scroll to see the rest.";

/// Note attached when a read was cut off by dialog scoping (`AXSheet` / `AXPopover`).
pub const DIALOG_SCOPED_NOTE: &str =
    "dialog open: only it is shown; the rest is hidden until it is dismissed. Pass include_menus=true to see everything.";

/// Short, plain diagnostic naming the likely cause and one fix step for an empty or near-empty tree.
pub fn empty_tree_note(cause: EmptyTreeCause) -> &'static str {
    match cause {
        EmptyTreeCause::MissingAccessibility => {
            "empty tree: Accessibility permission is missing. Enable Accessibility for the app running deskhand and restart it, or run deskhand doctor."
        }
        EmptyTreeCause::ElectronOptIn => {
            "empty tree: Electron/Chromium app needs manual accessibility enabled. Re-read after it loads, or start the app with --force-renderer-accessibility."
        }
        EmptyTreeCause::OtherAccountOrIntegrity => {
            "empty tree: app is on another account or higher integrity level. Run deskhand as the same user and privilege level as the app."
        }
        EmptyTreeCause::WindowMinimized => {
            "empty tree: window is minimized. Restore the window with manage_window restore or activate_app, then read again."
        }
    }
}

/// Append `note` to `node.note`, keeping any existing note and avoiding duplicates.
pub fn append_note(node: &mut Node, note: &str) {
    node.note = Some(match node.note.take() {
        Some(n) if n.contains(note) => n,
        Some(n) => format!("{n}; {note}"),
        None => note.to_string(),
    });
}

fn is_window_chrome_button(n: &Node) -> bool {
    if n.role != "AXButton" || !n.children.is_empty() || n.value.is_some() {
        return false;
    }
    let t = n.title.trim().to_ascii_lowercase();
    matches!(
        t.as_str(),
        "close"
            | "close button"
            | "minimize"
            | "minimize button"
            | "minimise"
            | "minimise button"
            | "zoom"
            | "zoom button"
            | "full screen"
            | "full screen button"
            | "fullscreen"
    )
}

fn collect_non_menu<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
    for c in &node.children {
        if c.role == "AXMenuBar" {
            continue;
        }
        out.push(c);
        collect_non_menu(c, out);
    }
}

/// True when the tree has no children, only a menu bar, or only bare window shells with no content controls.
pub fn is_empty_or_near_empty(node: &Node) -> bool {
    if node.children.is_empty() {
        return true;
    }
    let mut non_menu = Vec::new();
    collect_non_menu(node, &mut non_menu);
    if non_menu.is_empty() {
        return true;
    }
    non_menu
        .iter()
        .all(|n| (n.role == "AXWindow" && n.value.is_none()) || is_window_chrome_button(n))
}

/// Attach `VISIBLE_ROWS_NOTE` to any list/table/outline cut off by the visible-rows rule (`collapsed > 0`).
pub fn attach_visible_rows_notes(node: &mut Node) {
    if matches!(node.role.as_str(), "AXOutline" | "AXTable" | "AXList") && node.collapsed > 0 {
        append_note(node, VISIBLE_ROWS_NOTE);
    }
    for c in &mut node.children {
        attach_visible_rows_notes(c);
    }
}

/// Heuristic for Electron/Chromium apps that may keep accessibility off until opted in.
pub fn looks_like_chromium_app(app: &str) -> bool {
    let low = app.trim().to_ascii_lowercase();
    let stem = low
        .strip_suffix(".exe")
        .or_else(|| low.strip_suffix(".app"))
        .unwrap_or(&low);
    matches!(
        stem,
        "electron"
            | "chrome"
            | "google chrome"
            | "chromium"
            | "msedge"
            | "microsoft edge"
            | "brave"
            | "brave browser"
            | "arc"
            | "vivaldi"
            | "opera"
            | "code"
            | "visual studio code"
            | "cursor"
            | "slack"
            | "discord"
            | "teams"
            | "msteams"
            | "microsoft teams"
            | "obsidian"
            | "notion"
            | "figma"
            | "postman"
            | "spotify"
            | "t3 code"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Capability, ElementId, Engine, ErrorCode, FakePlatform, Policy, TreeRead};

    fn empty_app() -> Node {
        Node::new("", "AXApplication").with_title("App")
    }

    fn menu_only_app() -> Node {
        Node::new("", "AXApplication").with_title("App").with_children(vec![
            Node::new("0", "AXMenuBar").with_children(vec![
                Node::new("0.0", "AXMenuBarItem").with_title("File"),
            ]),
        ])
    }

    fn bare_window_app() -> Node {
        Node::new("", "AXApplication").with_title("App").with_children(vec![
            Node::new("0", "AXWindow").with_title("Main"),
        ])
    }

    fn chrome_only_window_app() -> Node {
        Node::new("", "AXApplication").with_title("App").with_children(vec![
            Node::new("0", "AXWindow").with_title("Main").with_children(vec![
                Node::new("0.0", "AXButton").with_title("close button"),
                Node::new("0.1", "AXButton").with_title("minimize button"),
                Node::new("0.2", "AXButton").with_title("full screen button"),
            ]),
        ])
    }

    fn long_list_app(rows: usize) -> Node {
        let mut t = Node::new("", "AXApplication").with_title("App").with_children(vec![
            Node::new("0", "AXWindow").with_title("Files").with_children(vec![
                Node::new("0.0", "AXTable").with_children(
                    (0..rows)
                        .map(|i| {
                            Node::new("", "AXRow").with_children(vec![
                                Node::new("", "AXStaticText").with_value(format!("Row {i}")),
                            ])
                        })
                        .collect(),
                ),
            ]),
        ]);
        t.assign_ids();
        t
    }

    fn sheet_app() -> Node {
        let mut t = Node::new("", "AXApplication").with_title("App").with_children(vec![
            Node::new("0", "AXWindow").with_title("Doc").with_children(vec![
                Node::new("0.0", "AXButton").with_title("Save"),
                Node::new("0.1", "AXSheet").with_title("Confirm").with_children(vec![
                    Node::new("0.1.0", "AXButton").with_title("OK"),
                ]),
            ]),
        ]);
        t.assign_ids();
        t
    }

    #[test]
    fn empty_and_near_empty_trees_attach_exact_diagnostic_note_for_each_cause() {
        let causes = [
            (EmptyTreeCause::MissingAccessibility, empty_tree_note(EmptyTreeCause::MissingAccessibility)),
            (EmptyTreeCause::ElectronOptIn, empty_tree_note(EmptyTreeCause::ElectronOptIn)),
            (EmptyTreeCause::OtherAccountOrIntegrity, empty_tree_note(EmptyTreeCause::OtherAccountOrIntegrity)),
            (EmptyTreeCause::WindowMinimized, empty_tree_note(EmptyTreeCause::WindowMinimized)),
        ];
        let shapes = [
            ("empty", empty_app as fn() -> Node),
            ("menu-only", menu_only_app as fn() -> Node),
            ("bare-window", bare_window_app as fn() -> Node),
            ("chrome-only", chrome_only_window_app as fn() -> Node),
        ];
        for (cause, want_note) in causes {
            for (shape_name, make_tree) in &shapes {
                let p = FakePlatform::with_tree("App", make_tree()).with_empty_tree_cause(cause);
                let mut e = Engine::new(p, Policy::deny(vec![]));
                let tree = e.tree_view("App", false).unwrap();
                assert_eq!(
                    tree.note.as_deref(),
                    Some(want_note),
                    "cause={cause:?} shape={shape_name}"
                );
            }
        }
        // Electron detected via Platform::is_electron when empty_tree_cause is None
        let p = FakePlatform::with_tree("App", empty_app()).with_electron(true);
        let mut e = Engine::new(p, Policy::deny(vec![]));
        let tree = e.tree_view("App", false).unwrap();
        assert_eq!(
            tree.note.as_deref(),
            Some(empty_tree_note(EmptyTreeCause::ElectronOptIn))
        );
    }

    #[test]
    fn unavailable_results_surface_the_platforms_unavailable_detail() {
        let detail = "AT-SPI bus is not running. Check $DBUS_SESSION_BUS_ADDRESS and run deskhand doctor.";
        let p = FakePlatform::new("App").with_unavailable(detail);
        let mut e = Engine::new(p, Policy::deny(vec![]));
        assert_eq!(e.tree_view("App", false).unwrap_err(), ErrorCode::Unavailable);
        assert_eq!(e.take_detail().as_deref(), Some(detail));

        assert_eq!(
            e.act("App", &Action::Click(ElementId("0.0".into()))).unwrap_err(),
            ErrorCode::Unavailable
        );
        assert_eq!(e.take_detail().as_deref(), Some(detail));

        assert_eq!(e.apps().unwrap_err(), ErrorCode::Unavailable);
        assert_eq!(e.take_detail().as_deref(), Some(detail));

        assert_eq!(
            e.capability(&Capability::Screenshot { app: "App".into(), max_side: None }).unwrap_err(),
            ErrorCode::Unavailable
        );
        assert_eq!(e.take_detail().as_deref(), Some(detail));
    }

    #[test]
    fn visible_rows_and_dialog_scoping_attach_exact_notes_and_menus_true_shows_the_rest() {
        // Visible-rows rule
        let p = FakePlatform::with_tree("App", long_list_app(30)).with_visible_rows_limit(5);
        let mut e = Engine::new(p, Policy::deny(vec![]));
        let compact = e.tree_view("App", false).unwrap();
        let table = compact.find("AXTable", None).unwrap();
        assert_eq!(table.collapsed, 25);
        assert_eq!(table.note.as_deref(), Some(VISIBLE_ROWS_NOTE));
        assert!(compact.note.is_none());

        let full = e.tree_view("App", true).unwrap();
        let full_table = full.find("AXTable", None).unwrap();
        assert_eq!((full_table.children.len(), full_table.collapsed), (30, 0));
        assert_eq!(full_table.note, None);

        // Dialog scoping
        let p = FakePlatform::with_tree("App", sheet_app());
        let mut e = Engine::new(p, Policy::deny(vec![]));
        let scoped = e.tree_view("App", false).unwrap();
        let sheet = scoped.find("AXSheet", Some("Confirm")).unwrap();
        assert_eq!(sheet.note.as_deref(), Some(DIALOG_SCOPED_NOTE));
        assert!(scoped.find("AXButton", Some("Save")).is_none());

        let full = e.tree_view("App", true).unwrap();
        assert!(full.find("AXButton", Some("Save")).is_some());
        assert_eq!(full.find("AXSheet", Some("Confirm")).unwrap().note, None);
    }

    #[test]
    fn a_long_list_inside_a_dialog_the_read_was_cut_down_to_still_says_its_rows_are_hidden() {
        let mut t = Node::new("", "AXApplication").with_title("App").with_children(vec![
            Node::new("0", "AXWindow").with_title("Doc").with_children(vec![Node::new("0.0", "AXButton").with_title("Save")]),
            Node::new("1", "AXWindow").with_title("Open").with_modal().with_children(vec![
                Node::new("1.0", "AXTable").with_children((0..30).map(|i| Node::new("", "AXRow").with_children(vec![Node::new("", "AXStaticText").with_value(format!("File {i}"))])).collect()),
                Node::new("1.1", "AXButton").with_title("Cancel"),
            ]),
        ]);
        t.assign_ids();
        let mut e = Engine::new(FakePlatform::with_tree("App", t).with_visible_rows_limit(5), Policy::deny(vec![]));
        let scoped = e.tree_view("App", false).unwrap();
        assert!(scoped.find("AXButton", Some("Save")).is_none(), "scoped to the dialog");
        let table = scoped.find("AXTable", None).unwrap();
        assert_eq!(table.collapsed, 25);
        assert_eq!(table.note.as_deref(), Some(VISIBLE_ROWS_NOTE), "the list in the dialog says its rows were cut");
        assert_eq!(scoped.find("AXWindow", Some("Open")).unwrap().note.as_deref(), Some(DIALOG_SCOPED_NOTE));
    }

    #[test]
    fn a_password_field_inside_a_dialog_stays_masked_in_the_scoped_read() {
        let mut t = Node::new("", "AXApplication").with_title("App").with_children(vec![
            Node::new("0", "AXWindow").with_title("Doc"),
            Node::new("1", "AXWindow").with_title("Sign in").with_modal().with_children(vec![
                Node::new("1.0", "AXTextField").with_title("Password").with_value("hunter2"),
                Node::new("1.1", "AXTextField").with_title("User").with_value("ada"),
            ]),
        ]);
        t.assign_ids();
        let mut e = Engine::new(FakePlatform::with_tree("App", t), Policy::deny(vec![]));
        let scoped = e.tree_view("App", false).unwrap();
        let text = scoped.render();
        assert!(text.contains("dialog open"), "{text}");
        assert!(!text.contains("hunter2"), "the secret is never printed: {text}");
        assert!(text.contains("(secret)") && text.contains("\"ada\""), "{text}");
    }

    #[test]
    fn a_normal_healthy_read_adds_no_note_at_all() {
        fn all_notes(n: &Node) -> Vec<&str> {
            let mut out: Vec<&str> = n.note.as_deref().into_iter().collect();
            for c in &n.children {
                out.extend(all_notes(c));
            }
            out
        }
        // Normal healthy read adds no note at all
        let mut e = Engine::new(FakePlatform::new("App"), Policy::deny(vec![]));
        let TreeRead::Full { tree, .. } = e.tree_read("App", false, None).unwrap() else {
            panic!("expected full read");
        };
        assert!(all_notes(&tree).is_empty(), "healthy read must add no note: {:?}", all_notes(&tree));
        let json = serde_json::to_string(&tree).unwrap();
        assert!(!json.contains("\"note\""), "{json}");
        let view = tree.render_view();
        assert!(!view.contains(" -- "), "{view}");

        // A healthy non-empty Electron app gets no empty-tree diagnostic either
        let mut e = Engine::new(FakePlatform::new("App").with_electron(true), Policy::deny(vec![]));
        let tree = e.tree_view("App", false).unwrap();
        assert!(all_notes(&tree).is_empty(), "healthy Electron tree_view must add no note: {:?}", all_notes(&tree));
    }
}
