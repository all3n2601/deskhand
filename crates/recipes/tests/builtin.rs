//! The recipes shipped in `recipes/`: each loads, each is mac-safe-app only, each runs to the end on a scripted
//! fake platform tree and plans on a dry run, and the copy built into the binary is the file in the repo.
use deskhand_core::{Engine, FakeDesktop, FakeMenu, FakePlatform, Node, Platform, Policy, RiskyMode};
use deskhand_mcp::Local;
use deskhand_recipes::{builtin_recipes, run, run_with_options, Recipe};
use std::collections::BTreeMap;

fn on_disk() -> Vec<(String, String)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../recipes");
    let mut v: Vec<(String, String)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .map(|p| {
            (
                p.file_stem().unwrap().to_string_lossy().into_owned(),
                std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n"),
            )
        })
        .collect();
    v.sort();
    v
}

/// Sample values that satisfy every parameter's own rules.
fn sample_args(r: &Recipe) -> BTreeMap<String, String> {
    let given = [
        ("text", "Hello"),
        ("path", "~/Documents/scratch.txt"),
        ("folder", "~/Documents"),
        ("filename", "scratch.txt"),
        ("name", "notes.txt"),
        ("new_name", "final.txt"),
        ("expression", "2+3*4"),
        ("pane", "Appearance"),
        ("title", "Team Sync"),
        ("date", "2026-12-25"),
        ("time", "10:00 AM"),
        ("confirm", "false"),
        ("to", "alice@example.com"),
        ("subject", "Draft subject"),
        ("body", "Draft body"),
    ];
    r.params
        .iter()
        .filter(|p| p.required)
        .map(|p| {
            let v = given
                .iter()
                .find(|(k, _)| *k == p.name)
                .unwrap_or_else(|| panic!("no sample for {}", p.name))
                .1;
            (p.name.clone(), v.to_string())
        })
        .collect()
}

/// Every menu title a shipped recipe chooses, so the fake app can offer it.
fn menus() -> Vec<FakeMenu> {
    use FakeMenu as M;
    vec![
        M::menu(
            "File",
            vec![
                M::item("New"),
                M::item("New Finder Window"),
                M::item("New Folder"),
                M::item("Rename"),
                M::item("Duplicate"),
                M::item("Move to Trash"),
                M::item("New Event"),
                M::item("New Message"),
                M::item("Open\u{2026}"),
                M::item("Save\u{2026}"),
            ],
        ),
        M::menu("Go", vec![M::item("Go to Folder\u{2026}")]),
        M::menu(
            "View",
            vec![
                M::item("General"),
                M::item("Appearance"),
                M::item("Accessibility"),
                M::item("Privacy & Security"),
                M::item("Displays"),
                M::item("Sound"),
                M::item("Network"),
                M::item("Notifications"),
            ],
        ),
    ]
}

