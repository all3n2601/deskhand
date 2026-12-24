//! AT-SPI role *names* (what `GetRoleName` returns, e.g. "push button") to our roles.
//! The bus is asked for the numeric role first (`GetRole`, what libatspi and `Cache.GetItems` use) and the
//! number is turned into the specification's name by `role_name_from_id`; a number the table does not know
//! falls back to `GetRoleName`. GTK4 answers `GetRoleName` with GTK's own names, not the specification's.

/// Map an AT-SPI2 `AtspiRole` enum value (returned as `u32` by `org.a11y.atspi.Cache.GetItems`)
/// to the role name string used by `ax_role` and `model.rs`.
/// Unknown role ids map to `""` (`AXGroup`).
pub fn role_name_from_id(id: u32) -> &'static str {
    match id {
        2 => "alert",
        7 => "check box",
        8 => "check menu item",
        9 => "color chooser",
        10 => "column header",
        11 => "combo box",
        16 => "dialog",
        19 => "file chooser",
        20 => "filler",
        22 => "font chooser",
        23 => "frame",
        26 => "icon",
        27 => "image",
        29 => "label",
        31 => "list",
        32 => "list item",
        33 => "menu",
        34 => "menu bar",
        35 => "menu item",
        37 => "page tab",
        38 => "page tab list",
        39 => "panel",
        40 => "password text",
        41 => "popup menu",
        42 => "progress bar",
        43 => "push button",
        44 => "radio button",
        45 => "radio menu item",
        47 => "row header",
        48 => "scroll bar",
        49 => "scroll pane",
        50 => "separator",
        51 => "slider",
        52 => "spin button",
        53 => "split pane",
        54 => "status bar",
        55 => "table",
        56 => "table cell",
        57 => "table column header",
        58 => "table row header",
        59 => "tearoff menu item",
        60 => "terminal",
        61 => "text",
        62 => "toggle button",
        63 => "tool bar",
        64 => "tool tip",
        65 => "tree",
        66 => "tree table",
        68 => "viewport",
        69 => "window",
        71 => "header",
        72 => "footer",
        73 => "paragraph",
        75 => "application",
        79 => "entry",
        81 => "caption",
        82 => "document frame",
        83 => "heading",
        85 => "section",
        87 => "form",
        88 => "link",
        90 => "table row",
        91 => "tree item",
        94 => "document text",
        95 => "document web", // a web page: Chromium, WebKit, Gecko (R2.2 leaves apps that show one unscoped)
        96 => "document email",
        98 => "list box",
        100 => "image map",
        116 => "static",
        _ => "",
    }
}

pub fn ax_role(role_name: &str, multi_line: bool) -> &'static str {
    match role_name {
        "application" => "AXApplication",
        "frame" | "window" | "dialog" | "alert" | "file chooser" | "color chooser" | "font chooser" => "AXWindow",
        // newer at-spi2 stacks say "button"; older ones "push button" (seen in CI against GTK3 on Ubuntu)
        "button" | "push button" | "toggle button" => "AXButton",
        "check box" | "check menu item" => "AXCheckBox",
        "radio button" | "radio menu item" => "AXRadioButton",
        "entry" | "password text" | "spin button" => "AXTextField",
        // GTK reports both single- and multi-line text as "text"; the MULTI_LINE state tells them apart
        "text" | "terminal" | "document text" | "document frame" | "document email" => {
            if multi_line || role_name != "text" { "AXTextArea" } else { "AXTextField" }
        }
        "label" | "static" | "paragraph" | "caption" | "footer" | "header" => "AXStaticText",
        "heading" => "AXHeading",
        "link" => "AXLink",
        "image" | "icon" | "image map" => "AXImage",
        "combo box" => "AXPopUpButton",
        "slider" => "AXSlider",
        "menu bar" => "AXMenuBar",
        "menu" | "popup menu" => "AXMenu",
        "menu item" | "tearoff menu item" => "AXMenuItem",
        "list" | "list box" | "tree" => "AXList",
        "list item" | "tree item" => "AXGroup",
        "table" | "tree table" => "AXTable",
        "scroll pane" | "viewport" => "AXScrollArea",
        "scroll bar" => "AXScrollBar",
        _ => "AXGroup", // panel, filler, tool bar, separator, ...: structure with no behaviour of its own
    }
}

/// Whether this element is a modal dialog: one the rest of the application cannot be used under until it is dismissed
/// (R2.2). That is a dialog, alert, file chooser or colour/font chooser whose `MODAL` state is on, wherever it sits (a web
/// page's `<dialog>` is inside the page), and a top-level `frame` or `window` with `MODAL` on (`depth` 1, directly under the
/// application: GTK4's plain modal `Gtk.Window` is a `window`, not a `dialog`). A dialog that is not modal (a find bar, a tool
/// palette) leaves the window under it usable and is just another window; a `window` below the top level is never one. Menus and
/// popup menus are not dialogs here: the compact read closes them (`include_menus` opens them), which is their scoping.
pub fn is_modal_dialog(role_name: &str, states: &[u32], depth: usize) -> bool {
    let like = matches!(role_name, "dialog" | "alert" | "file chooser" | "color chooser" | "font chooser")
        || (depth == 1 && matches!(role_name, "frame" | "window"));
    like && has_state(states, STATE_MODAL)
}

