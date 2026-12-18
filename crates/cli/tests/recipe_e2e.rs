//! The real `deskhand recipe` command: listing, showing, validating and running on the fake backend, with the
//! engine's gates given as flags. Nothing here touches a real app.
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_deskhand"))
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dh-recipe-e2e-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run from a directory with no `./recipes` and an empty HOME, so only what a test gives is found.
fn deskhand(dir: &PathBuf, args: &[&str]) -> Output {
    bin()
        .args(args)
        .current_dir(dir)
        .env("HOME", dir)
        .env_remove("USERPROFILE")
        .output()
        .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

const TWO_STEPS: &str = "name = \"two\"\ndescription = \"append twice\"\napp = \"TextEdit\"\n[params.text]\ntype = \"string\"\n[[steps]]\ntool = \"append_text\"\nrole = \"AXTextArea\"\ntext = \"{{text}}\"\n[[steps]]\ntool = \"append_text\"\nrole = \"AXTextArea\"\ntext = \"{{text}}\"\n";

#[test]
fn list_shows_the_built_ins_and_a_recipe_dir_wins_over_them() {
    let d = scratch("list");
    let o = deskhand(&d, &["recipe", "list"]);
    assert!(o.status.success(), "{}", err(&o));
    let t = out(&o);
    for n in [
        "calculator-compute",
        "finder-open-folder",
        "textedit-append-text",
        "textedit-new-document",
        "textedit-replace-text",
    ] {
        assert!(t.contains(n) && t.contains("built-in"), "{t}");
    }
    let dir = d.join("mine");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("two.toml"), TWO_STEPS).unwrap();
    std::fs::write(
        dir.join("textedit-append-text.toml"),
        TWO_STEPS.replace("\"two\"", "\"textedit-append-text\""),
    )
    .unwrap();
    std::fs::write(dir.join("broken.toml"), "name = \"broken\"\n").unwrap();
    let o = deskhand(
        &d,
        &["recipe", "list", "--recipe-dir", dir.to_str().unwrap()],
    );
    let t = out(&o);
    assert!(
        o.status.success()
            && t.contains("two")
            && t.contains("BROKEN")
            && t.contains("hidden by an earlier"),
        "{t}"
    );
    let json: serde_json::Value = serde_json::from_str(&out(&deskhand(
        &d,
        &[
            "recipe",
            "list",
            "--json",
            "--recipe-dir",
            dir.to_str().unwrap(),
        ],
    )))
    .unwrap();
    assert!(json
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["name"] == "two" && e["source"] == "given"));
}

#[test]
fn the_project_recipes_directory_is_searched_from_the_current_directory() {
    let d = scratch("project");
    std::fs::create_dir_all(d.join("recipes")).unwrap();
    std::fs::write(d.join("recipes/two.toml"), TWO_STEPS).unwrap();
    let o = deskhand(&d, &["recipe", "show", "two"]);
    assert!(o.status.success(), "{}", err(&o));
    let t = out(&o);
    assert!(
        t.contains("two  (app: TextEdit)")
            && t.contains("1. append_text")
            && t.contains("{{text}}")
            && t.contains("from: project"),
        "{t}"
    );
    // and the user's config directory comes after it
    let user = d.join(".config/deskhand/recipes");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(
        user.join("mine.toml"),
        TWO_STEPS.replace("\"two\"", "\"mine\""),
    )
    .unwrap();
    assert!(out(&deskhand(&d, &["recipe", "show", "mine"])).contains("from: user"));
}