fn scripted_tree(stem: &str, app: &str) -> Node {
    let mut root = match stem {
        "open-file-in-app" => Node::new("", "AXApplication").with_title(app).with_children(vec![
            Node::new("", "AXWindow").with_title("Untitled").with_children(vec![
                Node::new("", "AXTextArea").with_value(""),
                Node::new("", "AXSheet").with_title("Open").with_children(vec![
                    Node::new("", "AXTextField").with_title("Go to the folder:").with_value(""),
                    Node::new("", "AXButton").with_title("Open"),
                    Node::new("", "AXButton").with_title("Cancel"),
                ]),
            ]),
        ]),
        "save-file-as" => Node::new("", "AXApplication").with_title(app).with_children(vec![
            Node::new("", "AXWindow").with_title("Untitled").with_children(vec![
                Node::new("", "AXTextArea").with_value(""),
                Node::new("", "AXSheet").with_title("Save").with_children(vec![
                    Node::new("", "AXTextField").with_title("Go to the folder:").with_value(""),
                    Node::new("", "AXTextField").with_title("Save As:").with_value("Untitled.txt"),
                    Node::new("", "AXButton").with_title("Save"),
                    Node::new("", "AXButton").with_title("Cancel"),
                ]),
            ]),
        ]),
        "finder-open-folder" | "finder-new-folder" | "finder-rename" | "finder-duplicate" | "finder-reveal"
        | "finder-move-to-trash" => Node::new("", "AXApplication").with_title(app).with_children(vec![
            // as Finder's list view shows it: a row has no name of its own, its name is a field inside it; another item
            // (other.txt) is selected until Go to Folder selects the one named
            Node::new("", "AXWindow").with_title("Documents").with_children(vec![
                Node::new("", "AXTextField").with_title("Go to the folder:").with_value(""),
                Node::new("", "AXOutline").with_children(vec![finder_row("notes.txt", false), finder_row("other.txt", true)]),
            ]),
        ]),
        "calculator-compute" => Node::new("", "AXApplication").with_title(app).with_children(vec![
            Node::new("", "AXWindow").with_title("Calculator").with_children(vec![
                Node::new("", "AXTextArea").with_value(""),
                Node::new("", "AXStaticText").with_title("Result").with_value("14"),
                Node::new("", "AXButton").with_title("Close"),
            ]),
        ]),
        "system-settings-open-pane" => {
            Node::new("", "AXApplication").with_title(app).with_children(vec![
                Node::new("", "AXWindow").with_title("Appearance").with_children(vec![
                    Node::new("", "AXHeading").with_title("Appearance"),
                    Node::new("", "AXCheckBox").with_title("Dark").with_value("true"),
                    Node::new("", "AXStaticText").with_title("Accent color").with_value("Blue"),
                ]),
            ])
        }
        "calendar-create-event" => {
            Node::new("", "AXApplication").with_title(app).with_children(vec![
                Node::new("", "AXWindow").with_title("Calendar").with_children(vec![
                    Node::new("", "AXPopover").with_title("New Event").with_children(vec![
                        Node::new("", "AXTextField").with_title("Title").with_value(""),
                        Node::new("", "AXTextField").with_title("Date").with_value(""),
                        Node::new("", "AXTextField").with_title("Time").with_value(""),
                        Node::new("", "AXButton").with_title("Save"),
                    ]),
                ]),
            ])
        }
        "mail-compose-draft" => Node::new("", "AXApplication").with_title(app).with_children(vec![
            Node::new("", "AXWindow").with_title("New Message").with_children(vec![
                Node::new("", "AXTextField").with_title("To:").with_value(""),
                Node::new("", "AXTextField").with_title("Subject:").with_value(""),
                Node::new("", "AXTextArea").with_title("Message body").with_value(""),
                Node::new("", "AXButton").with_title("Send"),
            ]),
        ]),
        _ => Node::new("", "AXApplication").with_title(app).with_children(vec![
            Node::new("", "AXWindow").with_title("Untitled").with_children(vec![
                Node::new("", "AXButton").with_title("Close"),
                Node::new("", "AXTextArea").with_value(""),
            ]),
        ]),
    };
    root.assign_ids();
    root
}

fn finder_row(name: &str, selected: bool) -> Node {
    Node::new("", "AXRow").with_selected(selected).with_children(vec![Node::new("", "AXCell").with_children(vec![Node::new("", "AXTextField").with_value(name)])])
}

/// The Finder window's rows (after Go to Folder closed its field, the outline is the window's first child).
fn finder_rows(t: &mut Node) -> &mut Vec<Node> {
    let w = &mut t.children[0];
    let i = w.children.iter().position(|c| c.role == "AXOutline").unwrap();
    &mut w.children[i].children
}

fn row_name(r: &Node) -> String {
    r.children[0].children[0].value.clone().unwrap_or_default()
}

