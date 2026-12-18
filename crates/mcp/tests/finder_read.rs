//! R2.9: the size of a native read of a Finder-shaped window, against Munim Computer Use 0.18.0's 4,624 bytes.
//!
//! The benchmark (docs/benchmark.md, 2026-12-18) read a real Finder window with one window open: Munim 4,624 bytes
//! in 91 lines, our `--legacy-names` read 4,247 in 96, our native read 5,290 in 97 (14% more than Munim). We cannot
//! read a real Finder here, so this file builds a window of the same shape (same line count, same kinds of lines,
//! titles and cell texts of about the same length) and measures that. The fixture was fitted so the format before
//! R2.9 printed 5,253 bytes in 95 lines natively and 4,286 in 94 in the legacy form, within 1% of both real numbers,
//! so the ratio between formats on it is a fair estimate of the ratio on the real window. The real number is still
//! to be taken by `bench/bench2.py` on a Mac; the guard below is on the fixture, and says so.
use deskhand_core::{Engine, FakePlatform, Node, Policy};
use deskhand_mcp::{handle, Legacy, Local};
use serde_json::{json, Value};

fn n(role: &str) -> Node {
    Node::new("", role)
}

/// A Finder window shaped like the one the benchmark reads (one window, a sidebar, a list of files,
/// a path bar, the menu bar and the menu extras): about 97 lines.
fn finder() -> Node {
    let side_row = |name: &str| {
        n("AXRow").with_children(vec![
            n("AXCell").with_children(vec![n("AXStaticText").with_value(name)])
        ])
    };
    let side_head = |name: &str| {
        n("AXRow").with_children(vec![
            n("AXCell").with_children(vec![n("AXStaticText").with_value(name)])
        ])
    };
    let file_row = |name: &str, date: &str, size: &str, kind: &str| {
        n("AXRow").with_children(vec![
            n("AXCell").with_children(vec![n("AXImage"), n("AXTextField").with_value(name)]),
            n("AXCell").with_children(vec![n("AXStaticText").with_value(date)]),
            n("AXCell").with_children(vec![n("AXStaticText").with_value(size)]),
            n("AXCell").with_children(vec![n("AXStaticText").with_value(kind)]),
        ])
    };
    let menu = |name: &str, items: usize| {
        n("AXMenuBarItem")
            .with_title(name)
            .with_children(vec![n("AXMenu").with_children(
                (0..items)
                    .map(|i| n("AXMenuItem").with_title(format!("{name} {i}")))
                    .collect(),
            )])
    };
    let extra = |name: &str| n("AXMenuBarItem").with_title(name);
    let sidebar = n("AXScrollArea").with_children(vec![n("AXOutline").with_children(vec![
        side_head("Favorites"),
        side_row("AirDrop"),
        side_row("Recents"),
        side_row("Applications"),
        side_row("Desktop"),
        side_row("Documents"),
        side_row("Downloads"),
        side_row("Pictures"),
        side_row("Music"),
        side_head("iCloud"),
        side_row("iCloud Drive"),
        side_row("Shared"),
        side_head("Locations"),
        side_row("Macintosh HD"),
        side_row("Network"),
        side_head("Tags"),
        side_row("Red"),
        side_row("Orange"),
        side_row("Yellow"),
    ])]);
    let files: Vec<Node> = (0..22)
        .map(|i| {
            file_row(
                &format!("Quarterly report {i:02}.pdf"),
                "Today at 10:23 AM",
                "1.2 MB",
                "PDF document",
            )
        })
        .collect();
    let list = n("AXScrollArea").with_children(vec![n("AXTable").with_children(
        std::iter::once(
            n("AXGroup").with_children(
                ["Name", "Date Modified", "Size", "Kind"]
                    .iter()
                    .map(|h| n("AXButton").with_title(*h))
                    .collect(),
            ),
        )
        .chain(files)
        .collect(),
    )]);
    let toolbar = n("AXToolbar").with_children(vec![
        n("AXButton").with_title("Back"),
        n("AXButton").with_title("Forward"),
        n("AXStaticText").with_value("Documents"),
        n("AXRadioGroup").with_title("View").with_children(
            ["Icons", "List", "Columns", "Gallery"]
                .iter()
                .map(|t| n("AXRadioButton").with_title(*t))
                .collect(),
        ),
        n("AXPopUpButton").with_title("Group"),
        n("AXButton").with_title("Share"),
        n("AXButton").with_title("Edit Tags"),
        n("AXPopUpButton").with_title("Action"),
        n("AXTextField").with_title("Search"),
    ]);
    let path = n("AXGroup").with_children(vec![
        n("AXList").with_children(
            ["Macintosh HD", "Users", "me", "Documents"]
                .iter()
                .map(|t| n("AXStaticText").with_value(*t))
                .collect(),
        ),
        n("AXStaticText").with_value("22 items, 118.4 GB available"),
        n("AXSlider").with_title("Icon size").with_value("0.4"),
        n("AXButton").with_title("Show Preview"),
    ]);
    let window = n("AXWindow").with_title("Documents").with_children(vec![
        n("AXButton").with_title("close button"),
        n("AXButton").with_title("minimize button"),
        n("AXButton").with_title("full screen button"),
        toolbar,
        n("AXSplitGroup").with_children(vec![sidebar, n("AXSplitter"), list]),
        path,
    ]);
    let bar = n("AXMenuBar").with_children(
        [
            "Apple", "Finder", "File", "Edit", "View", "Go", "Window", "Help",
        ]
        .iter()
        .map(|t| menu(t, 12))
        .collect(),
    );
    let extras = n("AXMenuBar").with_children(
        [
            "Control Center",
            "Spotlight",
            "Siri",
            "Wi-Fi",
            "Bluetooth",
            "Battery",
            "Focus",
            "Clock",
        ]
        .iter()
        .map(|t| extra(t))
        .collect(),
    );
    let mut app = n("AXApplication")
        .with_title("Finder")
        .with_children(vec![window, bar, extras]);
    app.assign_ids();
    app
}

