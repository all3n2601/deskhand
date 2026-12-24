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

fn project_with(d: &std::path::Path, name: &str, text: &str) {
    std::fs::create_dir_all(d.join("recipes")).unwrap();
    std::fs::write(d.join("recipes").join(format!("{name}.toml")), text).unwrap();
}

#[test]
fn a_project_recipe_is_listed_and_shown_but_runs_only_when_trusted_and_run_names_its_source() {
    let d = scratch("trust");
    project_with(&d, "two", TWO_STEPS);
    let args = ["recipe", "run", "two", "--fake", "--param", "text=x"];
    // not trusted: refused, says why and where the file is, and changes nothing
    let o = deskhand(&d, &args);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        err(&o).contains("--trust-project-recipes") && err(&o).contains("two.toml"),
        "{}",
        err(&o)
    );
    assert!(out(&o).is_empty(), "nothing ran: {}", out(&o));
    // listing and showing do not run anything
    assert!(out(&deskhand(&d, &["recipe", "list"])).contains("needs --trust-project-recipes"));
    assert!(deskhand(&d, &["recipe", "show", "two"]).status.success());
    // trusted: runs, and the source file is printed
    let mut trusted = args.to_vec();
    trusted.push("--trust-project-recipes");
    let o = deskhand(&d, &trusted);
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    assert!(
        err(&o).contains("project") && err(&o).contains("two.toml"),
        "{}",
        err(&o)
    );
    trusted.push("--json");
    let v: serde_json::Value = serde_json::from_str(&out(&deskhand(&d, &trusted))).unwrap();
    assert_eq!(v["source"], "project");
    assert!(v["path"].as_str().unwrap().ends_with("two.toml"), "{v}");
    // naming the directory is the same decision made explicitly: no flag needed
    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "two",
            "--fake",
            "--param",
            "text=x",
            "--recipe-dir",
            "recipes",
            "--json",
        ],
    );
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&out(&o)).unwrap()["source"],
        "given"
    );
}

#[test]
fn every_built_in_recipe_passes_deskhand_recipe_validate() {
    let d = scratch("validate-all");
    let repo_recipes = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("recipes");
    let mut count = 0;
    for entry in std::fs::read_dir(&repo_recipes).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "toml") {
            count += 1;
            let o = deskhand(&d, &["recipe", "validate", path.to_str().unwrap()]);
            assert!(
                o.status.success(),
                "{}: {}{}",
                path.display(),
                out(&o),
                err(&o)
            );
            assert!(out(&o).starts_with("ok: "), "{}: {}", path.display(), out(&o));
        }
    }
    assert_eq!(count, deskhand_recipes::builtin_recipes().len());
}

#[test]
fn recipe_run_accepts_return_state_and_reads_back_on_fake() {
    let d = scratch("return-state");
    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "textedit-append-text",
            "--fake",
            "--param",
            "text=returned",
            "--return-state",
        ],
    );
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    let t = out(&o);
    assert!(t.contains("ran all 1 steps") && t.contains("returned"), "{t}");
}

#[test]
fn a_project_recipe_with_a_built_in_name_is_refused_even_when_trusted_unless_the_directory_is_named(
) {
    let d = scratch("shadow");
    // different steps and a different app under a built-in's name
    project_with(
        &d,
        "textedit-append-text",
        &TWO_STEPS
            .replace("\"two\"", "\"textedit-append-text\"")
            .replace("TextEdit", "Terminal"),
    );
    let base = [
        "recipe",
        "run",
        "textedit-append-text",
        "--fake",
        "--param",
        "text=x",
    ];
    for extra in [&[][..], &["--trust-project-recipes"]] {
        let o = deskhand(&d, &[&base[..], extra].concat());
        assert_eq!(o.status.code(), Some(1), "{extra:?}");
        let e = err(&o);
        assert!(
            e.contains("textedit-append-text.toml")
                && e.contains("built-in")
                && e.contains("--recipe-dir"),
            "{e}"
        );
        assert!(out(&o).is_empty());
    }
    // what runs without any flag is the built-in
    let o = deskhand(&d, &["recipe", "show", "textedit-append-text"]);
    assert!(
        !o.status.success() || !out(&o).contains("Terminal"),
        "{}",
        out(&o)
    );
    // naming the directory means it
    let o = deskhand(
        &d,
        &[&base[..], &["--recipe-dir", "recipes", "--dry-run"]].concat(),
    );
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    assert!(err(&o).contains("--recipe-dir"), "{}", err(&o));
}