/// What Return in Go to Folder does: the field goes away, and for an item path the item becomes the one selected.
fn go_to_folder_done(select: Option<&'static str>) -> impl Fn(&mut Node) + Send + 'static {
    move |t: &mut Node| {
        t.children[0].children.retain(|c| c.role != "AXTextField");
        if let Some(name) = select {
            for r in finder_rows(t) {
                r.selected = row_name(r) == name;
            }
        }
        t.assign_ids();
    }
}

/// A Finder recipe's fake, with Go to Folder working (`go_works`) or not (its field stays and nothing is selected
/// anew), and the menu choice's effect scripted after step 5.
fn finder_platform(stem: &str, go_works: bool) -> FakePlatform {
    let p = FakePlatform::with_tree("Finder", scripted_tree(stem, "Finder")).with_menus(menus());
    let p = if go_works {
        let select = if matches!(stem, "finder-open-folder" | "finder-new-folder") { None } else { Some("notes.txt") };
        p.also_drift_after(4, go_to_folder_done(select))
    } else {
        p
    };
    match stem {
        "finder-duplicate" => p.also_drift_after(5, |t| {
            finder_rows(t).push(finder_row("notes copy.txt", false));
            t.assign_ids();
        }),
        "finder-move-to-trash" => p.also_drift_after(5, |t| {
            finder_rows(t).retain(|r| row_name(r) != "notes.txt");
            t.assign_ids();
        }),
        _ => p,
    }
}

fn scripted_platform(stem: &str, app: &str) -> FakePlatform {
    if stem.starts_with("finder-") {
        return finder_platform(stem, true);
    }
    let p = FakePlatform::with_tree(app, scripted_tree(stem, app)).with_menus(menus());
    match stem {
        "open-file-in-app" => p.drift_after(6, |t| {
            t.children[0].children.retain(|c| c.role != "AXSheet");
            t.assign_ids();
        }),
        "save-file-as" => p.drift_after(7, |t| {
            t.children[0].children.retain(|c| c.role != "AXSheet");
            t.assign_ids();
        }),
        // a press of Send would leave its mark in the body
        "mail-compose-draft" => p.on_click_named("Send", "Message body", " [SENT]"),
        "calendar-create-event" => p.drift_after(6, |t| {
            t.children[0].children.retain(|c| c.role != "AXPopover");
            t.assign_ids();
        }),
        _ => p,
    }
}

#[test]
fn built_in_recipes_ship_and_each_loads_with_a_name_matching_its_file() {
    let files = on_disk();
    assert_eq!(files.len(), 15, "{} recipes", files.len());
    for (stem, text) in &files {
        let r = Recipe::parse(text).unwrap_or_else(|e| panic!("{stem}: {e}"));
        assert_eq!(&r.name, stem);
        assert!(r.description.len() > 20, "{stem} says what it does");
        assert!(!r.steps.iter().any(|s| s.tool == "quit_app"), "{stem}: no quit_app");
    }
}

#[test]
fn the_built_in_copies_are_the_files_in_the_repo() {
    let mut built: Vec<(String, String)> = builtin_recipes()
        .iter()
        .map(|(n, t)| (n.to_string(), t.replace("\r\n", "\n")))
        .collect();
    built.sort();
    assert_eq!(
        built,
        on_disk(),
        "recipes/ and the copies built into the binary differ"
    );
}

#[test]
fn each_recipe_names_a_macos_app_that_ships_with_the_system_and_no_secrets_or_shell() {
    for (stem, text) in on_disk() {
        let r = Recipe::parse(&text).unwrap();
        assert!(
            [
                "TextEdit",
                "Finder",
                "Calculator",
                "System Settings",
                "Calendar",
                "Mail",
                "Notes",
                "Preview"
            ]
            .contains(&r.app.as_str()),
            "{stem}: {}",
            r.app
        );
        assert!(!text.contains("type_secret"), "{stem}");
        assert!(!text.contains("manage_window"), "{stem}");
        assert!(!text.contains("quit_app"), "{stem}");
    }
}

#[test]
fn each_recipe_runs_to_the_end_on_the_fake_backend_and_plans_on_a_dry_run() {
    for (stem, text) in on_disk() {
        let r = Recipe::parse(&text).unwrap();
        let args = sample_args(&r);
        let desk = || FakeDesktop::new().with(&r.app, scripted_platform(&stem, &r.app));
        let mut b = Local(Engine::new(desk(), Policy::deny(vec![])));
        let planned = run(&mut b, &r, &args, true).unwrap();
        assert!(
            !planned.is_error && planned.text.contains("dry run of") && planned.text.contains("would run"),
            "{stem}: {}",
            planned.text
        );
        assert_eq!(
            b.0.metrics_now().actions,
            0,
            "{stem}: a dry run acts on nothing"
        );
        let mut b = Local(Engine::new(desk(), Policy::deny(vec![])));
        let done = run(&mut b, &r, &args, false).unwrap();
        assert!(!done.is_error, "{stem}: {}", done.text);
        let expected_steps = r.expand(&args).unwrap().steps.len();
        assert!(
            done.text
                .starts_with(&format!("ran all {expected_steps} steps")),
            "{stem}: {}",
            done.text
        );
    }
}

#[test]
fn a_recipe_for_one_app_is_refused_when_policy_denies_that_app() {
    for (stem, text) in on_disk() {
        let r = Recipe::parse(&text).unwrap();
        let mut b = Local(Engine::new(
            FakeDesktop::new().with(&r.app, scripted_platform(&stem, &r.app)),
            Policy::deny(vec![r.app.clone()]),
        ));
        let out = run(&mut b, &r, &sample_args(&r), false).unwrap();
        assert!(
            out.is_error && out.text.contains("policy_blocked"),
            "{stem}: {}",
            out.text
        );
        assert_eq!(b.0.metrics_now().actions, 0, "{stem}");
    }
}

#[test]
fn the_calculator_recipe_only_takes_arithmetic_and_returns_the_result() {
    let r = Recipe::parse(
        &on_disk()
            .into_iter()
            .find(|(n, _)| n == "calculator-compute")
            .unwrap()
            .1,
    )
    .unwrap();
    let ok: BTreeMap<String, String> = [("expression".to_string(), "12*(3+4)".to_string())].into();
    r.expand(&ok).unwrap();
    for bad in ["rm -rf /", "2+2; quit", "{{expression}}", "2+2\n"] {
        let a: BTreeMap<String, String> = [("expression".to_string(), bad.to_string())].into();
        assert!(r.expand(&a).is_err(), "{bad:?}");
    }
    let desk = FakeDesktop::new().with("Calculator", scripted_platform("calculator-compute", "Calculator"));
    let mut b = Local(Engine::new(desk, Policy::deny(vec![])));
    let res = run_with_options(&mut b, &r, &ok, false, true).unwrap();
    assert!(!res.is_error && res.text.contains("StaticText \"Result\" = \"14\""), "{}", res.text);
}

#[test]
fn calendar_stops_before_save_unless_confirm_is_true_and_save_is_marked_risky() {
    let r = Recipe::parse(
        &on_disk()
            .into_iter()
            .find(|(n, _)| n == "calendar-create-event")
            .unwrap()
            .1,
    )
    .unwrap();
    assert!(r.steps.last().unwrap().risky, "Save step must be marked risky");
    assert_eq!(r.steps.last().unwrap().when.as_deref(), Some("confirm"));

    let base: BTreeMap<String, String> = [
        ("title".into(), "Review".into()),
        ("date".into(), "2026-12-25".into()),
        ("time".into(), "10:00 AM".into()),
    ]
    .into();

    // default confirm=false: stops before Save and succeeds even with --risky deny
    let desk = || FakeDesktop::new().with("Calendar", scripted_platform("calendar-create-event", "Calendar"));
    let mut gated = Local(Engine::new(desk(), Policy::deny(vec![])).with_risky(RiskyMode::Deny));
    let res = run(&mut gated, &r, &base, false).unwrap();
    assert!(!res.is_error && res.text.starts_with("ran all 5 steps"), "{}", res.text);
    assert!(
        gated.0.platform.tree("Calendar").unwrap().find("AXButton", Some("Save")).is_some(),
        "Save button was not pressed"
    );

    // confirm=true with --risky deny: dry-run forecasts refusal, real run stops at step 6
    let mut confirmed = base.clone();
    confirmed.insert("confirm".into(), "true".into());
    let mut gated_dry = Local(Engine::new(desk(), Policy::deny(vec![])).with_risky(RiskyMode::Deny));
    let dry = run(&mut gated_dry, &r, &confirmed, true).unwrap();
    assert!(!dry.is_error && dry.text.contains("risky_blocked") && dry.text.contains("1 would be refused"), "{}", dry.text);

    let mut gated_run = Local(Engine::new(desk(), Policy::deny(vec![])).with_risky(RiskyMode::Deny));
    let blocked = run(&mut gated_run, &r, &confirmed, false).unwrap();
    assert!(blocked.is_error && blocked.text.contains("risky_blocked") && blocked.text.contains("stopped at step 6 of 6"), "{}", blocked.text);
    assert!(
        gated_run.0.platform.tree("Calendar").unwrap().find("AXButton", Some("Save")).is_some(),
        "Save was blocked before running"
    );

    // confirm=true with --risky ask: a marked step cannot be held for approval, so it is refused, and Save stays unpressed
    let mut asking = Local(Engine::new(desk(), Policy::deny(vec![])).with_risky(RiskyMode::Ask));
    let held = run(&mut asking, &r, &confirmed, false).unwrap();
    assert!(held.is_error && held.text.contains("approval_denied") && held.text.contains("stopped at step 6 of 6"), "{}", held.text);
    assert!(asking.0.platform.tree("Calendar").unwrap().find("AXButton", Some("Save")).is_some());

    // confirm=false with no gate at all: Save is still never pressed (it is the `when`, not the gate, that stops it)
    let mut open = Local(Engine::new(desk(), Policy::deny(vec![])).with_risky(RiskyMode::Allow));
    let res = run(&mut open, &r, &base, false).unwrap();
    assert!(!res.is_error && res.text.starts_with("ran all 5 steps"), "{}", res.text);
    assert!(open.0.platform.tree("Calendar").unwrap().find("AXButton", Some("Save")).is_some());
    assert!(r.expand(&base).unwrap().risky_steps().is_empty() && r.expand(&confirmed).unwrap().risky_steps() == vec![6]);
    // every step that presses Save is behind confirm and marked
    for s in r.steps.iter().filter(|s| s.fields.get("title").and_then(|t| t.as_str()) == Some("Save")) {
        assert!(s.risky && s.when.as_deref() == Some("confirm"), "{s:?}");
    }

    // confirm=true with RiskyMode::Allow: runs all 6 steps and Save closes the popover
    let mut open = Local(Engine::new(desk(), Policy::deny(vec![])).with_risky(RiskyMode::Allow));
    let ok = run(&mut open, &r, &confirmed, false).unwrap();
    assert!(!ok.is_error && ok.text.starts_with("ran all 6 steps"), "{}", ok.text);
    assert!(open.0.platform.tree("Calendar").unwrap().find("AXButton", Some("Save")).is_none());
}

/// Every text a step holds (menu paths, keys, titles, expectations), placeholders and all.
fn texts(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(t) => out.push(t.clone()),
        serde_json::Value::Array(a) => a.iter().for_each(|x| texts(x, out)),
        serde_json::Value::Object(o) => o.values().for_each(|x| texts(x, out)),
        _ => {}
    }
}

