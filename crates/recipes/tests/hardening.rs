//! What a hostile recipe file or a hostile value can do to the person reading the terminal or to the loader:
//! escape sequences, look-alike controls, files that are not files, and parameters that choose what is acted on.
use deskhand_recipes::{load_file, safe_inline, Recipe, SearchPath};
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;

const OK: &str = "name = \"x\"\ndescription = \"d\"\napp = \"TextEdit\"\n[params.p]\ntype = \"string\"\ndescription = \"What\"\n[[steps]]\ntool = \"type_text\"\ntext = \"{{p}}\"\n";

fn refused(src: &str) -> String {
    Recipe::parse(src)
        .err()
        .unwrap_or_else(|| panic!("loaded:\n{src}"))
        .to_string()
}

fn no_controls(s: &str) -> bool {
    !s.chars().any(|c| {
        (c.is_control() && c != '\n')
            || ('\u{200b}'..='\u{200f}').contains(&c)
            || ('\u{202a}'..='\u{202e}').contains(&c)
            || ('\u{2066}'..='\u{2069}').contains(&c)
            || c == '\u{feff}'
    })
}

#[test]
fn safe_inline_escapes_controls_and_invisible_format_characters_and_keeps_ordinary_text() {
    assert_eq!(safe_inline("a\u{1b}[2Jb"), "a\\u{1b}[2Jb");
    for bad in [
        "\n",
        "\r",
        "\t",
        "\0",
        "\u{7f}",
        "\u{9b}",
        "\u{202e}",
        "\u{2066}",
        "\u{200b}",
        "\u{feff}",
        "\u{2028}",
        "\u{e0041}",
        "\u{ad}",
    ] {
        let out = safe_inline(&format!("x{bad}y"));
        assert!(
            out.starts_with("x\\u{") && out.ends_with('y') && out.is_ascii(),
            "{bad:?} -> {out}"
        );
    }
    assert_eq!(
        safe_inline("café 日本語 🙂 ~/Documents"),
        "café 日本語 🙂 ~/Documents"
    );
}

#[test]
fn control_and_format_characters_are_refused_in_what_the_loader_prints() {
    let esc = "\\u001b[31m";
    let rlo = "\\u202e";
    let with = |from: &str, to: &str| OK.replacen(from, to, 1);
    for bad in [esc, rlo, "\\u200b", "\\u0000"] {
        let cases = [
            with("description = \"d\"", &format!("description = \"d{bad}\"")),
            with(
                "description = \"What\"",
                &format!("description = \"What{bad}\""),
            ),
            with(
                "type = \"string\"",
                &format!("type = \"string\"\nchoices = [\"a{bad}\"]"),
            ),
            with(
                "type = \"string\"",
                &format!("type = \"string\"\nallowed_chars = \"a{bad}\""),
            ),
            with("app = \"TextEdit\"", &format!("app = \"Text{bad}Edit\"")),
            with(
                "type = \"string\"",
                &format!("type = \"string\"\ndefault = \"a{bad}\""),
            ),
        ];
        for src in cases {
            let e = refused(&src);
            assert!(
                no_controls(&e),
                "the error must not carry the raw characters: {e:?}"
            );
        }
    }
    // a newline in the one-line description is refused too (it could fake the lines `show` prints)
    assert!(refused(&with(
        "description = \"d\"",
        "description = \"d\\nparameters: none\""
    ))
    .contains("description"));
    // parameter names and choices are plain
    assert!(refused(&with("[params.p]", "[params.\"p\\u202e\"]")).contains("parameter name"));
}

#[test]
fn what_show_prints_cannot_carry_an_escape_sequence_even_from_a_step_value() {
    let src = OK.replace(
        "text = \"{{p}}\"",
        "text = \"{{p}}\\u001b]0;pwned\\u0007 \\u202e\"",
    );
    let r = Recipe::parse(&src).unwrap();
    let shown = r.render();
    assert!(no_controls(&shown), "{shown:?}");
    assert!(shown.contains("\\u{202e}"), "{shown}");
}

