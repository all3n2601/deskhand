//! Loading and checking a recipe: everything wrong with a file is refused before anything runs.
use deskhand_recipes::Recipe;

const OK: &str = r#"
name = "type-hello"
description = "Type a line into TextEdit."
app = "TextEdit"

[params.text]
type = "string"
description = "What to type"
max_len = 200

[[steps]]
tool = "launch_app"

[[steps]]
tool = "type_text"
text = "{{text}}"
"#;

fn err(src: &str) -> String {
    match Recipe::parse(src) {
        Ok(r) => panic!("expected a refusal, loaded {}", r.name),
        Err(e) => e.to_string(),
    }
}

/// `OK` with one thing replaced, to say what a bad recipe looks like with the least noise.
fn with(from: &str, to: &str) -> String {
    assert!(
        OK.contains(from),
        "test bug: {from:?} is not in the base recipe"
    );
    OK.replacen(from, to, 1)
}

#[test]
fn a_good_recipe_loads_and_says_what_it_is() {
    let r = Recipe::parse(OK).unwrap();
    assert_eq!(
        (r.name.as_str(), r.app.as_str()),
        ("type-hello", "TextEdit")
    );
    assert_eq!(r.steps.len(), 2);
    assert_eq!(r.params.len(), 1);
    assert!(r.params[0].required);
}

#[test]
fn unknown_top_level_keys_and_missing_parts_are_refused() {
    assert!(err(&format!("{OK}\nextra = 1\n")).contains("extra"));
    for (from, to) in [
        ("name = \"type-hello\"\n", ""),
        ("app = \"TextEdit\"\n", ""),
        ("description = \"Type a line into TextEdit.\"\n", ""),
    ] {
        assert!(!err(&with(from, to)).is_empty());
    }
    assert!(
        err("name = \"x\"\napp = \"A\"\ndescription = \"d\"\n").contains("step"),
        "no steps"
    );
    assert!(
        err("this is not toml").to_lowercase().contains("toml")
            || err("this is not toml").contains("line")
    );
}

#[test]
fn the_name_is_a_plain_word_so_it_can_never_be_a_path() {
    for bad in [
        "../evil",
        "a/b",
        "A",
        "-x",
        "x y",
        "",
        "x.toml",
        &"a".repeat(65),
    ] {
        assert!(
            err(&with("name = \"type-hello\"", &format!("name = {bad:?}"))).contains("name"),
            "{bad:?}"
        );
    }
}

#[test]
fn an_unknown_tool_is_refused_and_so_are_the_tools_that_would_make_a_recipe_call_itself_or_another()
{
    assert!(err(&with("tool = \"type_text\"", "tool = \"rm_rf\"")).contains("rm_rf"));
    // run_steps is the way recipes run, not something a recipe may call: that would be recursion
    for t in [
        "run_steps",
        "recipe",
        "run_recipe",
        "include",
        "call",
        "read_tree",
        "screenshot",
        "clipboard_write",
    ] {
        let e = err(&with("tool = \"type_text\"", &format!("tool = {t:?}")));
        assert!(e.contains(t), "{t}: {e}");
    }
    assert!(err(&with("tool = \"type_text\"", "tool = \"run_steps\"")).contains("recurs"));
    assert!(err(&with("tool = \"type_text\"", "tool = \"recipe\"")).contains("recurs"));
}

#[test]
fn a_step_must_name_its_tool_as_plain_text() {
    assert!(err(&with("tool = \"type_text\"", "tool = 5")).contains("tool"));
    assert!(err(&with("tool = \"type_text\"\ntext", "text")).contains("tool"));
}

#[test]
fn the_tool_and_the_app_can_never_be_a_parameter() {
    for (from, to) in [
        ("tool = \"type_text\"", "tool = \"{{text}}\""),
        ("tool = \"type_text\"", "tool = \"type_{{text}}\""),
        ("app = \"TextEdit\"", "app = \"{{text}}\""),
        ("app = \"TextEdit\"", "app = \"Text{{text}}\""),
    ] {
        let e = err(&with(from, to));
        assert!(e.contains("never a parameter"), "{to}: {e}");
    }
}

#[test]
fn a_step_may_only_name_the_recipes_own_app() {
    let e = err(&with(
        "tool = \"launch_app\"",
        "tool = \"launch_app\"\napp = \"Terminal\"",
    ));
    assert!(e.contains("Terminal") && e.contains("TextEdit"), "{e}");
    // naming the same app is fine
    Recipe::parse(&with(
        "tool = \"launch_app\"",
        "tool = \"launch_app\"\napp = \"TextEdit\"",
    ))
    .unwrap();
}