fn recipe(stem: &str) -> Recipe {
    Recipe::parse(&on_disk().into_iter().find(|(n, _)| n == stem).unwrap().1).unwrap()
}

#[test]
fn mail_compose_draft_never_has_a_send_step() {
    let r = recipe("mail-compose-draft");
    for (i, s) in r.steps.iter().enumerate() {
        // only these: nothing that presses a control or a key (Send is a button, and cmd+shift+D in Mail)
        assert!(["launch_app", "menu_action", "set_value", "type_text", "append_text"].contains(&s.tool.as_str()), "step {}: {}", i + 1, s.tool);
        assert!(!s.risky && s.when.is_none(), "step {}: a draft has no step that needs a say-so", i + 1);
        let mut all = vec![];
        texts(&serde_json::Value::Object(s.fields.clone()), &mut all);
        for t in all {
            assert!(!t.to_lowercase().contains("send"), "step {}: {t:?}", i + 1);
            assert!(deskhand_core::risky_title(&t).is_none(), "step {}: {t:?} is a label the risky gate matches", i + 1);
        }
    }
    // run with no gate at all: the draft is written and Send, wired to mark the body, is never pressed
    let desk = FakeDesktop::new().with("Mail", scripted_platform("mail-compose-draft", "Mail"));
    let mut b = Local(Engine::new(desk, Policy::deny(vec![])).with_risky(RiskyMode::Allow));
    let args = sample_args(&r);
    let res = run(&mut b, &r, &args, false).unwrap();
    assert!(!res.is_error && res.text.starts_with("ran all 5 steps"), "{}", res.text);
    let body = b.0.platform.tree("Mail").unwrap().find("AXTextArea", Some("Message body")).unwrap().value.clone().unwrap_or_default();
    assert!(body.contains("Draft body") && !body.contains("[SENT]"), "{body:?}");
    assert!(r.expand(&args).unwrap().risky_steps().is_empty());
}