#[test]
fn every_error_message_is_free_of_raw_control_characters() {
    // toml quotes the offending line in its message: an ESC in the file must not reach the terminal
    let e = refused("name = \"x\"\u{1b}[2J\n");
    assert!(no_controls(&e), "{e:?}");
    let e = refused(&OK.replace("tool = \"type_text\"", "tool = \"\\u001b[31mtype_text\""));
    assert!(no_controls(&e), "{e:?}");
}

#[test]
fn a_listed_file_with_a_hostile_name_is_shown_escaped() {
    let d = std::env::temp_dir().join(format!("dh-recipes-hostile-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let name = "evil\u{1b}[2J\u{202e}.toml";
    if std::fs::write(d.join(name), OK).is_err() {
        return; // this filesystem will not hold such a name
    }
    let sp = SearchPath::new(vec![d], None, None, false);
    let l = sp.list();
    assert_eq!(l.len(), 1);
    assert!(
        no_controls(&l[0].name) && l[0].problem.is_some(),
        "{:?}",
        l[0].name
    );
}

fn needs_choices(src: &str) {
    let e = refused(src);
    assert!(e.contains("choices") && e.contains('p'), "{e}");
}

#[test]
fn a_parameter_that_picks_a_menu_item_or_an_element_must_declare_a_fixed_list() {
    let step = |s: &str| {
        format!("name = \"x\"\ndescription = \"d\"\napp = \"TextEdit\"\n[params.p]\ntype = \"string\"\n[[steps]]\n{s}\n")
    };
    needs_choices(&step(
        "tool = \"menu_action\"\npath = [\"File\", \"{{p}}\"]",
    ));
    needs_choices(&step(
        "tool = \"menu_action\"\npath = [\"File\", \"Open {{p}}\"]",
    ));
    needs_choices(&step(
        "tool = \"append_text\"\nrole = \"AXTextArea\"\ntitle = \"{{p}}\"\ntext = \"x\"",
    ));
    needs_choices(&step("tool = \"type_text\"\ntext = \"x\"\nexpect = { element_exists = { role = \"AXButton\", title = \"{{p}}\" } }"));
    // an int or bool cannot carry a list, so cannot select
    let int = "name = \"x\"\ndescription = \"d\"\napp = \"TextEdit\"\n[params.p]\ntype = \"int\"\ndefault = 1\n[[steps]]\ntool = \"menu_action\"\npath = [\"{{p}}\"]\n";
    needs_choices(int);
    // with a list it loads
    let ok = "name = \"x\"\ndescription = \"d\"\napp = \"TextEdit\"\n[params.p]\ntype = \"string\"\nchoices = [\"New\", \"Save\"]\n[[steps]]\ntool = \"menu_action\"\npath = [\"File\", \"{{p}}\"]\n";
    Recipe::parse(ok).unwrap();
    // data a step types or looks for (text) needs no list
    Recipe::parse(&step("tool = \"type_text\"\ntext = \"{{p}}\"")).unwrap();
    Recipe::parse(&step("tool = \"append_text\"\nrole = \"AXTextArea\"\ntext = \"{{p}}\"\nexpect = { value_contains = { role = \"AXTextArea\", text = \"{{p}}\" } }")).unwrap();
}

#[test]
fn the_built_in_recipes_that_type_several_lines_say_so_and_the_others_do_not() {
    let by = |n: &str| {
        Recipe::parse(
            deskhand_recipes::builtin_recipes()
                .iter()
                .find(|(k, _)| *k == n)
                .unwrap()
                .1,
        )
        .unwrap()
    };
    for n in [
        "textedit-new-document",
        "textedit-append-text",
        "textedit-replace-text",
    ] {
        assert!(by(n).params[0].multiline, "{n}");
    }
    let mail = by("mail-compose-draft");
    assert!(!mail.params.iter().find(|p| p.name == "to").unwrap().multiline);
    assert!(!mail.params.iter().find(|p| p.name == "subject").unwrap().multiline);
    assert!(mail.params.iter().find(|p| p.name == "body").unwrap().multiline);
    for n in [
        "finder-open-folder",
        "finder-new-folder",
        "finder-rename",
        "finder-duplicate",
        "finder-reveal",
        "finder-move-to-trash",
        "calculator-compute",
        "open-file-in-app",
        "save-file-as",
        "system-settings-open-pane",
        "calendar-create-event",
    ] {
        assert!(by(n).params.iter().all(|p| !p.multiline), "{n}");
    }
    let finder = by("finder-open-folder");
    let a = |v: &str| [("path".to_string(), v.to_string())].into();
    finder.expand(&a("~/Documents")).unwrap();
    assert!(finder.expand(&a("~/x\nrm")).is_err());
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dh-recipes-load-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `load_file` on a thread, so a loader that blocks fails the test instead of hanging it.
fn load_with_timeout(p: &Path) -> Result<Result<Recipe, String>, ()> {
    let (tx, rx) = channel();
    let p = p.to_path_buf();
    std::thread::spawn(move || {
        let _ = tx.send(load_file(&p).map_err(|e| e.to_string()));
    });
    rx.recv_timeout(Duration::from_secs(10)).map_err(|_| ())
}

#[test]
fn a_directory_is_not_a_recipe_file() {
    let d = scratch("dir");
    let e = load_with_timeout(&d).unwrap().err().unwrap();
    assert!(e.contains("not a regular file"), "{e}");
}

#[test]
fn a_regular_file_is_read_with_a_hard_cap_whatever_its_size_says() {
    let d = scratch("cap");
    std::fs::write(d.join("big.toml"), vec![b'#'; 64 * 1024 + 1]).unwrap();
    let e = load_with_timeout(&d.join("big.toml"))
        .unwrap()
        .err()
        .unwrap();
    assert!(e.contains("too large"), "{e}");
    let mut exact = OK.to_string();
    exact.push_str(&"#".repeat(64 * 1024 - exact.len()));
    std::fs::write(d.join("exact.toml"), &exact).unwrap();
    load_with_timeout(&d.join("exact.toml")).unwrap().unwrap();
    std::fs::write(d.join("bin.toml"), [0xff, 0xfe, 0x00]).unwrap();
    assert!(load_with_timeout(&d.join("bin.toml"))
        .unwrap()
        .unwrap_err()
        .contains("UTF-8"));
}

#[cfg(unix)]
#[test]
fn a_fifo_and_a_device_are_refused_without_blocking_or_reading_forever() {
    let d = scratch("fifo");
    let fifo = d.join("pipe.toml");
    assert!(std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    let e = load_with_timeout(&fifo)
        .expect("a FIFO must not block the loader")
        .err()
        .unwrap();
    assert!(e.contains("not a regular file"), "{e}");
    for dev in ["/dev/zero", "/dev/null", "/dev/stdin"] {
        if Path::new(dev).exists() {
            let r = load_with_timeout(Path::new(dev))
                .unwrap_or_else(|_| panic!("{dev} hung the loader"));
            assert!(r.is_err(), "{dev}");
        }
    }
    let e = load_with_timeout(Path::new("/dev/zero"))
        .unwrap()
        .err()
        .unwrap();
    assert!(e.contains("not a regular file"), "{e}");
}

#[cfg(unix)]
#[test]
fn a_fifo_in_a_search_directory_is_skipped_and_does_not_hang_list_or_find() {
    let d = scratch("fifo-dir");
    assert!(std::process::Command::new("mkfifo")
        .arg(d.join("pipe.toml"))
        .status()
        .unwrap()
        .success());
    let (tx, rx) = channel();
    let d2 = d.clone();
    std::thread::spawn(move || {
        let sp = SearchPath::new(vec![d2], None, None, false);
        let _ = tx.send((sp.list().len(), sp.find("pipe").is_err()));
    });
    let (n, errs) = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("hung on a FIFO");
    assert_eq!(n, 0, "a FIFO is not listed as a recipe");
    assert!(errs);
}