#[test]
fn parameters_go_only_into_data_fields() {
    // `key`, `verb`, `id`, `role`, `op`, `name` choose what happens, so they are written out in the recipe
    let cases = [
        ("press_key", "key = \"{{text}}\""),
        ("perform", "id = \"0.1\"\nverb = \"{{text}}\""),
        ("press", "id = \"{{text}}\""),
        ("type_secret", "name = \"{{text}}\""),
        ("append_text", "role = \"{{text}}\"\ntext = \"x\""),
        ("manage_window", "id = \"0\"\nop = \"{{text}}\""),
    ];
    for (tool, body) in cases {
        let src = with(
            "[[steps]]\ntool = \"type_text\"\ntext = \"{{text}}\"",
            &format!("[[steps]]\ntool = {tool:?}\n{body}"),
        );
        let e = err(&src);
        assert!(e.contains("parameter") || e.contains("{{"), "{tool}: {e}");
    }
}

#[test]
fn an_unknown_parameter_is_refused_and_so_is_a_declared_one_nothing_uses() {
    assert!(err(&with("text = \"{{text}}\"", "text = \"{{nope}}\"")).contains("nope"));
    let unused = format!("{OK}\n[params.spare]\ntype = \"string\"\n");
    assert!(err(&unused).contains("spare"));
    assert!(err(&with("text = \"{{text}}\"", "text = \"{{text\"")).contains("{{"));
    assert!(err(&with("text = \"{{text}}\"", "text = \"}}{{text}}\"")).contains("}}"));
    assert!(err(&with("text = \"{{text}}\"", "text = \"{{}}\"")).contains("{{"));
    assert!(err(&with("text = \"{{text}}\"", "text = \"{{ te xt }}\"")).contains("te xt"));
}

#[test]
fn an_unknown_field_on_a_step_is_refused() {
    let e = err(&with(
        "text = \"{{text}}\"",
        "text = \"{{text}}\"\nverb = \"rm\"",
    ));
    assert!(e.contains("verb") && e.contains("type_text"), "{e}");
    // a recipe cannot turn on the things the batch itself owns
    for f in [
        "dry_run = true",
        "return_state = true",
        "state_mode = \"full\"",
    ] {
        let e = err(&with(
            "text = \"{{text}}\"",
            &format!("text = \"{{{{text}}}}\"\n{f}"),
        ));
        assert!(
            e.contains(f.split(' ').next().unwrap()) && e.contains("a recipe cannot"),
            "{f}: {e}"
        );
    }
}

#[test]
fn a_bad_verb_key_or_missing_argument_is_refused_the_way_run_steps_refuses_it() {
    let step = |s: &str| {
        format!("name = \"x\"\ndescription = \"d\"\napp = \"TextEdit\"\n[[steps]]\n{s}\n")
    };
    assert!(err(&step(
        "tool = \"perform\"\nid = \"0.1\"\nverb = \"explode\""
    ))
    .contains("verb"));
    assert!(err(&step("tool = \"press_key\"\nkey = \"hyperspace\"")).contains("not a key"));
    assert!(err(&step("tool = \"menu_action\"\npath = []")).contains("path"));
    assert!(err(&step("tool = \"type_text\"")).contains("text"));
    Recipe::parse(&step("tool = \"press_key\"\nkey = \"Return\"")).unwrap();
    Recipe::parse(&step("tool = \"perform\"\nid = \"0.1\"\nverb = \"focus\"")).unwrap();
}

#[test]
fn a_recipe_has_between_one_and_twenty_steps() {
    let steps = |n: usize| {
        format!(
            "name = \"x\"\ndescription = \"d\"\napp = \"TextEdit\"\n{}",
            "[[steps]]\ntool = \"press_key\"\nkey = \"Return\"\n".repeat(n)
        )
    };
    Recipe::parse(&steps(20)).unwrap();
    assert!(err(&steps(21)).contains("20"));
    assert!(err(&steps(0)).contains("step"));
}

#[test]
fn a_file_over_the_size_cap_is_refused_before_it_is_parsed() {
    let big = format!("{OK}\n# {}\n", "x".repeat(70_000));
    assert!(err(&big).contains("too large"));
}

#[test]
fn parameter_declarations_are_checked() {
    // a parameter name is a plain word
    assert!(err(
        &with("[params.text]", "[params.\"Bad Name\"]").replace("{{text}}", "{{Bad Name}}")
    )
    .contains("Bad Name"));
    // unknown type, unknown key
    assert!(err(&with("type = \"string\"", "type = \"blob\"")).contains("blob"));
    assert!(err(&with("max_len = 200", "max_len = 200\nsecret = true")).contains("secret"));
    // a cap above the hard limit is refused, not silently lowered
    assert!(err(&with("max_len = 200", "max_len = 999999")).contains("max_len"));
    assert!(err(&with("max_len = 200", "max_len = 0")).contains("max_len"));
    // required and a default contradict each other
    assert!(err(&with("max_len = 200", "required = true\ndefault = \"hi\"")).contains("default"));
    // a default has to satisfy its own rules
    assert!(err(&with("max_len = 200", "max_len = 2\ndefault = \"long\"")).contains("default"));
    assert!(err(&with(
        "max_len = 200",
        "choices = [\"a\", \"b\"]\ndefault = \"c\""
    ))
    .contains("default"));
    // integers need numbers, bounds the right way round
    assert!(err(
        &with("type = \"string\"", "type = \"int\"\ndefault = \"x\"").replace("max_len = 200", "")
    )
    .contains("default"));
    assert!(err(
        &with("type = \"string\"", "type = \"int\"").replace("max_len = 200", "min = 5\nmax = 1")
    )
    .contains("min"));
}