#[test]
fn open_file_in_app_and_save_file_as_scope_to_the_dialog_and_verify_it_closes() {
    for (stem, args) in [
        ("open-file-in-app", BTreeMap::from([("path".into(), "~/Documents/scratch.txt".into())])),
        ("save-file-as", BTreeMap::from([("folder".into(), "~/Documents".into()), ("filename".into(), "note.txt".into())])),
    ] {
        let text = on_disk().into_iter().find(|(n, _)| n == stem).unwrap().1;
        let r = Recipe::parse(&text).unwrap();
        // with drift closing the AXSheet on confirm: succeeds and records dialog scoping
        let desk = FakeDesktop::new().with("TextEdit", scripted_platform(stem, "TextEdit"));
        let mut b = Local(Engine::new(desk, Policy::deny(vec![])));
        let res = run(&mut b, &r, &args, false).unwrap();
        assert!(!res.is_error, "{stem}: {}", res.text);
        assert!(b.0.metrics_now().dialog_scoped > 0, "{stem}: dialog scoping was used");

        // without drift (AXSheet stays open after pressing Open/Save): expect element_absent fails!
        let stuck = FakePlatform::with_tree("TextEdit", scripted_tree(stem, "TextEdit")).with_menus(menus());
        let mut b_stuck = Local(Engine::new(FakeDesktop::new().with("TextEdit", stuck), Policy::deny(vec![])));
        let fail = run(&mut b_stuck, &r, &args, false).unwrap();
        assert!(fail.is_error && fail.text.contains("expect: FAIL"), "{stem}: {}", fail.text);
    }
}

fn finder_args() -> BTreeMap<String, String> {
    BTreeMap::from([("folder".into(), "~/Documents".into()), ("name".into(), "notes.txt".into())])
}

