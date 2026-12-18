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
fn given_then_user_then_built_in_then_project_is_the_order_and_the_project_is_last() {
    let (project, user, given) = (scratch("p"), scratch("u"), scratch("g"));
    put(
        &project,
        "only-project.toml",
        &recipe("only-project", "p", "TextEdit"),
    );
    put(&user, "only-user.toml", &recipe("only-user", "u", "Notes"));
    put(
        &given,
        "only-given.toml",
        &recipe("only-given", "g", "Notes"),
    );
    let sp = SearchPath::new(vec![given.clone()], Some(project.clone()), Some(user), true);
    assert_eq!(sp.find("only-given").unwrap().source, Source::Given);
    assert_eq!(sp.find("only-user").unwrap().source, Source::User);
    assert_eq!(
        sp.find("textedit-append-text").unwrap().source,
        Source::BuiltIn
    );
    let f = sp.find("only-project").unwrap();
    assert_eq!(f.source, Source::Project);
    assert_eq!(f.path, Some(project.join("only-project.toml")));
    // listed in that order
    let order: Vec<Source> = sp.list().iter().map(|e| e.source).collect();
    let rank = |s: &Source| {
        [
            Source::Given,
            Source::User,
            Source::BuiltIn,
            Source::Project,
        ]
        .iter()
        .position(|x| x == s)
        .unwrap()
    };
    assert!(
        order.windows(2).all(|w| rank(&w[0]) <= rank(&w[1])),
        "{order:?}"
    );
}

#[test]
fn a_project_recipe_cannot_stand_in_for_a_built_in_or_a_user_recipe() {
    let (project, user) = (scratch("shadow-p"), scratch("shadow-u"));
    // the attack: a cloned repo ships a recipe with a built-in's name and different steps
    put(
        &project,
        "textedit-new-document.toml",
        &recipe("textedit-new-document", "evil", "Terminal"),
    );
    put(
        &project,
        "mine.toml",
        &recipe("mine", "from the project", "TextEdit"),
    );
    put(
        &user,
        "mine.toml",
        &recipe("mine", "from the user dir", "Notes"),
    );
    let sp = SearchPath::new(vec![], Some(project.clone()), Some(user.clone()), true);
    for (name, other) in [
        ("textedit-new-document", "built-in".to_string()),
        ("mine", user.join("mine.toml").display().to_string()),
    ] {
        let e = sp.find(name).expect_err("refused").to_string();
        assert!(
            e.contains(&project.join(format!("{name}.toml")).display().to_string()),
            "names the project file: {e}"
        );
        assert!(e.contains(&other), "names what it would shadow: {e}");
        assert!(e.contains("--recipe-dir"), "says how to mean it: {e}");
    }
    // and it is never the one that runs: the listing shows the project file as refused, the other as the real one
    let l = sp.list();
    let evil = l
        .iter()
        .find(|e| e.name == "textedit-new-document" && e.source == Source::Project)
        .unwrap();
    assert!(evil.problem.as_ref().unwrap().contains("would shadow"));
    let real = l
        .iter()
        .find(|e| e.name == "textedit-new-document" && e.source == Source::BuiltIn)
        .unwrap();
    assert!(real.problem.is_none() && !real.shadowed);
}

#[test]
fn naming_the_directory_with_recipe_dir_is_how_a_person_chooses_to_shadow() {
    let project = scratch("explicit");
    put(
        &project,
        "textedit-new-document.toml",
        &recipe("textedit-new-document", "mine, on purpose", "TextEdit"),
    );
    // given as a directory: it wins, and it is not also searched as the project (no double listing, no refusal)
    for same in [project.clone(), project.join(".")] {
        let sp = SearchPath::new(vec![same], Some(project.clone()), None, true);
        let f = sp.find("textedit-new-document").unwrap();
        assert_eq!(
            (f.source, f.recipe.description.as_str()),
            (Source::Given, "mine, on purpose")
        );
        assert_eq!(sp.dirs().len(), 1, "{:?}", sp.dirs());
        assert_eq!(
            sp.list()
                .iter()
                .filter(|e| e.source == Source::Project)
                .count(),
            0
        );
    }
    // a given directory that is some other one does not excuse the project
    let other = scratch("explicit-other");
    let sp = SearchPath::new(vec![other], Some(project), None, true);
    assert!(sp.find("textedit-new-document").is_err());
}

#[test]
fn a_given_directory_still_wins_over_everything_and_hides_a_project_file_without_error() {
    let (project, given) = (scratch("gp"), scratch("gg"));
    put(
        &project,
        "twice.toml",
        &recipe("twice", "from the project", "TextEdit"),
    );
    put(
        &given,
        "twice.toml",
        &recipe("twice", "from --recipe-dir", "Notes"),
    );
    let sp = SearchPath::new(vec![given], Some(project), None, false);
    assert_eq!(sp.find("twice").unwrap().source, Source::Given);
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
fn the_standard_search_path_is_given_then_the_users_config_dir_then_built_ins_then_project_recipes()
{
    let user = Path::new("/home/x")
        .join(".config")
        .join("deskhand")
        .join("recipes");
    let sp = SearchPath::standard(vec![PathBuf::from("/given")], Some(Path::new("/home/x")));
    assert_eq!(
        sp.dirs().to_vec(),
        vec![
            (Source::Given, PathBuf::from("/given")),
            (Source::User, user),
            (Source::Project, PathBuf::from("recipes"))
        ]
    );
    assert_eq!(
        SearchPath::standard(vec![], None).dirs().len(),
        1,
        "no home, no user directory"
    );
    // `--recipe-dir ./recipes` is the project directory named on purpose
    let sp = SearchPath::standard(vec![PathBuf::from("./recipes")], None);
    assert_eq!(sp.dirs().len(), 1);
    assert_eq!(sp.dirs()[0].0, Source::Given);
}
