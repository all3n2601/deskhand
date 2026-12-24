//! UI Automation control-type ids to the AX-style roles the rest of deskhand uses.
//! Ids, not localized names: `UIA_ButtonControlTypeId` is 50000 on every language pack.

/// Strip a trailing `.exe` (any case) and the directory, so `list` / `doctor` show `notepad`
/// for `C:\Windows\System32\notepad.EXE`. The stem is compared exactly afterwards: `Fin.er`
/// does not match `Finder`, and `notepad.exe` as an app name does not match `notepad`.
pub fn process_app_name(image: &str) -> &str {
    let file = image.rsplit(['\\', '/']).next().unwrap_or(image);
    if file.len() > 4 && file[file.len() - 4..].eq_ignore_ascii_case(".exe") {
        &file[..file.len() - 4]
    } else {
        file
    }
}

/// Which click pattern to use. Invoke first; toggle and selection cover checkboxes and
/// radios, which have no Invoke pattern. Never a synthesized mouse click.
pub fn click_pattern(invoke: bool, toggle: bool, select: bool) -> Option<&'static str> {
    if invoke {
        Some("invoke")
    } else if toggle {
        Some("toggle")
    } else if select {
        Some("select")
    } else {
        None
    }
}

/// One row of something long: a list item, a tree item, a data item (a row of a data grid or table). A row that
/// UI Automation says is off screen has been scrolled out of view.
pub fn is_row(control_type: u32) -> bool {
    matches!(control_type, LIST_ITEM | TREE_ITEM | DATA_ITEM)
}

pub fn ax_role(control_type: u32, multiline: bool) -> &'static str {
    match control_type {
        BUTTON | SPLIT_BUTTON => "AXButton",
        CHECKBOX => "AXCheckBox",
        RADIO_BUTTON => "AXRadioButton",
        EDIT | SPINNER => {
            if multiline { "AXTextArea" } else { "AXTextField" }
        }
        DOCUMENT => "AXTextArea",
        TEXT | STATUS_BAR | TOOLTIP | HEADER_ITEM => "AXStaticText",
        HEADER => "AXHeading",
        HYPERLINK => "AXLink",
        IMAGE => "AXImage",
        COMBO_BOX => "AXPopUpButton",
        SLIDER => "AXSlider",
        MENU_BAR => "AXMenuBar",
        MENU => "AXMenu",
        MENU_ITEM => "AXMenuItem",
        LIST | TREE => "AXList",
        TABLE | DATA_GRID => "AXTable",
        SCROLL_BAR => "AXScrollBar",
        WINDOW => "AXWindow",
        PANE => "AXScrollArea",
        // list item, tree item, group, custom, tool bar, title bar, tab, separator, ...
        _ => "AXGroup",
    }
}

pub const BUTTON: u32 = 50000;
pub const CHECKBOX: u32 = 50002;
pub const COMBO_BOX: u32 = 50003;
pub const EDIT: u32 = 50004;
pub const HYPERLINK: u32 = 50005;
pub const IMAGE: u32 = 50006;
pub const LIST_ITEM: u32 = 50007;
pub const LIST: u32 = 50008;
pub const MENU: u32 = 50009;
pub const MENU_BAR: u32 = 50010;
pub const MENU_ITEM: u32 = 50011;
pub const RADIO_BUTTON: u32 = 50013;
pub const SCROLL_BAR: u32 = 50014;
pub const SLIDER: u32 = 50015;
pub const SPINNER: u32 = 50016;
pub const STATUS_BAR: u32 = 50017;
pub const TEXT: u32 = 50020;
pub const TOOLTIP: u32 = 50022;
pub const TREE: u32 = 50023;
pub const TREE_ITEM: u32 = 50024;
pub const GROUP: u32 = 50026;
pub const DATA_GRID: u32 = 50028;
pub const DATA_ITEM: u32 = 50029;
pub const DOCUMENT: u32 = 50030;
pub const SPLIT_BUTTON: u32 = 50031;
pub const WINDOW: u32 = 50032;
pub const PANE: u32 = 50033;
pub const HEADER: u32 = 50034;
pub const HEADER_ITEM: u32 = 50035;
pub const TABLE: u32 = 50036;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_types_map_to_the_shared_vocabulary() {
        for (id, multi, want) in [
            (BUTTON, false, "AXButton"),
            (SPLIT_BUTTON, false, "AXButton"),
            (CHECKBOX, false, "AXCheckBox"),
            (RADIO_BUTTON, false, "AXRadioButton"),
            (EDIT, false, "AXTextField"),
            (EDIT, true, "AXTextArea"),
            (DOCUMENT, false, "AXTextArea"),
            (SPINNER, false, "AXTextField"),
            (TEXT, false, "AXStaticText"),
            (HYPERLINK, false, "AXLink"),
            (IMAGE, false, "AXImage"),
            (COMBO_BOX, false, "AXPopUpButton"),
            (SLIDER, false, "AXSlider"),
            (MENU_BAR, false, "AXMenuBar"),
            (MENU_ITEM, false, "AXMenuItem"),
            (LIST, false, "AXList"),
            (WINDOW, false, "AXWindow"),
            (PANE, false, "AXScrollArea"),
            (SCROLL_BAR, false, "AXScrollBar"),
            (TABLE, false, "AXTable"),
            (GROUP, false, "AXGroup"),
            (99999, false, "AXGroup"),
        ] {
            assert_eq!(ax_role(id, multi), want, "{id}");
        }
    }

    #[test]
    fn process_names_drop_the_directory_and_the_exe_suffix_only() {
        assert_eq!(process_app_name(r"C:\Windows\System32\notepad.EXE"), "notepad");
        assert_eq!(process_app_name(r"C:\apps\deskhand-fixture.exe"), "deskhand-fixture");
        assert_eq!(process_app_name("Notepad.exe"), "Notepad");
        assert_eq!(process_app_name("Fin.er"), "Fin.er");
        assert_eq!(process_app_name("python3"), "python3");
        assert_eq!(process_app_name("/usr/bin/python3"), "python3");
    }

    #[test]
    fn click_prefers_invoke_then_toggle_then_selection() {
        assert_eq!(click_pattern(true, true, true), Some("invoke"));
        assert_eq!(click_pattern(false, true, true), Some("toggle"));
        assert_eq!(click_pattern(false, false, true), Some("select"));
        assert_eq!(click_pattern(false, false, false), None);
    }
}
