//! `deskhand recipe list|show|validate|run`. The library does the checking; this is the command line around it.
use crate::args::{Cli, RecipeCmd};
use crate::exec;
use deskhand_core::FakePlatform;
use deskhand_mcp::{Backend, Local};
use deskhand_recipes::{
    load_file, run_with_options, safe_inline, Entry, Recipe, SearchPath, Source,
};
use deskhand_rpc::Client;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

fn search_path(cli: &Cli) -> SearchPath {
    SearchPath::standard(
        cli.recipe_dirs.iter().map(PathBuf::from).collect(),
        home().as_deref(),
    )
}

/// Returns whether the command succeeded; an `Err` is a problem with the command itself.
pub fn run(cli: &Cli, cmd: &RecipeCmd) -> Result<bool, String> {
    match cmd {
        RecipeCmd::List => {
            list(cli, &search_path(cli));
            Ok(true)
        }
        RecipeCmd::Show(name) => {
            let f = search_path(cli).find(name).map_err(|e| e.to_string())?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({"source": f.source, "path": f.path, "recipe": f.recipe})
                );
            } else {
                print!("{}", f.recipe.render());
                println!(
                    "\nfrom: {}{}",
                    f.source,
                    f.path
                        .map(|p| format!(" ({})", shown_path(&p)))
                        .unwrap_or_default()
                );
            }
            Ok(true)
        }
        RecipeCmd::FromTrace(file) => from_trace(cli, file),
        RecipeCmd::Validate(file) => {
            let r = load_file(Path::new(file)).map_err(|e| e.to_string())?;
            let stem = Path::new(file)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if stem != r.name {
                eprintln!("note: the file is {file} but the recipe is called {:?}; `recipe run` finds it only as {}.toml", r.name, r.name);
            }
            println!(
                "ok: {} (app {}, {} step(s), {} parameter(s))",
                r.name,
                r.app,
                r.steps.len(),
                r.params.len()
            );
            Ok(true)
        }
        RecipeCmd::Run(name) => run_named(cli, name),
    }
}

/// A path as it may be printed: a file name can carry an escape sequence.
fn shown_path(p: &Path) -> String {
    safe_inline(&p.display().to_string())
}

fn list(cli: &Cli, sp: &SearchPath) {
    let entries = sp.list();
    if cli.json {
        let rows: Vec<_> = entries.iter().map(|e| serde_json::json!({
            "name": e.name, "source": e.source, "path": e.path, "app": e.app, "description": e.description, "problem": e.problem, "shadowed": e.shadowed,
        })).collect();
        println!("{}", serde_json::Value::Array(rows));
        return;
    }
    if entries.is_empty() {
        println!("no recipes (searched: {})", dirs_text(sp));
        return;
    }
    let w = entries.iter().map(|e| e.name.len()).max().unwrap_or(0);
    for e in &entries {
        println!("{}", row(e, w));
    }
}

fn row(e: &Entry, w: usize) -> String {
    // nothing a recipe file says reaches the terminal unescaped, whatever the library already did
    let what = match &e.problem {
        Some(p) => format!("BROKEN: {}", safe_inline(p.lines().next().unwrap_or(""))),
        None => format!(
            "[{}] {}",
            safe_inline(&e.app),
            safe_inline(e.description.lines().next().unwrap_or(""))
        ),
    };
    let mut tag = String::new();
    if e.shadowed {
        tag.push_str(" (hidden by an earlier recipe of the same name)");
    }
    if e.source == Source::Project && e.problem.is_none() && !e.shadowed {
        tag.push_str(" (needs --trust-project-recipes to run)");
    }
    format!(
        "{:w$}  {:9}  {what}{tag}",
        safe_inline(&e.name),
        e.source.to_string(),
        w = w
    )
}