/// Test a bit of an AT-SPI state set (`GetState` returns the bits as an array of u32 words).
pub fn has_state(words: &[u32], bit: u32) -> bool {
    words.get((bit / 32) as usize).is_some_and(|w| w & (1 << (bit % 32)) != 0)
}

// Indices from the AT-SPI `StateType` enumeration.
pub const STATE_ACTIVE: u32 = 1;
pub const STATE_DEFUNCT: u32 = 6;
pub const STATE_FOCUSED: u32 = 12;
pub const STATE_MODAL: u32 = 16;
pub const STATE_MULTI_LINE: u32 = 17;
pub const STATE_SHOWING: u32 = 25;
pub const STATE_EDITABLE: u32 = 7;
pub const STATE_CHECKED: u32 = 4;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_roles_map_to_the_shared_vocabulary() {
        for (name, want) in [
            ("push button", "AXButton"), ("button", "AXButton"), ("toggle button", "AXButton"), ("check box", "AXCheckBox"), ("radio button", "AXRadioButton"),
            ("entry", "AXTextField"), ("password text", "AXTextField"), ("frame", "AXWindow"), ("dialog", "AXWindow"),
            ("label", "AXStaticText"), ("link", "AXLink"), ("heading", "AXHeading"), ("combo box", "AXPopUpButton"),
            ("menu bar", "AXMenuBar"), ("menu item", "AXMenuItem"), ("application", "AXApplication"), ("scroll pane", "AXScrollArea"),
            ("panel", "AXGroup"), ("filler", "AXGroup"), ("something new", "AXGroup"),
        ] {
            assert_eq!(ax_role(name, false), want, "{name}");
        }
    }

    #[test]
    fn gtk_text_is_a_field_or_an_area_by_its_line_state() {
        assert_eq!(ax_role("text", false), "AXTextField");
        assert_eq!(ax_role("text", true), "AXTextArea");
        assert_eq!(ax_role("terminal", false), "AXTextArea");
        assert_eq!(ax_role("document text", false), "AXTextArea");
    }

    #[test]
    fn only_a_modal_dialog_like_window_is_a_modal_dialog() {
        let modal = [1 << STATE_MODAL | 1 << STATE_SHOWING];
        let plain = [1 << STATE_SHOWING];
        for role in ["dialog", "alert", "file chooser", "color chooser", "font chooser"] {
            for depth in [1, 3] {
                assert!(is_modal_dialog(role, &modal, depth), "{role} at {depth}");
            }
            assert!(!is_modal_dialog(role, &plain, 1), "{role} that is not modal leaves the window under it usable");
        }
        for role in ["frame", "window"] {
            assert!(is_modal_dialog(role, &modal, 1), "a top-level {role} that is modal blocks the app's other windows");
            assert!(!is_modal_dialog(role, &modal, 2), "a {role} below the top level is never taken for a dialog");
            assert!(!is_modal_dialog(role, &plain, 1));
        }
        for role in ["popup menu", "menu", "push button", "panel", ""] {
            assert!(!is_modal_dialog(role, &modal, 1), "{role} is not a dialog even if something marks it modal");
        }
        assert!(!is_modal_dialog("dialog", &[], 1));
    }

    #[test]
    fn state_bits_span_two_words() {
        let s = [1 << 7 | 1 << 25, 1 << 1]; // EDITABLE, SHOWING, and bit 33
        assert!(has_state(&s, STATE_EDITABLE) && has_state(&s, STATE_SHOWING));
        assert!(!has_state(&s, STATE_MULTI_LINE));
        assert!(has_state(&s, 33));
        assert!(!has_state(&s, 200), "bits beyond the array are simply not set");
        assert!(!has_state(&[], 0));
    }

    #[test]
    fn role_ids_from_cache_match_role_names() {
        assert_eq!(role_name_from_id(40), "password text");
        assert_eq!(role_name_from_id(75), "application");
        assert_eq!(role_name_from_id(95), "document web");
        assert_eq!(role_name_from_id(94), "document text");
        assert_eq!(role_name_from_id(23), "frame");
        assert_eq!(role_name_from_id(43), "push button");
        assert_eq!(role_name_from_id(7), "check box");
        assert_eq!(role_name_from_id(61), "text");
        // the AT-SPI2 enum (atspi-constants.h), checked against `ax_role`'s names
        for (id, name) in [(37, "page tab"), (38, "page tab list"), (42, "progress bar"), (50, "separator"), (63, "tool bar"), (64, "tool tip")] {
            assert_eq!(role_name_from_id(id), name);
        }
        assert_eq!(role_name_from_id(79), "entry");
        assert_eq!(role_name_from_id(49), "scroll pane");
        // Verified against gi.repository.Atspi.Role on Ubuntu 24.04 CI.
        assert_eq!(role_name_from_id(10), "column header");
        assert_eq!(role_name_from_id(20), "filler");
        assert_eq!(role_name_from_id(39), "panel");
        assert_eq!(role_name_from_id(47), "row header");
        assert_eq!(role_name_from_id(56), "table cell");
        assert_eq!(role_name_from_id(57), "table column header");
        assert_eq!(role_name_from_id(58), "table row header");
        assert_eq!(role_name_from_id(90), "table row");
        assert_eq!(role_name_from_id(91), "tree item");
        assert_eq!(ax_role(role_name_from_id(40), false), "AXTextField");
        assert_eq!(ax_role(role_name_from_id(61), true), "AXTextArea");
        assert_eq!(ax_role(role_name_from_id(9999), false), "AXGroup");
    }
}