/// Munim Computer Use 0.18.0, one Finder window, from `bench/results3.json`.
const MUNIM_BYTES: usize = 4_624;
/// What this fixture printed natively before R2.9 (version line, `[0.4.2.0.12]` positions, `AX` roles, two-space indent).
const BEFORE_R2_9: usize = 5_253;

fn read_of(b: &mut Local<FakePlatform>, tool: &str, args: Value) -> String {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}});
    let reply: Value =
        serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string()
}

fn backend() -> Local<FakePlatform> {
    Local(Engine::new(
        FakePlatform::with_tree("Finder", finder()),
        Policy::deny(vec![]),
    ))
}

#[test]
fn the_native_read_is_at_least_ten_percent_smaller_than_munims() {
    let text = read_of(&mut backend(), "read_tree", json!({"app": "Finder"}));
    let bound = MUNIM_BYTES * 9 / 10;
    assert!(text.len() <= bound, "a native read of the Finder-shaped fixture is {} bytes; Munim's is {MUNIM_BYTES}, so the bound is {bound} (R2.9).\n{text}", text.len());
}

#[test]
fn the_native_read_does_not_creep_back_up() {
    // measured when written (see the note at the top); about 3% of room so a deliberate small change fits and a bloat does not
    const MEASURED: usize = 3_862;
    let text = read_of(&mut backend(), "read_tree", json!({"app": "Finder"}));
    assert!(
        text.len() <= MEASURED * 103 / 100,
        "{} bytes, measured {MEASURED}: see the note at the top of this file.\n{text}",
        text.len()
    );
    assert!(
        text.len() * 100 <= BEFORE_R2_9 * 82,
        "{} bytes is not at least 18% under the {BEFORE_R2_9} the old format printed",
        text.len()
    );
}

#[test]
fn the_compatibility_read_does_not_grow() {
    let mut b = Legacy::new(backend());
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "get_app_state", "arguments": {"app": "Finder"}}});
    let reply: Value =
        serde_json::from_str(&handle(&mut b, &req.to_string()).expect("a reply")).unwrap();
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    // measured when written: 4,286 bytes (the same before and after R2.9), 3% of room
    assert!(
        text.len() <= 4_286 * 103 / 100 && text.len() < MUNIM_BYTES,
        "{} bytes\n{text}",
        text.len()
    );
}

/// What the short form must not lose: every element the old form printed is still there, with the same role,
/// title and value, and its short name leads back to its position.
#[test]
fn nothing_is_lost_every_printed_element_resolves_to_the_node_it_names() {
    let mut b = backend();
    let text = read_of(&mut b, "read_tree", json!({"app": "Finder"}));
    let tree = finder();
    let mut seen = 0;
    for line in text.lines().skip(1) {
        let line = line.trim_start();
        let (name, rest) = line.split_once(' ').expect(line);
        let path =
            b.0.refs
                .resolve(name, Some("Finder"))
                .unwrap_or_else(|e| panic!("{name} in {line}: {e:?}"))
                .to_string();
        let node = tree
            .find_by_id(&path)
            .unwrap_or_else(|| panic!("no node at {path}"));
        let role = rest.split(' ').next().unwrap().trim_end_matches(':');
        assert_eq!(role, deskhand_core::short_role(&node.role), "{line}");
        if !node.title.is_empty() {
            assert!(rest.contains(&deskhand_core::quote(&node.title)), "{line}");
        }
        if let Some(v) = &node.value {
            assert!(rest.contains(&deskhand_core::quote(v)), "{line}");
        }
        seen += 1;
    }
    assert!(seen >= 80, "{seen} lines");
    // and the same element is named the same way by the next read
    assert_eq!(read_of(&mut b, "read_tree", json!({"app": "Finder"})), text);
}

#[test]
fn a_ref_from_the_read_works_in_every_place_an_id_is_taken_and_so_does_a_position() {
    let mut b = backend();
    let text = read_of(&mut b, "read_tree", json!({"app": "Finder"}));
    let line = text
        .lines()
        .find(|l| l.contains("Button \"Share\""))
        .unwrap()
        .trim_start();
    let name = line.split(' ').next().unwrap();
    let by_ref = read_of(
        &mut b,
        "press",
        json!({"app": "Finder", "id": name, "dry_run": true}),
    );
    let by_pos = read_of(
        &mut b,
        "press",
        json!({"app": "Finder", "id": "0.3.5", "dry_run": true}),
    );
    assert_eq!(by_ref, by_pos);
    assert!(by_ref.contains("Share"), "{by_ref}");
    // a short role is taken where a role is
    let found = read_of(
        &mut b,
        "find",
        json!({"app": "Finder", "role": "Button", "text": "Share"}),
    );
    assert!(
        found.contains(name) && found.contains("Button \"Share\"") && !found.contains("AX"),
        "{found}"
    );
}