fn dirs_text(sp: &SearchPath) -> String {
    sp.dirs()
        .iter()
        .map(|(_, d)| d.display().to_string())
        .chain(std::iter::once("built-ins".to_string()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn run_named(cli: &Cli, name: &str) -> Result<bool, String> {
    let found = search_path(cli).find(name).map_err(|e| e.to_string())?;
    if found.source == Source::Project && !cli.trust_project_recipes {
        let path = found.path.as_deref().map(shown_path).unwrap_or_default();
        return Err(format!(
            "`{name}` is a project recipe ({path}): it comes with the directory you are in, so it is not run without your say-so. Read it with `deskhand recipe show {name}`, then run it with --trust-project-recipes, or name the directory with --recipe-dir"
        ));
    }
    // replay refuses a quit unless the person said `--risky allow`, so a recipe, which runs through the same tools, may not
    // be the road around that: it needs its own say-so. A dry run asks nothing and needs none.
    if quits(&found.recipe) {
        if cli.dry_run {
            eprintln!("note: this recipe has a quit_app step; running it for real needs --allow-quit");
        } else if !cli.allow_quit {
            return Err(format!(
                "`{name}` has a quit_app step: it can lose unsaved work in the app, so it is not run without your say-so. Read it with `deskhand recipe show {name}`, then run it with --allow-quit (or look at what it would do with --dry-run)"
            ));
        }
    }
    let mut params = BTreeMap::new();
    for (k, v) in &cli.params {
        params.insert(k.clone(), v.clone());
    }
    // a step the recipe marks risky (it saves, sends or removes something) needs the person's own say-so, as a quit does;
    // judged as it will run, so Calendar's Save counts only with confirm=true. A dry run asks nothing and needs none.
    let risky = found.recipe.expand(&params).map_err(|e| e.to_string())?.risky_steps();
    if !risky.is_empty() {
        let which = risky.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ");
        if cli.dry_run {
            eprintln!("note: step(s) {which} of this recipe are marked risky; running it for real needs --allow-risky");
        } else if !cli.allow_risky {
            return Err(format!(
                "`{name}` would run step(s) {which}, which the recipe marks risky (it saves, sends or removes something), so it is not run without your say-so. Read it with `deskhand recipe show {name}`, then run it with --allow-risky (or look at what it would do with --dry-run). The engine's --risky gate still applies"
            ));
        }
    }
    eprintln!(
        "recipe {} from {}{}: {} step(s) on {}{}",
        found.recipe.name,
        found.source,
        found
            .path
            .as_ref()
            .map(|p| format!(" ({})", shown_path(p)))
            .unwrap_or_default(),
        found.recipe.steps.len(),
        found.recipe.app,
        if cli.dry_run { " (dry run)" } else { "" }
    );
    if !cli.remote() {
        eprintln!("note: running in this process: there is no daemon, so no audit log, and the limits start fresh; only the gates given as flags apply (`--daemon` runs it where the daemon's policy and audit log are)");
    }
    let result = if cli.remote() {
        let mut c =
            Client::connect_named(&crate::socket_path(cli), "cli-recipe").map_err(|code| {
                deskhand_rpc::unreachable_message(code, &crate::socket_path(cli))
            })?;
        run_on(&mut c, &found.recipe, &params, cli.dry_run, cli.return_state)
    } else if cli.fake {
        run_on(
            &mut Local(exec::engine_for(FakePlatform::new("TextEdit"), cli)),
            &found.recipe,
            &params,
            cli.dry_run,
            cli.return_state,
        )
    } else {
        run_on(
            &mut Local(exec::engine_for(crate::desktop(), cli)),
            &found.recipe,
            &params,
            cli.dry_run,
            cli.return_state,
        )
    }?;
    if cli.json {
        println!(
            "{}",
            serde_json::json!({"recipe": found.recipe.name, "source": found.source, "path": found.path, "dry_run": cli.dry_run, "ok": !result.is_error, "text": result.text})
        );
    } else {
        println!("{}", result.text);
    }
    Ok(!result.is_error)
}

/// Whether a recipe asks an app to quit.
fn quits(r: &Recipe) -> bool {
    r.steps.iter().any(|s| s.tool == "quit_app")
}

fn run_on<B: Backend>(
    b: &mut B,
    recipe: &Recipe,
    params: &BTreeMap<String, String>,
    dry_run: bool,
    return_state: bool,
) -> Result<deskhand_recipes::RunResult, String> {
    run_with_options(b, recipe, params, dry_run, return_state).map_err(|e| e.to_string())
}

/// `recipe from-trace`: a recording becomes a recipe file (printed, or written with `--out`, for its owner only).
fn from_trace(cli: &Cli, file: &str) -> Result<bool, String> {
    // opened once and read through a hard cap, whatever the file system says its size is (a pipe, a /proc file)
    let f = std::fs::File::open(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    if !f.metadata().map_err(|e| format!("cannot read {file}: {e}"))?.is_file() {
        return Err(format!("{file} is not a regular file"));
    }
    let mut text = String::new();
    std::io::Read::read_to_string(&mut std::io::Read::take(f, deskhand_trace::MAX_TRACE_BYTES + 1), &mut text).map_err(|e| format!("cannot read {file}: {e}"))?;
    if text.len() as u64 > deskhand_trace::MAX_TRACE_BYTES {
        return Err(format!("{file} is larger than the 16 MiB a trace may be"));
    }
    let trace = deskhand_trace::Trace::from_jsonl(&text).map_err(|e| format!("{file}: {e}"))?;
    let name = cli.recipe_name.as_deref().ok_or("recipe from-trace needs --name")?;
    let made = deskhand_recipes::recipe_from_trace(
        &trace,
        &deskhand_recipes::FromTrace { name, app: cli.recipe_app.as_deref(), params: &cli.params, keep_ids: cli.keep_ids },
    )
    // the messages quote what the trace holds (ids, verbs, app names, codes): none of it reaches a terminal raw
    .map_err(|e| safe_inline(&e))?;
    for n in &made.notes {
        eprintln!("note: {}", safe_inline(n));
    }
    match &cli.out {
        Some(out) => {
            use std::io::Write;
            let mut o = std::fs::OpenOptions::new();
            // never over a file that is there: a recipe in ~/.config/deskhand/recipes is something to look at first
            o.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            let mut f = o.open(out).map_err(|e| format!("cannot write {out}: {e} (an existing file is never overwritten)"))?;
            if let Err(e) = f.write_all(made.toml.as_bytes()) {
                // the file is ours (it was just created): a half-written one is taken away, so the name is free for the next try
                drop(f);
                let _ = std::fs::remove_file(out);
                return Err(format!("cannot write {out}: {e}"));
            }
            eprintln!("wrote {} ({} step(s), app {}). It holds what was typed in the recording: keep it private. Read it, then `deskhand recipe validate {out}` and `deskhand recipe run {name} --recipe-dir <its directory> --dry-run`", shown_path(Path::new(out)), made.recipe.steps.len(), safe_inline(&made.recipe.app));
        }
        None => print!("{}", made.toml),
    }
    Ok(true)
}