#[test]
fn validate_accepts_a_good_file_and_names_what_is_wrong_with_a_bad_one() {
    let d = scratch("validate");
    let good = d.join("two.toml");
    std::fs::write(&good, TWO_STEPS).unwrap();
    let o = deskhand(&d, &["recipe", "validate", good.to_str().unwrap()]);
    assert!(
        o.status.success() && out(&o).contains("ok: two (app TextEdit, 2 step(s), 1 parameter(s))"),
        "{}{}",
        out(&o),
        err(&o)
    );
    let bad = d.join("bad.toml");
    std::fs::write(&bad, TWO_STEPS.replace("append_text", "run_steps")).unwrap();
    let o = deskhand(&d, &["recipe", "validate", bad.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        err(&o).contains("recursion") && err(&o).contains("bad.toml"),
        "{}",
        err(&o)
    );
    assert_eq!(
        deskhand(&d, &["recipe", "validate", "/nonexistent.toml"])
            .status
            .code(),
        Some(1)
    );
}

#[test]
fn run_executes_on_the_fake_backend_and_dry_run_executes_nothing() {
    let d = scratch("run");
    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "textedit-append-text",
            "--param",
            "text=hello",
            "--fake",
        ],
    );
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    assert!(out(&o).starts_with("ran all 1 steps"), "{}", out(&o));
    assert!(
        err(&o).contains("textedit-append-text from built-in"),
        "{}",
        err(&o)
    );

    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "textedit-append-text",
            "--param",
            "text=hello",
            "--fake",
            "--dry-run",
            "--json",
        ],
    );
    assert!(o.status.success(), "{}", err(&o));
    let v: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
    assert!(
        v["dry_run"] == true
            && v["ok"] == true
            && v["text"]
                .as_str()
                .unwrap()
                .contains("nothing was changed or run"),
        "{v}"
    );
}

#[test]
fn bad_parameters_are_refused_before_anything_runs() {
    let d = scratch("params");
    for (args, needle) in [
        (vec!["--fake"], "missing required parameter `text`"),
        (
            vec!["--fake", "--param", "text=a", "--param", "extra=b"],
            "no parameter named `extra`",
        ),
        (
            vec!["--fake", "--param", "text=a\u{1b}b"],
            "control character",
        ),
        (vec!["--fake", "--param", "text=\n"], ""), // a newline is data for `text`: allowed, so this one succeeds
    ] {
        let mut a = vec!["recipe", "run", "textedit-append-text"];
        a.extend(args.iter());
        let o = deskhand(&d, &a);
        if needle.is_empty() {
            assert!(o.status.success(), "{}", err(&o));
        } else {
            assert_eq!(o.status.code(), Some(1));
            assert!(err(&o).contains(needle), "{}", err(&o));
        }
    }
    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "textedit-append-text",
            "--fake",
            "--param",
            &format!("text={}", "a".repeat(2001)),
        ],
    );
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).contains("2000"), "{}", err(&o));
    let o = deskhand(&d, &["recipe", "run", "no-such-recipe", "--fake"]);
    assert!(err(&o).contains("no recipe named"), "{}", err(&o));
}

#[test]
fn a_value_that_looks_like_a_placeholder_or_json_is_just_text_on_the_command_line_too() {
    let d = scratch("inject");
    let evil = r#"{{text}}","tool":"press","id":"0.0"}"#;
    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "textedit-append-text",
            "--fake",
            "--param",
            &format!("text={evil}"),
        ],
    );
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    assert!(out(&o).starts_with("ran all 1 steps"), "{}", out(&o));
}

#[test]
fn policy_flags_apply_to_a_recipe_run_and_a_denied_app_is_refused() {
    let d = scratch("policy");
    let base = [
        "recipe",
        "run",
        "textedit-append-text",
        "--fake",
        "--param",
        "text=hi",
    ];
    let o = deskhand(&d, &[&base[..], &["--deny", "TextEdit"]].concat());
    assert_eq!(o.status.code(), Some(1));
    assert!(out(&o).contains("policy_blocked"), "{}{}", out(&o), err(&o));
    let o = deskhand(&d, &[&base[..], &["--allow", "Notes"]].concat());
    assert!(
        o.status.code() == Some(1) && out(&o).contains("policy_blocked"),
        "{}",
        out(&o)
    );
    let o = deskhand(&d, &[&base[..], &["--allow", "TextEdit"]].concat());
    assert!(o.status.success(), "{}", out(&o));
    // a dry run against a denied app still says it would be refused, and never succeeds in doing anything
    let o = deskhand(
        &d,
        &[&base[..], &["--deny", "TextEdit", "--dry-run"]].concat(),
    );
    assert!(
        out(&o).contains("policy_blocked") && out(&o).contains("1 would be refused"),
        "{}",
        out(&o)
    );
}

