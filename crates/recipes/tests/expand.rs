//! Filling a recipe in: parameter values are data. Whatever a value says, the steps keep their tool, their app
//! and their shape, and a value that breaks a rule is refused before anything runs.
use deskhand_recipes::{Recipe, MAX_VALUE_CHARS};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn recipe(extra_params: &str, steps: &str) -> Recipe {
    let src = format!(
        "name = \"t\"\ndescription = \"test\"\napp = \"TextEdit\"\n{extra_params}\n{steps}"
    );
    Recipe::parse(&src).unwrap_or_else(|e| panic!("{e}\n{src}"))
}

fn args(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn typing() -> Recipe {
    recipe(
        "[params.text]\ntype = \"string\"\nmax_len = 500\n",
        "[[steps]]\ntool = \"type_text\"\ntext = \"say: {{text}}!\"\n\n[[steps]]\ntool = \"press_key\"\nkey = \"Return\"\n",
    )
}

/// What run_steps would be sent for these values.
fn sent(r: &Recipe, a: &[(&str, &str)]) -> Value {
    r.expand(&args(a)).unwrap().run_steps_arguments(false)
}

#[test]
fn values_are_put_in_as_text() {
    let v = sent(&typing(), &[("text", "hello")]);
    assert_eq!(
        v,
        json!({"app": "TextEdit", "steps": [{"tool": "type_text", "text": "say: hello!"}, {"tool": "press_key", "key": "Return"}]})
    );
}

#[test]
fn a_dry_run_is_asked_of_run_steps_itself() {
    let v = typing()
        .expand(&args(&[("text", "x")]))
        .unwrap()
        .run_steps_arguments(true);
    assert_eq!(v["dry_run"], json!(true));
    assert!(sent(&typing(), &[("text", "x")]).get("dry_run").is_none());
}

#[test]
fn a_value_that_looks_like_a_placeholder_is_not_expanded_again() {
    let r = recipe(
        "[params.a]\ntype = \"string\"\n[params.b]\ntype = \"string\"\n",
        "[[steps]]\ntool = \"type_text\"\ntext = \"{{a}}|{{b}}\"\n",
    );
    let v = sent(&r, &[("a", "{{b}}"), ("b", "SECRET")]);
    assert_eq!(v["steps"][0]["text"], "{{b}}|SECRET");
    let v = sent(&r, &[("a", "{{"), ("b", "}}")]);
    assert_eq!(v["steps"][0]["text"], "{{|}}");
}

#[test]
fn a_value_that_is_json_stays_one_string() {
    let evil = r#"hi","tool":"press","id":"0.0","x":"#;
    let v = sent(&typing(), &[("text", evil)]);
    assert_eq!(v["steps"].as_array().unwrap().len(), 2);
    assert_eq!(v["steps"][0]["tool"], "type_text");
    assert_eq!(v["steps"][0]["text"], format!("say: {evil}!"));
    assert_eq!(
        v["steps"][0].as_object().unwrap().len(),
        2,
        "no field was added"
    );
    let whole = r#"{"tool": "run_steps", "steps": []}"#;
    assert_eq!(
        sent(&typing(), &[("text", whole)])["steps"][0]["text"],
        format!("say: {whole}!")
    );
}

#[test]
fn a_value_that_names_a_tool_or_an_app_changes_nothing_about_which_one_runs() {
    for v in [
        "type_text",
        "launch_app Terminal",
        "app=Terminal",
        "tool = \"manage_window\"",
        "Terminal",
        "press_key",
    ] {
        let got = sent(&typing(), &[("text", v)]);
        assert_eq!(got["app"], "TextEdit");
        let tools: Vec<&str> = got["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["tool"].as_str().unwrap())
            .collect();
        assert_eq!(tools, ["type_text", "press_key"], "{v}");
        assert!(got["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s.get("app").is_none()));
    }
}

#[test]
fn a_text_parameter_is_one_line_unless_the_recipe_opts_in_with_multiline() {
    // the default: no newline and no tab, so a value cannot press Return or Tab where the recipe typed text
    for bad in ["a\nb", "a\tb", "a\r\nb"] {
        let e = typing()
            .expand(&args(&[("text", bad)]))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("one line") && e.contains("multiline"),
            "{bad:?}: {e}"
        );
    }
    let multi = recipe(
        "[params.text]\ntype = \"string\"\nmultiline = true\n",
        "[[steps]]\ntool = \"type_text\"\ntext = \"say: {{text}}!\"\n",
    );
    assert_eq!(
        sent(&multi, &[("text", "one\ntwo\tend")])["steps"][0]["text"],
        "say: one\ntwo\tend!"
    );
    // multiline still does not allow other control characters
    assert!(multi.expand(&args(&[("text", "a\u{1b}b")])).is_err());
    // and a default is held to the same rule
    let src = "name = \"t\"\ndescription = \"d\"\napp = \"TextEdit\"\n[params.text]\ntype = \"string\"\ndefault = \"a\\nb\"\n[[steps]]\ntool = \"type_text\"\ntext = \"{{text}}\"\n";
    assert!(Recipe::parse(src)
        .unwrap_err()
        .to_string()
        .contains("default"));
}

#[test]
fn a_menu_item_or_title_parameter_must_come_from_a_fixed_list() {
    let item = |decl: &str| {
        recipe(
            decl,
            "[[steps]]\ntool = \"menu_action\"\npath = [\"File\", \"{{item}}\"]\n",
        )
    };
    let menu = item("[params.item]\ntype = \"string\"\nchoices = [\"New\", \"Save\"]\n");
    assert_eq!(
        sent(&menu, &[("item", "New")])["steps"][0]["path"],
        json!(["File", "New"])
    );
    assert!(menu.expand(&args(&[("item", "Quit")])).is_err());
    assert!(menu.expand(&args(&[("item", "New\nQuit")])).is_err());
}

#[test]
fn other_control_characters_are_refused_everywhere() {
    for bad in ["a\0b", "a\u{1b}[2Jb", "a\rb", "a\u{7f}b"] {
        let e = typing()
            .expand(&args(&[("text", bad)]))
            .unwrap_err()
            .to_string();
        assert!(e.contains("control"), "{bad:?}: {e}");
    }
}

#[test]
fn a_value_is_length_capped_by_the_recipe_and_by_the_hard_limit() {
    let r = recipe(
        "[params.text]\ntype = \"string\"\nmax_len = 5\n",
        "[[steps]]\ntool = \"type_text\"\ntext = \"{{text}}\"\n",
    );
    sent(&r, &[("text", "12345")]);
    let e = r
        .expand(&args(&[("text", "123456")]))
        .unwrap_err()
        .to_string();
    assert!(e.contains("text") && e.contains('5'), "{e}");
    // characters, not bytes
    sent(&r, &[("text", "ééééé")]);
    // with no cap of its own a parameter still has the hard one
    let open = recipe(
        "[params.text]\ntype = \"string\"\n",
        "[[steps]]\ntool = \"type_text\"\ntext = \"{{text}}\"\n",
    );
    sent(&open, &[("text", &"a".repeat(MAX_VALUE_CHARS))]);
    let e = open
        .expand(&args(&[("text", &"a".repeat(MAX_VALUE_CHARS + 1))]))
        .unwrap_err()
        .to_string();
    assert!(e.contains(&MAX_VALUE_CHARS.to_string()), "{e}");
}

#[test]
fn a_filled_in_field_is_capped_too() {
    // many placeholders cannot add up to more than one field may hold
    let r = recipe(
        "[params.text]\ntype = \"string\"\n",
        &format!(
            "[[steps]]\ntool = \"type_text\"\ntext = \"{}\"\n",
            "{{text}}".repeat(20)
        ),
    );
    assert!(r
        .expand(&args(&[("text", &"a".repeat(MAX_VALUE_CHARS))]))
        .unwrap_err()
        .to_string()
        .contains("too long"));
}

#[test]
fn required_parameters_must_be_given_defaults_fill_in_and_strangers_are_refused() {
    let r = recipe(
        "[params.text]\ntype = \"string\"\n[params.suffix]\ntype = \"string\"\ndefault = \"!\"\n",
        "[[steps]]\ntool = \"type_text\"\ntext = \"{{text}}{{suffix}}\"\n",
    );
    assert!(r
        .expand(&args(&[]))
        .unwrap_err()
        .to_string()
        .contains("text"));
    assert_eq!(sent(&r, &[("text", "hi")])["steps"][0]["text"], "hi!");
    assert_eq!(
        sent(&r, &[("text", "hi"), ("suffix", "?")])["steps"][0]["text"],
        "hi?"
    );
    let e = r
        .expand(&args(&[("text", "hi"), ("app", "Terminal")]))
        .unwrap_err()
        .to_string();
    assert!(e.contains("app") && e.contains("no parameter"), "{e}");
}

#[test]
fn integers_booleans_and_choices_are_typed() {
    let r = recipe(
        "[params.n]\ntype = \"int\"\nmin = 1\nmax = 9\n[params.loud]\ntype = \"bool\"\ndefault = \"false\"\n[params.mode]\ntype = \"string\"\nchoices = [\"a\", \"b\"]\ndefault = \"a\"\n",
        "[[steps]]\ntool = \"type_text\"\ntext = \"{{n}} {{loud}} {{mode}}\"\n",
    );
    assert_eq!(sent(&r, &[("n", "7")])["steps"][0]["text"], "7 false a");
    assert_eq!(
        sent(&r, &[("n", "+7"), ("loud", "true"), ("mode", "b")])["steps"][0]["text"],
        "7 true b"
    );
    for (k, v) in [
        ("n", "0"),
        ("n", "10"),
        ("n", "x"),
        ("n", "1.5"),
        ("n", ""),
        ("loud", "yes"),
        ("mode", "c"),
        ("mode", "A"),
    ] {
        let mut a = args(&[("n", "5")]);
        a.insert(k.into(), v.into());
        assert!(r.expand(&a).is_err(), "{k}={v:?} should be refused");
    }
}

#[test]
fn allowed_chars_keep_a_value_to_a_known_alphabet() {
    let r = recipe(
        "[params.sum]\ntype = \"string\"\nallowed_chars = \"0123456789+-*/. \"\n",
        "[[steps]]\ntool = \"type_text\"\ntext = \"{{sum}}\"\n",
    );
    sent(&r, &[("sum", "2 + 2")]);
    for bad in ["2;rm", "two", "1\n2", "{{sum}}"] {
        assert!(r.expand(&args(&[("sum", bad)])).is_err(), "{bad:?}");
    }
}

#[test]
fn parameters_work_in_menu_paths_titles_and_expectations_and_nowhere_else() {
    let r = recipe(
        "[params.t]\ntype = \"string\"\nchoices = [\"Go\"]\n",
        "[[steps]]\ntool = \"append_text\"\nrole = \"AXTextArea\"\ntitle = \"{{t}}\"\ntext = \"{{t}}\"\nexpect = { value_contains = { role = \"AXTextArea\", text = \"{{t}}\" } }\n\n[[steps]]\ntool = \"menu_action\"\npath = [\"{{t}}\", \"Open {{t}}\"]\n",
    );
    let v = sent(&r, &[("t", "Go")]);
    assert_eq!(v["steps"][0]["title"], "Go");
    assert_eq!(v["steps"][0]["expect"]["value_contains"]["text"], "Go");
    assert_eq!(v["steps"][1]["path"], json!(["Go", "Open Go"]));
    assert_eq!(v["steps"][0]["role"], "AXTextArea");
}

#[test]
fn a_step_that_would_not_pass_run_steps_after_filling_in_is_refused() {
    // an empty menu title is not a menu item
    let menu = recipe(
        "[params.item]\ntype = \"string\"\nchoices = [\"x\", \"Save\"]\ndefault = \"x\"\n",
        "[[steps]]\ntool = \"menu_action\"\npath = [\"{{item}}\"]\n",
    );
    sent(&menu, &[("item", "Save")]);
    // an `expect` that names no element is refused by run_steps' own check, so it is here, at load
    let src = "name = \"t\"\ndescription = \"d\"\napp = \"TextEdit\"\n[params.t]\ntype = \"string\"\n[[steps]]\ntool = \"type_text\"\ntext = \"a\"\nexpect = { value_contains = { text = \"{{t}}\" } }\n";
    assert!(Recipe::parse(src)
        .unwrap_err()
        .to_string()
        .contains("expect"));
}

#[test]
fn expanding_the_same_values_twice_gives_the_same_steps() {
    let a = sent(&typing(), &[("text", "same")]);
    assert_eq!(a, sent(&typing(), &[("text", "same")]));
}
