//! The recipes shipped in `recipes/`: each loads, each is mac-safe-app only, each runs to the end on the fake
//! backend and plans on a dry run, and the copy built into the binary is the file in the repo.
use deskhand_core::{Engine, FakeDesktop, FakePlatform, Policy};
use deskhand_mcp::Local;
use deskhand_recipes::{builtin_recipes, run, Recipe};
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
        ("path", "~/Documents"),
        ("expression", "2+3*4"),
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

#[test]
fn between_three_and_five_recipes_ship_and_each_loads_with_a_name_matching_its_file() {
    let files = on_disk();
    assert!((3..=5).contains(&files.len()), "{} recipes", files.len());
    for (stem, text) in &files {
        let r = Recipe::parse(text).unwrap_or_else(|e| panic!("{stem}: {e}"));
        assert_eq!(&r.name, stem);
        assert!(r.description.len() > 20, "{stem} says what it does");
    }
}

#[test]
fn the_built_in_copies_are_the_files_in_the_repo() {
    let built: Vec<(String, String)> = builtin_recipes()
        .iter()
        .map(|(n, t)| (n.to_string(), t.replace("\r\n", "\n")))
        .collect();
    let mut built = built;
    built.sort();
    assert_eq!(
        built,
        on_disk(),
        "recipes/ and the copies built into the binary differ"
    );
}

#[test]
fn each_recipe_names_a_macos_app_that_ships_with_the_system_and_no_secrets() {
    for (stem, text) in on_disk() {
        let r = Recipe::parse(&text).unwrap();
        assert!(
            ["TextEdit", "Finder", "Calculator", "Notes", "Preview"].contains(&r.app.as_str()),
            "{stem}: {}",
            r.app
        );
        assert!(!text.contains("type_secret"), "{stem}");
        assert!(!text.contains("manage_window"), "{stem}");
    }
}

#[test]
fn each_recipe_runs_to_the_end_on_the_fake_backend_and_plans_on_a_dry_run() {
    for (stem, text) in on_disk() {
        let r = Recipe::parse(&text).unwrap();
        let args = sample_args(&r);
        let desk =
            || FakeDesktop::new().with(&r.app, FakePlatform::new(&r.app).with_menus(menus()));
        let mut b = Local(Engine::new(desk(), Policy::deny(vec![])));
        let planned = run(&mut b, &r, &args, true).unwrap();
        assert!(
            !planned.is_error && planned.text.contains("dry run of"),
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
        assert!(
            done.text
                .starts_with(&format!("ran all {} steps", r.steps.len())),
            "{stem}: {}",
            done.text
        );
    }
}

/// Every menu title a shipped recipe chooses, so the fake app can offer it.
fn menus() -> Vec<deskhand_core::FakeMenu> {
    use deskhand_core::FakeMenu as M;
    vec![
        M::menu("File", vec![M::item("New"), M::item("New Finder Window")]),
        M::menu("Go", vec![M::item("Go to Folder\u{2026}")]),
    ]
}

#[test]
fn a_recipe_for_one_app_is_refused_when_policy_denies_that_app() {
    for (stem, text) in on_disk() {
        let r = Recipe::parse(&text).unwrap();
        let mut b = Local(Engine::new(
            FakeDesktop::new().with(&r.app, FakePlatform::new(&r.app).with_menus(menus())),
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
fn the_calculator_recipe_only_takes_arithmetic() {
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
}