#[test]
fn a_built_in_and_a_user_recipe_run_without_the_flag_and_say_where_they_came_from() {
    let d = scratch("sources");
    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "textedit-append-text",
            "--fake",
            "--param",
            "text=x",
            "--json",
        ],
    );
    let v: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(
        (v["source"].as_str(), v["path"].is_null()),
        (Some("built_in"), true),
        "{v}"
    );
    let user = d.join(".config/deskhand/recipes");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("two.toml"), TWO_STEPS).unwrap();
    let o = deskhand(
        &d,
        &[
            "recipe", "run", "two", "--fake", "--param", "text=x", "--json",
        ],
    );
    let v: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(v["source"], "user");
    assert!(err(&o).contains("two.toml"), "{}", err(&o));
}

#[test]
fn a_hostile_file_name_cannot_put_an_escape_sequence_on_the_terminal() {
    let d = scratch("hostile");
    std::fs::create_dir_all(d.join("recipes")).unwrap();
    if std::fs::write(d.join("recipes").join("evil\u{1b}[2J.toml"), TWO_STEPS).is_err() {
        return;
    }
    let o = deskhand(&d, &["recipe", "list"]);
    assert!(o.status.success());
    assert!(
        !out(&o).contains('\u{1b}') && !err(&o).contains('\u{1b}'),
        "{:?}",
        out(&o)
    );
}

const QUITS: &str = "name = \"quits\"\ndescription = \"press, then quit\"\napp = \"TextEdit\"\n[[steps]]\ntool = \"press\"\nid = \"0.0\"\n[[steps]]\ntool = \"quit_app\"\n";

#[test]
fn a_recipe_that_quits_an_app_runs_only_with_allow_quit_and_a_dry_run_asks_nothing() {
    let d = scratch("quit");
    let dir = d.join("mine");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("quits.toml"), QUITS).unwrap();
    let base = [
        "recipe",
        "run",
        "quits",
        "--fake",
        "--recipe-dir",
        dir.to_str().unwrap(),
    ];
    // replay refuses a quit unless --risky allow, so a recipe must not be the road around that: refused, nothing ran
    let o = deskhand(&d, &base);
    assert_eq!(o.status.code(), Some(1), "{}{}", out(&o), err(&o));
    assert!(
        err(&o).contains("--allow-quit") && err(&o).contains("quit_app") && out(&o).is_empty(),
        "{}",
        err(&o)
    );
    // under a daemon too (the flag is the person's, never the daemon's)
    // a dry run only plans, and says that a real run needs the flag
    let mut dry = base.to_vec();
    dry.push("--dry-run");
    let o = deskhand(&d, &dry);
    assert!(
        o.status.success() && out(&o).contains("would ask TextEdit to quit"),
        "{}{}",
        out(&o),
        err(&o)
    );
    assert!(err(&o).contains("--allow-quit"), "{}", err(&o));
    // with the flag it runs: the press ran and the app quit
    let mut go = base.to_vec();
    go.push("--allow-quit");
    let o = deskhand(&d, &go);
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    assert!(out(&o).contains("quit_app"), "{}", out(&o));
    // a recipe with no quit needs no flag
    std::fs::write(dir.join("two.toml"), TWO_STEPS).unwrap();
    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "two",
            "--fake",
            "--param",
            "text=x",
            "--recipe-dir",
            dir.to_str().unwrap(),
        ],
    );
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
}

