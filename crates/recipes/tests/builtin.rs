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
        ("name", "scratch-folder"),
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
        "finder-open-folder" => Node::new("", "AXApplication").with_title(app).with_children(vec![
            Node::new("", "AXWindow").with_title("Documents").with_children(vec![
                Node::new("", "AXTextField").with_title("Go to the folder:").with_value(""),
                Node::new("", "AXOutline").with_children(vec![
                    Node::new("", "AXRow").with_title("notes.txt"),
                ]),
            ]),
        ]),
        "finder-new-folder" | "finder-rename" => {
            Node::new("", "AXApplication").with_title(app).with_children(vec![
                Node::new("", "AXWindow").with_title("Documents").with_children(vec![
                    Node::new("", "AXTextField").with_value(""),
                    Node::new("", "AXButton").with_title("Close"),
                ]),
            ])
        }
        "finder-duplicate" => Node::new("", "AXApplication").with_title(app).with_children(vec![
            Node::new("", "AXWindow").with_title("Documents").with_children(vec![
                Node::new("", "AXOutline").with_children(vec![
                    Node::new("", "AXRow").with_title("notes.txt"),
                    Node::new("", "AXRow").with_title("notes.txt copy"),
                ]),
                Node::new("", "AXButton").with_title("Close"),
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
                Node::new("", "AXTextArea").with_value(""),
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

fn scripted_platform(stem: &str, app: &str) -> FakePlatform {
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
    assert_eq!(files.len(), 13, "{} recipes", files.len());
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

    // confirm=true with RiskyMode::Allow: runs all 6 steps and Save closes the popover
    let mut open = Local(Engine::new(desk(), Policy::deny(vec![])).with_risky(RiskyMode::Allow));
    let ok = run(&mut open, &r, &confirmed, false).unwrap();
    assert!(!ok.is_error && ok.text.starts_with("ran all 6 steps"), "{}", ok.text);
    assert!(open.0.platform.tree("Calendar").unwrap().find("AXButton", Some("Save")).is_none());
}

#[test]
fn mail_compose_draft_never_has_a_send_step() {
    let text = on_disk()
        .into_iter()
        .find(|(n, _)| n == "mail-compose-draft")
        .unwrap()
        .1;
    let r = Recipe::parse(&text).unwrap();
    assert!(r.steps.iter().all(|s| s.tool != "press"));
    assert!(!r.steps.iter().any(|s| format!("{:?}", s.fields).to_lowercase().contains("send")));

    let desk = FakeDesktop::new().with("Mail", scripted_platform("mail-compose-draft", "Mail"));
    let mut b = Local(Engine::new(desk, Policy::deny(vec![])).with_risky(RiskyMode::Deny));
    let args = sample_args(&r);
    let res = run(&mut b, &r, &args, false).unwrap();
    assert!(!res.is_error && res.text.starts_with("ran all 5 steps"), "{}", res.text);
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

#[test]
fn finder_move_to_trash_is_refused_by_the_risky_gate_and_system_settings_reads_pane() {
    let finder_trash = Recipe::parse(
        r#"
name = "finder-trash-test"
description = "Move selected item to trash."
app = "Finder"
[[steps]]
tool = "menu_action"
path = ["File", "Move to Trash"]
"#,
    )
    .unwrap();
    let desk = || FakeDesktop::new().with("Finder", scripted_platform("finder-duplicate", "Finder"));
    let mut gated = Local(Engine::new(desk(), Policy::deny(vec![])).with_risky(RiskyMode::Deny));
    let refused = run(&mut gated, &finder_trash, &BTreeMap::new(), false).unwrap();
    assert!(refused.is_error && refused.text.contains("risky_blocked"), "{}", refused.text);

    let mut allowed = Local(Engine::new(desk(), Policy::deny(vec![])).with_risky(RiskyMode::Allow));
    let ok = run(&mut allowed, &finder_trash, &BTreeMap::new(), false).unwrap();
    assert!(!ok.is_error, "{}", ok.text);

    let ss_text = on_disk().into_iter().find(|(n, _)| n == "system-settings-open-pane").unwrap().1;
    let ss = Recipe::parse(&ss_text).unwrap();
    let mut b_ss = Local(Engine::new(
        FakeDesktop::new().with("System Settings", scripted_platform("system-settings-open-pane", "System Settings")),
        Policy::deny(vec![]),
    ));
    let res = run_with_options(&mut b_ss, &ss, &BTreeMap::from([("pane".into(), "Appearance".into())]), false, true).unwrap();
    assert!(!res.is_error && res.text.contains("Accent color"), "{}", res.text);
}