fn names(b: &Local<FakeDesktop>) -> Vec<String> {
    let mut t = b.0.platform.tree("Finder").unwrap();
    finder_rows(&mut t).iter().map(row_name).collect()
}

fn still_there(b: &Local<FakeDesktop>) -> bool {
    names(b).iter().any(|n| n == "notes.txt")
}

#[test]
fn a_finder_recipe_stops_before_its_menu_choice_unless_go_to_folder_closed_and_selected_the_item() {
    let args = |stem: &str| {
        let mut a = finder_args();
        if stem == "finder-rename" {
            a.insert("new_name".into(), "final.txt".into());
        }
        a
    };
    for stem in ["finder-move-to-trash", "finder-rename", "finder-duplicate", "finder-reveal"] {
        let r = recipe(stem);
        // (a) Go to Folder did not take the path: its field is still there, and other.txt is still the selected item
        let field_stays = finder_platform(stem, false);
        // (b) the field closed but the item named is not the one selected (other.txt still is)
        let wrong_selection = {
            let p = FakePlatform::with_tree("Finder", scripted_tree(stem, "Finder")).with_menus(menus()).also_drift_after(4, go_to_folder_done(None));
            match stem {
                "finder-move-to-trash" => p.also_drift_after(5, |t| {
                    finder_rows(t).retain(|r| !r.selected); // what Move to Trash would do to the selection
                    t.assign_ids();
                }),
                "finder-duplicate" => p.also_drift_after(5, |t| {
                    finder_rows(t).push(finder_row("other copy.txt", false));
                    t.assign_ids();
                }),
                _ => p,
            }
        };
        // (c) the field stays and the selected item's name only contains the one named (the name check is a substring):
        // only "the field is gone" stops this one
        let lookalike = {
            let mut t = scripted_tree(stem, "Finder");
            finder_rows(&mut t)[1] = finder_row("old-notes.txt", true);
            t.assign_ids();
            let p = FakePlatform::with_tree("Finder", t).with_menus(menus());
            match stem {
                "finder-move-to-trash" => p.also_drift_after(5, |t| {
                    finder_rows(t).retain(|r| !r.selected);
                    t.assign_ids();
                }),
                _ => p,
            }
        };
        // (d) the field closed and the selected item's name only contains the one named: only the exact name check stops it
        let lookalike_closed = {
            let mut t = scripted_tree(stem, "Finder");
            finder_rows(&mut t)[1] = finder_row("old-notes.txt", true);
            t.assign_ids();
            let p = FakePlatform::with_tree("Finder", t).with_menus(menus()).also_drift_after(4, go_to_folder_done(None));
            match stem {
                "finder-move-to-trash" => p.also_drift_after(5, |t| {
                    finder_rows(t).retain(|r| !r.selected);
                    t.assign_ids();
                }),
                "finder-duplicate" => p.also_drift_after(5, |t| {
                    finder_rows(t).push(finder_row("old-notes copy.txt", false));
                    t.assign_ids();
                }),
                _ => p,
            }
        };
        // (e) the field closed, nothing is selected in the file list, and a sidebar row of the same name is selected (a
        // favourite): its name is static text, not a file-list name field, so the role check stops it
        let sidebar = {
            let mut t = scripted_tree(stem, "Finder");
            for r in finder_rows(&mut t) {
                r.selected = false;
            }
            t.children[0].children.push(Node::new("", "AXOutline").with_title("Sidebar").with_children(vec![Node::new("", "AXRow")
                .with_selected(true)
                .with_children(vec![Node::new("", "AXCell").with_children(vec![Node::new("", "AXStaticText").with_title("notes.txt")])])]));
            t.assign_ids();
            let p = FakePlatform::with_tree("Finder", t).with_menus(menus()).also_drift_after(4, go_to_folder_done(None));
            match stem {
                "finder-duplicate" => p.also_drift_after(5, |t| {
                    finder_rows(t).push(finder_row("notes copy.txt", false));
                    t.assign_ids();
                }),
                _ => p,
            }
        };
        for (case, platform, before) in [
            ("field stays", field_stays, ["notes.txt", "other.txt"]),
            ("wrong item selected", wrong_selection, ["notes.txt", "other.txt"]),
            ("field stays, a look-alike is selected", lookalike, ["notes.txt", "old-notes.txt"]),
            ("field gone, a look-alike is selected", lookalike_closed, ["notes.txt", "old-notes.txt"]),
            ("field gone, only a sidebar row of that name is selected", sidebar, ["notes.txt", "other.txt"]),
        ] {
            let mut b = Local(Engine::new(FakeDesktop::new().with("Finder", platform), Policy::deny(vec![])).with_risky(RiskyMode::Allow));
            let out = run(&mut b, &r, &args(stem), false).unwrap();
            assert!(out.is_error && out.text.contains("stopped at step 4 of"), "{stem}, {case}: {}", out.text);
            assert!(out.text.contains("expect: FAIL") && !out.text.contains("5. menu_action"), "{stem}, {case}: {}", out.text);
            assert_eq!(names(&b), before.map(String::from).to_vec(), "{stem}, {case}: nothing was trashed, copied or renamed");
        }
    }
    // a new folder lands in the window Go to Folder opened, or is not made at all
    let r = recipe("finder-new-folder");
    let mut b = Local(Engine::new(FakeDesktop::new().with("Finder", finder_platform("finder-new-folder", false)), Policy::deny(vec![])));
    let out = run(&mut b, &r, &finder_args(), false).unwrap();
    assert!(out.is_error && out.text.contains("stopped at step 4 of 7") && !out.text.contains("5. menu_action"), "{}", out.text);
}

