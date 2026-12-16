//! AT-SPI role *names* (what `GetRoleName` returns, e.g. "push button") to our roles.
//! Names, not numbers: the names are part of the AT-SPI specification and we never have to trust
//! a hand-copied numeric table.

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

/// Test a bit of an AT-SPI state set (`GetState` returns the bits as an array of u32 words).
pub fn has_state(words: &[u32], bit: u32) -> bool {
    words.get((bit / 32) as usize).is_some_and(|w| w & (1 << (bit % 32)) != 0)
}

// Indices from the AT-SPI `StateType` enumeration.
pub const STATE_ACTIVE: u32 = 1;
pub const STATE_DEFUNCT: u32 = 6;
pub const STATE_FOCUSED: u32 = 12;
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
    fn state_bits_span_two_words() {
        let s = [1 << 7 | 1 << 25, 1 << 1]; // EDITABLE, SHOWING, and bit 33
        assert!(has_state(&s, STATE_EDITABLE) && has_state(&s, STATE_SHOWING));
        assert!(!has_state(&s, STATE_MULTI_LINE));
        assert!(has_state(&s, 33));
        assert!(!has_state(&s, 200), "bits beyond the array are simply not set");
        assert!(!has_state(&[], 0));
    }
}