#[test]
fn a_recipe_with_a_default_does_not_require_the_parameter() {
    let r = Recipe::parse(&with("max_len = 200", "max_len = 200\ndefault = \"hi\"")).unwrap();
    assert!(!r.params[0].required);
}

#[test]
fn the_files_in_the_repo_that_say_what_a_recipe_is_have_one_example_that_loads() {
    // the doc's example is the first recipe in docs/recipes.md between the fences; keep it honest
    // a Windows checkout may have turned the line endings into CRLF
    let doc = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("docs")
            .join("recipes.md"),
    )
    .unwrap()
    .replace("\r\n", "\n");
    let start = doc
        .find("```toml\n")
        .expect("docs/recipes.md has a toml example")
        + 8;
    let end = start + doc[start..].find("```").unwrap();
    Recipe::parse(&doc[start..end]).unwrap();
}

#[test]
fn a_recipe_may_quit_its_app_only_because_run_steps_may_and_never_zoom_or_force() {
    // quit_app is a run_steps tool, so it is a recipe tool; it takes no argument but the app (which a recipe fixes)
    let with_quit = |extra: &str| format!("{OK}\n[[steps]]\ntool = \"quit_app\"\n{extra}");
    Recipe::parse(&with_quit("")).expect("a quit step loads");
    for extra in [
        "force = true",
        "text = \"{{text}}\"",
        "dry_run = true",
        "expect = {}",
    ] {
        assert!(
            Recipe::parse(&with_quit(extra)).is_err(),
            "{extra}: quit_app takes nothing"
        );
    }
    // zoom is a read, not a step of run_steps, so not of a recipe
    let zoom = format!("{OK}\n[[steps]]\ntool = \"zoom\"\nx = 0\ny = 0\nw = 50\nh = 50\n");
    assert!(err(&zoom).contains("`zoom` cannot be used in a recipe"));
    assert!(
        deskhand_mcp::STEP_TOOLS.contains(&"quit_app")
            && !deskhand_mcp::STEP_TOOLS.contains(&"zoom")
    );
}

#[test]
fn when_requires_a_declared_bool_parameter_and_risky_must_be_bool() {
    let base = r#"
name = "cal"
description = "Test when and risky."
app = "Calendar"
[params.title]
type = "string"
[params.confirm]
type = "bool"
default = false
[[steps]]
tool = "type_text"
text = "{{title}}"
[[steps]]
tool = "press"
role = "AXButton"
title = "Save"
when = "confirm"
risky = true
"#;
    let r = Recipe::parse(base).unwrap();
    assert!(r.steps[1].risky);
    assert_eq!(r.steps[1].when.as_deref(), Some("confirm"));
    let shown = r.render();
    assert!(shown.contains("[when confirm]") && shown.contains("[risky]"), "{shown}");

    // confirm=false omits step 2; confirm=true includes it with risky=true
    let off = r.expand(&[("title".into(), "Meet".into())].into()).unwrap();
    assert_eq!(off.steps.len(), 1);
    let on = r.expand(&[("title".into(), "Meet".into()), ("confirm".into(), "true".into())].into()).unwrap();
    assert_eq!(on.steps.len(), 2);
    assert_eq!(on.steps[1]["risky"], serde_json::json!(true));

    // non-bool parameter in `when` is refused
    assert!(err(&base.replace("type = \"bool\"\ndefault = false", "type = \"string\"")).contains("bool"));
    // unknown param in `when` is refused
    assert!(err(&base.replace("when = \"confirm\"", "when = \"nope\"")).contains("nope"));
    // placeholder syntax in `when` is refused
    assert!(err(&base.replace("when = \"confirm\"", "when = \"{{confirm}}\"")).contains("when"));
    // non-bool `risky` is refused
    assert!(err(&base.replace("risky = true", "risky = \"yes\"")).contains("risky"));
    // if every step has `when`, confirm=false leaves 0 steps, which is refused at parse time
    let all_gated = r#"
name = "cal"
description = "All steps gated."
app = "Calendar"
[params.confirm]
type = "bool"
default = false
[[steps]]
tool = "press"
role = "AXButton"
title = "Save"
when = "confirm"
"#;
    assert!(err(all_gated).contains("step"));
}
