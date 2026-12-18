//! Finding recipes: the search path, precedence, and names that cannot be made into paths.
use deskhand_recipes::{SearchPath, Source};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn scratch(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "dh-recipes-{name}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn recipe(name: &str, description: &str, app: &str) -> String {
    format!("name = \"{name}\"\ndescription = \"{description}\"\napp = \"{app}\"\n[[steps]]\ntool = \"press_key\"\nkey = \"Return\"\n")
}

fn put(dir: &Path, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
}

#[test]
fn the_project_directory_comes_before_the_user_directory_before_the_built_ins() {
    let (project, user) = (scratch("p"), scratch("u"));
    put(
        &project,
        "twice.toml",
        &recipe("twice", "from the project", "TextEdit"),
    );
    put(
        &user,
        "twice.toml",
        &recipe("twice", "from the user dir", "Notes"),
    );
    put(&user, "only-user.toml", &recipe("only-user", "u", "Notes"));
    let sp = SearchPath::new(vec![], Some(project.clone()), Some(user.clone()), false);
    let f = sp.find("twice").unwrap();
    assert_eq!(
        (f.source, f.recipe.description.as_str()),
        (Source::Project, "from the project")
    );
    assert_eq!(sp.find("only-user").unwrap().source, Source::User);
    // a given directory (--recipe-dir) wins over both
    let given = scratch("g");
    put(
        &given,
        "twice.toml",
        &recipe("twice", "from --recipe-dir", "Notes"),
    );
    let sp = SearchPath::new(vec![given], Some(project), Some(user), false);
    assert_eq!(sp.find("twice").unwrap().source, Source::Given);
}

#[test]
fn a_built_in_is_found_last_and_a_directory_recipe_of_the_same_name_hides_it() {
    let sp = SearchPath::new(vec![], None, None, true);
    let f = sp.find("textedit-append-text").unwrap();
    assert_eq!(f.source, Source::BuiltIn);
    let project = scratch("b");
    put(
        &project,
        "textedit-append-text.toml",
        &recipe("textedit-append-text", "mine", "TextEdit"),
    );
    let sp = SearchPath::new(vec![], Some(project), None, true);
    assert_eq!(
        sp.find("textedit-append-text").unwrap().source,
        Source::Project
    );
    let listed = sp.list();
    let mine: Vec<_> = listed
        .iter()
        .filter(|e| e.name == "textedit-append-text")
        .collect();
    assert_eq!(mine.len(), 2);
    assert!(
        !mine[0].shadowed && mine[1].shadowed,
        "the hidden one is marked"
    );
}

#[test]
fn a_name_that_could_be_a_path_is_refused_before_any_file_is_touched() {
    // a real recipe one level up: a traversal would find it
    let outer = scratch("n");
    let inner = outer.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    put(&outer, "outside.toml", &recipe("outside", "x", "TextEdit"));
    put(&inner, "inside.toml", &recipe("inside", "x", "TextEdit"));
    let sp = SearchPath::new(vec![], Some(inner.clone()), None, false);
    sp.find("inside").unwrap();
    assert!(sp
        .find("../outside")
        .err()
        .unwrap()
        .to_string()
        .contains("not a recipe name"));
    assert!(sp.find(&format!("{}/inside", inner.display())).is_err());
    for bad in [
        "../x",
        "a/b",
        "a\\b",
        "",
        ".",
        "..",
        "x.toml",
        "X",
        "a b",
        "/etc/passwd",
        "~",
    ] {
        let e = sp.find(bad).err().unwrap().to_string();
        assert!(e.contains("not a recipe name"), "{bad:?}: {e}");
    }
    let e = sp.find("missing").err().unwrap().to_string();
    assert!(
        e.contains("no recipe named") && e.contains("missing"),
        "{e}"
    );
}

#[test]
fn the_file_name_and_the_recipe_name_must_agree() {
    let d = scratch("m");
    put(&d, "alpha.toml", &recipe("beta", "x", "TextEdit"));
    let sp = SearchPath::new(vec![], Some(d), None, false);
    let e = sp.find("alpha").err().unwrap().to_string();
    assert!(e.contains("alpha") && e.contains("beta"), "{e}");
}

#[test]
fn a_broken_recipe_is_listed_with_its_error_and_does_not_hide_the_good_ones() {
    let d = scratch("l");
    put(&d, "good.toml", &recipe("good", "fine", "TextEdit"));
    put(&d, "bad.toml", "name = \"bad\"\n");
    put(&d, "notes.txt", "not a recipe");
    let sp = SearchPath::new(vec![], Some(d), None, false);
    let l = sp.list();
    assert_eq!(
        l.len(),
        2,
        "{:?}",
        l.iter().map(|e| &e.name).collect::<Vec<_>>()
    );
    assert!(l
        .iter()
        .find(|e| e.name == "good")
        .unwrap()
        .problem
        .is_none());
    assert!(l
        .iter()
        .find(|e| e.name == "bad")
        .unwrap()
        .problem
        .is_some());
    assert!(sp.find("bad").is_err());
}

#[test]
fn a_missing_directory_is_simply_empty() {
    let sp = SearchPath::new(
        vec![PathBuf::from("/nonexistent/recipes")],
        Some(PathBuf::from("/nonexistent/too")),
        None,
        false,
    );
    assert!(sp.list().is_empty());
}

#[test]
fn an_oversize_file_is_refused_without_being_read() {
    let d = scratch("s");
    put(
        &d,
        "huge.toml",
        &format!(
            "{}\n# {}",
            recipe("huge", "x", "TextEdit"),
            "x".repeat(70_000)
        ),
    );
    let sp = SearchPath::new(vec![], Some(d), None, false);
    assert!(sp
        .find("huge")
        .err()
        .unwrap()
        .to_string()
        .contains("too large"));
    assert!(sp.list()[0].problem.as_ref().unwrap().contains("too large"));
}

#[test]
fn the_standard_search_path_is_project_recipes_then_the_users_config_dir() {
    let sp = SearchPath::standard(vec![PathBuf::from("/given")], Some(Path::new("/home/x")));
    let dirs: Vec<(Source, PathBuf)> = sp.dirs().to_vec();
    assert_eq!(
        dirs,
        vec![
            (Source::Given, PathBuf::from("/given")),
            (Source::Project, PathBuf::from("recipes")),
            (
                Source::User,
                Path::new("/home/x").join(".config").join("deskhand").join("recipes")
            ),
        ]
    );
    assert_eq!(
        SearchPath::standard(vec![], None).dirs().len(),
        1,
        "no home, no user directory"
    );
}