#[test]
fn finder_move_to_trash_is_marked_risky_and_the_gate_refuses_it_before_anything_is_trashed() {
    let r = recipe("finder-move-to-trash");
    let marked: Vec<_> = r.steps.iter().enumerate().filter(|(_, s)| s.risky).collect();
    assert_eq!(marked.len(), 1, "exactly one step is marked");
    let (i, s) = marked[0];
    assert_eq!((i + 1, s.tool.as_str()), (5, "menu_action"));
    assert_eq!(s.fields["path"], serde_json::json!(["File", "Move to Trash"]));
    assert!(r.steps.iter().all(|s| s.when.is_none()), "no parameter can drop the marked step: it always needs a say-so");
    assert_eq!(r.expand(&finder_args()).unwrap().risky_steps(), vec![5]);
    assert!(!r.steps.iter().any(|s| s.tool == "quit_app" || s.tool == "click_at"));

    let desk = || FakeDesktop::new().with("Finder", scripted_platform("finder-move-to-trash", "Finder"));
    for (mode, code) in [(RiskyMode::Deny, "risky_blocked"), (RiskyMode::Ask, "approval_denied")] {
        let mut b = Local(Engine::new(desk(), Policy::deny(vec![])).with_risky(mode));
        let dry = run(&mut b, &r, &finder_args(), true).unwrap();
        assert!(!dry.is_error && dry.text.contains(&format!("5. menu_action: would be REFUSED ({code})")), "{mode:?}: {}", dry.text);
        let out = run(&mut b, &r, &finder_args(), false).unwrap();
        assert!(out.is_error && out.text.contains(code) && out.text.contains("stopped at step 5 of 6"), "{mode:?}: {}", out.text);
        assert!(still_there(&b), "{mode:?}: nothing was trashed");
    }
    // the label alone, without the marker, is caught too: `move to trash` is a rule of the gate
    let unmarked = Recipe::parse(&on_disk().into_iter().find(|(n, _)| n == "finder-move-to-trash").unwrap().1.replace("risky = true\n", "")).unwrap();
    assert!(unmarked.steps.iter().all(|s| !s.risky));
    let mut b = Local(Engine::new(desk(), Policy::deny(vec![])).with_risky(RiskyMode::Deny));
    let out = run(&mut b, &unmarked, &finder_args(), false).unwrap();
    assert!(out.is_error && out.text.contains("risky_blocked") && out.text.contains("move to trash"), "{}", out.text);
    assert!(still_there(&b));
    // allowed: it runs to the end and the check after it sees the item gone
    let mut b = Local(Engine::new(desk(), Policy::deny(vec![])).with_risky(RiskyMode::Allow));
    let out = run(&mut b, &r, &finder_args(), false).unwrap();
    assert!(!out.is_error && out.text.starts_with("ran all 6 steps"), "{}", out.text);
    assert!(!still_there(&b));
}

#[test]
fn the_other_finder_recipes_and_the_picker_recipes_mark_nothing_risky() {
    for stem in ["finder-new-folder", "finder-duplicate", "finder-reveal", "finder-open-folder", "open-file-in-app", "save-file-as", "calculator-compute", "system-settings-open-pane"] {
        let r = recipe(stem);
        assert!(r.steps.iter().all(|s| !s.risky), "{stem}");
        // and none chooses a menu item or presses a control the risky gate would refuse
        for s in &r.steps {
            let mut all = vec![];
            texts(&serde_json::Value::Object(s.fields.clone()), &mut all);
            assert!(all.iter().all(|t| deskhand_core::risky_title(t).is_none()), "{stem}: {all:?}");
        }
    }
}