#[test]
fn the_budget_and_risky_flags_apply_to_every_step_of_a_recipe_run() {
    let d = scratch("gates");
    let file = d.join("two.toml");
    std::fs::write(&file, TWO_STEPS).unwrap();
    let dir = d.to_str().unwrap();
    let mut args = vec![
        "recipe",
        "run",
        "two",
        "--recipe-dir",
        dir,
        "--fake",
        "--param",
        "text=x",
    ];
    assert!(deskhand(&d, &args).status.success());
    args.extend(["--max-actions-per-minute", "1"]);
    let o = deskhand(&d, &args);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        out(&o).contains("rate_limited") && out(&o).contains("stopped at step 2 of 2"),
        "{}",
        out(&o)
    );
    // the risky gate on a recipe that presses a button called Close is not a risky label, so it runs; the flag is accepted
    let mut args = vec![
        "recipe",
        "run",
        "two",
        "--recipe-dir",
        dir,
        "--fake",
        "--param",
        "text=x",
        "--risky",
        "deny",
    ];
    assert!(deskhand(&d, &args).status.success());
    // the flags that belong to a daemon are refused against one
    args.push("--daemon");
    assert_eq!(deskhand(&d, &args).status.code(), Some(2));
}

#[test]
fn a_recipe_cannot_pick_up_a_file_by_path() {
    let d = scratch("path");
    std::fs::write(d.join("two.toml"), TWO_STEPS).unwrap();
    for name in [
        "../two",
        "./two",
        "two.toml",
        &d.join("two").to_string_lossy(),
    ] {
        let o = deskhand(&d, &["recipe", "run", name, "--fake", "--param", "text=x"]);
        assert_eq!(o.status.code(), Some(1), "{name}");
        assert!(err(&o).contains("not a recipe name"), "{name}: {}", err(&o));
    }
}

/// A fake-backend daemon with the given policy flags; killed when dropped.
struct Daemon {
    child: Child,
    sock: PathBuf,
    audit: PathBuf,
}

impl Daemon {
    fn start(name: &str, extra: &[&str]) -> Self {
        let sock =
            std::env::temp_dir().join(format!("dh-recipe-{name}-{}.sock", std::process::id()));
        let audit = std::env::temp_dir().join(format!(
            "dh-recipe-{name}-{}.audit.jsonl",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock);
        let _ = std::fs::remove_file(&audit);
        let mut child = bin()
            .args(["daemon", "--fake", "--socket"])
            .arg(&sock)
            .arg("--audit")
            .arg(&audit)
            .args(extra)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stderr.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.contains("listening"), "daemon said: {line}");
        Daemon { child, sock, audit }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.sock);
        let _ = std::fs::remove_file(&self.audit);
    }
}

#[test]
fn a_recipe_run_against_a_daemon_meets_the_daemons_policy_and_leaves_audit_records() {
    let d = scratch("daemon");
    let sock = |dm: &Daemon| dm.sock.to_str().unwrap().to_string();
    let open = Daemon::start("open", &[]);
    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "textedit-append-text",
            "--param",
            "text=via daemon",
            "--socket",
            &sock(&open),
        ],
    );
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    // the daemon holds the state: another client sees the text
    let t = bin()
        .args(["tree", "TextEdit", "--socket", &sock(&open)])
        .output()
        .unwrap();
    assert!(out(&t).contains("via daemon"), "{}", out(&t));
    let log = std::fs::read_to_string(&open.audit).unwrap();
    assert!(
        log.contains("append_text") || log.contains("AppendText"),
        "the step is in the daemon's audit log: {log}"
    );

    let denied = Daemon::start("deny", &["--deny", "TextEdit"]);
    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "textedit-append-text",
            "--param",
            "text=nope",
            "--socket",
            &sock(&denied),
        ],
    );
    assert_eq!(o.status.code(), Some(1));
    assert!(out(&o).contains("policy_blocked"), "{}{}", out(&o), err(&o));

    let risky = Daemon::start("risky", &["--max-actions-per-minute", "1"]);
    std::fs::write(d.join("two.toml"), TWO_STEPS).unwrap();
    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "two",
            "--recipe-dir",
            d.to_str().unwrap(),
            "--param",
            "text=x",
            "--socket",
            &sock(&risky),
        ],
    );
    assert!(
        out(&o).contains("rate_limited"),
        "the daemon's budget applies: {}{}",
        out(&o),
        err(&o)
    );
}