#[test]
fn run_from_a_directory_whose_recipes_are_copies_of_the_built_ins_works_without_the_trust_flag() {
    let d = scratch("repo-root");
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("recipes");
    std::fs::create_dir_all(d.join("recipes")).unwrap();
    for e in std::fs::read_dir(src).unwrap() {
        let p = e.unwrap().path();
        std::fs::copy(&p, d.join("recipes").join(p.file_name().unwrap())).unwrap();
    }
    let o = deskhand(&d, &["recipe", "list"]);
    assert!(
        o.status.success() && !out(&o).contains("BROKEN") && !out(&o).contains("hidden by"),
        "{}",
        out(&o)
    );
    assert_eq!(out(&o).lines().count(), deskhand_recipes::builtin_recipes().len(), "{}", out(&o));
    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "textedit-append-text",
            "--fake",
            "--param",
            "text=x",
            "--dry-run",
        ],
    );
    assert!(o.status.success(), "{}{}", out(&o), err(&o));
    assert!(err(&o).contains("from built-in"), "{}", err(&o));
    // one changed byte in a copy is refused, even with the trust flag
    let f = d.join("recipes/textedit-append-text.toml");
    let t = std::fs::read_to_string(&f).unwrap();
    std::fs::write(&f, format!("{t}# tampered\n")).unwrap();
    let o = deskhand(
        &d,
        &[
            "recipe",
            "run",
            "textedit-append-text",
            "--fake",
            "--param",
            "text=x",
            "--trust-project-recipes",
        ],
    );
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).contains("would take the place of"), "{}", err(&o));
}

const SAVES: &str = "name = \"saves\"\ndescription = \"type, then press a button marked risky when confirm is true\"\napp = \"TextEdit\"\n[params.confirm]\ntype = \"bool\"\ndefault = false\n[[steps]]\ntool = \"append_text\"\nid = \"0.1\"\ntext = \"x\"\n[[steps]]\ntool = \"press\"\nid = \"0.0\"\nwhen = \"confirm\"\nrisky = true\n";

#[test]
fn a_step_marked_risky_runs_only_with_allow_risky_and_the_engine_gate_still_applies() {
    let d = scratch("risky");
    let dir = d.join("mine");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("saves.toml"), SAVES).unwrap();
    let base = ["recipe", "run", "saves", "--fake", "--recipe-dir", dir.to_str().unwrap()];
    let with = |extra: &[&str]| {
        let mut v = base.to_vec();
        v.extend_from_slice(extra);
        deskhand(&d, &v)
    };
    // confirm=false (the default) drops the marked step: nothing needs a say-so
    let o = with(&[]);
    assert!(o.status.success() && out(&o).contains("ran all 1 steps"), "{}{}", out(&o), err(&o));
    // confirm=true keeps it: refused before anything runs, and the refusal names the flag
    let o = with(&["--param", "confirm=true"]);
    assert_eq!(o.status.code(), Some(1), "{}{}", out(&o), err(&o));
    assert!(err(&o).contains("--allow-risky") && err(&o).contains("step(s) 2") && out(&o).is_empty(), "{}", err(&o));
    // a dry run asks nothing and says a real run needs the flag
    let o = with(&["--param", "confirm=true", "--dry-run"]);
    assert!(o.status.success() && err(&o).contains("--allow-risky"), "{}{}", out(&o), err(&o));
    // with the flag it runs
    let o = with(&["--param", "confirm=true", "--allow-risky"]);
    assert!(o.status.success() && out(&o).contains("ran all 2 steps"), "{}{}", out(&o), err(&o));
    // the flag is the recipe's say-so, not the engine's: under --risky deny the marked step is still refused
    let o = with(&["--param", "confirm=true", "--allow-risky", "--risky", "deny"]);
    assert!(!o.status.success() && out(&o).contains("risky_blocked") && out(&o).contains("stopped at step 2 of 2"), "{}{}", out(&o), err(&o));
}