#[test]
fn finder_rename_marks_rename_and_its_return_and_the_gate_refuses_before_rename_mode() {
    let r = recipe("finder-rename");
    let mut a = finder_args();
    a.insert("new_name".into(), "final.txt".into());
    let marked: Vec<_> = r.steps.iter().enumerate().filter(|(_, s)| s.risky).map(|(i, s)| (i + 1, s.tool.as_str(), s.fields.get("key").cloned())).collect();
    assert_eq!(marked, vec![(5, "menu_action", None), (7, "press_key", Some(serde_json::json!("Return")))], "File > Rename and the committing Return are marked");
    assert!(r.steps.iter().all(|s| s.when.is_none()), "no parameter can drop the marked step");
    assert_eq!(r.expand(&a).unwrap().risky_steps(), vec![5, 7]);
    for (mode, code) in [(RiskyMode::Deny, "risky_blocked"), (RiskyMode::Ask, "approval_denied")] {
        let mut b = Local(Engine::new(FakeDesktop::new().with("Finder", scripted_platform("finder-rename", "Finder")), Policy::deny(vec![])).with_risky(mode));
        let out = run(&mut b, &r, &a, false).unwrap();
        // refused at File > Rename, before Finder is in rename mode: nothing typed, nothing left to commit
        assert!(out.is_error && out.text.contains(code) && out.text.contains("stopped at step 5 of 7"), "{mode:?}: {}", out.text);
        assert!(!out.text.contains("6. type_text"), "{mode:?}: {}", out.text);
        assert!(still_there(&b), "{mode:?}: the item keeps its name");
    }
    let mut b = Local(Engine::new(FakeDesktop::new().with("Finder", scripted_platform("finder-rename", "Finder")), Policy::deny(vec![])).with_risky(RiskyMode::Allow));
    let out = run(&mut b, &r, &a, false).unwrap();
    assert!(!out.is_error, "{}", out.text);
}

#[test]
fn system_settings_only_opens_a_pane_from_a_fixed_list_and_reads_it_back() {
    let ss = recipe("system-settings-open-pane");
    assert!(ss.steps.iter().all(|s| ["launch_app", "menu_action"].contains(&s.tool.as_str())), "read-only: no step types, presses or sets anything");
    assert!(ss.steps.iter().filter(|s| s.tool == "menu_action").all(|s| s.fields["path"][0] == "View"));
    for bad in ["Wi-Fi", "General\n", "Users & Groups", ""] {
        assert!(ss.expand(&BTreeMap::from([("pane".into(), bad.into())])).is_err(), "{bad:?} is not one of the choices");
    }
    let mut b = Local(Engine::new(
        FakeDesktop::new().with("System Settings", scripted_platform("system-settings-open-pane", "System Settings")),
        Policy::deny(vec![]),
    ));
    let res = run_with_options(&mut b, &ss, &BTreeMap::from([("pane".into(), "Appearance".into())]), false, true).unwrap();
    assert!(!res.is_error && res.text.contains("Accent color") && res.text.contains("Blue"), "{}", res.text);
}

#[test]
fn every_step_that_changes_something_is_checked_and_a_menu_choice_is_checked_by_the_step_after_it() {
    for (stem, text) in on_disk() {
        let r = Recipe::parse(&text).unwrap();
        let n = r.steps.len();
        for (i, s) in r.steps.iter().enumerate() {
            let has = s.fields.contains_key("expect");
            match s.tool.as_str() {
                "launch_app" => {}
                // menu_action takes no expect: the next step's check is the one that sees what the choice did (a read-only
                // recipe that ends on its menu choice reads it back with --return-state)
                "menu_action" => assert!(
                    i + 1 == n && stem == "system-settings-open-pane" || r.steps.get(i + 1).is_some_and(|x| x.fields.contains_key("expect")),
                    "{stem}: step {} ({:?}) is not checked by the step after it",
                    i + 1,
                    s.fields.get("path")
                ),
                // Calculator shows no stable text for a half-typed sum: Escape (clear) and the keys of the sum are checked by
                // the last step's expect, which sees the result shown
                "press_key" | "type_text" if stem == "calculator-compute" && i + 1 < n => {}
                // kept as it was before R7.7: append_text reads its own result back (verify_failed otherwise), and an expect
                // here (a settle while TextEdit is held) made crates/cli/tests/trigger_e2e.rs, which runs this recipe from a
                // trigger while the person types, fail with `locked`
                "append_text" if stem == "textedit-append-text" => {}
                t => assert!(has, "{stem}: step {} ({t}) changes something and has no expect", i + 1),
            }
        }
    }
}
