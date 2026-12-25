//! `deskhand record --app <name> --out <file> [--duration SECS]` (R7.9):
//! subscribe to accessibility change events for one allowed app and write an unreviewed draft recipe.
//! Never runs the recipe, never stores recorded values or password fields, and never overwrites an
//! existing file.
use crate::args::Cli;
use deskhand_core::{Api, Engine, Event, EventSink, Platform};
use deskhand_recipes::{derive_recipe_name, safe_inline, DraftRecorder};
use deskhand_rpc::Client;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Limits {
    count: Option<u64>,
    deadline: Option<Instant>,
}

impl Limits {
    fn new(cli: &Cli) -> Self {
        let secs = cli.duration_secs.or(cli.for_secs);
        Self {
            count: cli.count,
            deadline: secs.map(|s| Instant::now() + Duration::from_secs(s)),
        }
    }

    fn wait(&self) -> Duration {
        let left = self
            .deadline
            .map(|d| d.saturating_duration_since(Instant::now()));
        left.map_or(Duration::from_millis(250), |l| {
            l.min(Duration::from_millis(250))
        })
    }

    fn done(&self, seen: u64) -> bool {
        self.count.is_some_and(|c| seen >= c)
            || self.deadline.is_some_and(|d| Instant::now() >= d)
    }
}

static STOP_FLAG: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_sigint(_: libc::c_int) {
    STOP_FLAG.store(true, Ordering::SeqCst);
}

struct SigGuard {
    #[cfg(unix)]
    prev: libc::sighandler_t,
}

impl SigGuard {
    fn install() -> Self {
        STOP_FLAG.store(false, Ordering::SeqCst);
        #[cfg(unix)]
        {
            // SAFETY: `handle_sigint` is async-signal-safe (only sets an atomic bool).
            let prev = unsafe { libc::signal(libc::SIGINT, handle_sigint as *const () as libc::sighandler_t) };
            Self { prev }
        }
        #[cfg(not(unix))]
        {
            Self {}
        }
    }
}

impl Drop for SigGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // SAFETY: restores the previous SIGINT disposition.
            unsafe { libc::signal(libc::SIGINT, self.prev) };
        }
    }
}

/// Every read `record` judges a target by asks for the whole app (`menus = true`): a compact read leaves out what is
/// scrolled out of view, cuts long lists to their visible rows and scopes itself to an open dialog, so a role and title
/// seen once in it can be one of several in the app, and the step would act on the wrong one.
const WHOLE_APP: bool = true;

fn recipe_name(cli: &Cli, out: &str) -> String {
    cli.recipe_name
        .clone()
        .unwrap_or_else(|| derive_recipe_name(Path::new(out)))
}

fn check_out_free(out: &str) -> Result<(), String> {
    if Path::new(out).exists() {
        return Err(format!(
            "cannot write {out}: file already exists (an existing file is never overwritten)"
        ));
    }
    Ok(())
}

fn write_draft(out: &str, toml: &str) -> Result<(), String> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o
        .open(out)
        .map_err(|e| format!("cannot write {out}: {e} (an existing file is never overwritten)"))?;
    if let Err(e) = f.write_all(toml.as_bytes()) {
        drop(f);
        let _ = std::fs::remove_file(out);
        return Err(format!("cannot write {out}: {e}"));
    }
    Ok(())
}

fn finish_draft(cli: &Cli, out: &str, rec: DraftRecorder) -> Result<(), String> {
    let draft = rec.finish()?;
    write_draft(out, &draft.toml)?;
    for note in &draft.dropped {
        eprintln!("dropped: {}", safe_inline(note));
    }
    if cli.json {
        println!(
            "{}",
            serde_json::json!({
                "ok": true,
                "out": out,
                "name": draft.recipe.name,
                "app": draft.recipe.app,
                "steps": draft.recipe.steps.len(),
                "params": draft.recipe.params.len(),
                "dropped": draft.dropped,
            })
        );
    } else {
        eprintln!(
            "wrote unreviewed draft {} ({} step(s), {} parameter(s), {} dropped) for {}. Review it, then run `deskhand recipe validate {out}`",
            safe_inline(out),
            draft.recipe.steps.len(),
            draft.recipe.params.len(),
            draft.dropped.len(),
            safe_inline(&draft.recipe.app),
        );
    }
    Ok(())
}

pub fn run(cli: &Cli) -> Result<(), String> {
    let app = cli.recipe_app.as_deref().ok_or("record needs --app <name>")?;
    let out = cli.out.as_deref().ok_or("record needs --out <file>")?;
    check_out_free(out)?;
    let name = recipe_name(cli, out);

    if cli.remote() {
        let mut client = Client::connect_named(&crate::socket_path(cli), "cli-record")
            .map_err(|code| deskhand_rpc::unreachable_message(code, &crate::socket_path(cli)))?;
        run_remote(&mut client, cli, app, &name, out)
    } else if cli.fake {
        let mut engine = crate::exec::engine_for(deskhand_core::FakePlatform::new(app), cli);
        run_local(&mut engine, cli, app, &name, out)
    } else {
        let mut engine = crate::exec::engine_for(crate::desktop(), cli);
        run_local(&mut engine, cli, app, &name, out)
    }
}

pub fn run_remote(
    client: &mut Client,
    cli: &Cli,
    app: &str,
    name: &str,
    out: &str,
) -> Result<(), String> {
    // Goes through the same daemon subscription and policy gates as `watch_events`.
    client
        .subscribe(app, None)
        .map_err(|code| format!("{code}"))?;
    let initial_tree = client.tree_view(app, WHOLE_APP).ok();
    let mut rec = DraftRecorder::new(name, app, initial_tree)?;
    let _sig = SigGuard::install();
    let (limits, mut seen) = (Limits::new(cli), 0u64);
    eprintln!(
        "recording {} into {} (unreviewed draft; Ctrl-C or --duration stops)",
        safe_inline(app),
        safe_inline(out)
    );
    while !STOP_FLAG.load(Ordering::Relaxed) && !limits.done(seen) {
        if let Some(ev) = client.next_event(limits.wait()) {
            rec.observe(&ev.event, &mut || client.tree_view(app, WHOLE_APP).ok());
            seen += 1;
        }
    }
    finish_draft(cli, out, rec)
}

pub fn run_local<P: Platform>(
    engine: &mut Engine<P>,
    cli: &Cli,
    app: &str,
    name: &str,
    out: &str,
) -> Result<(), String> {
    // Same policy check and subscription path as `watch::run_local`.
    engine.check(app).map_err(|code| format!("{code}"))?;
    let (tx, rx) = channel();
    let sink: EventSink = Arc::new(move |e: Event| {
        let _ = tx.send(e);
    });
    let _guard = engine
        .platform
        .subscribe(app, sink)
        .map_err(|code| format!("{code}"))?;
    let initial_tree = engine.tree_view(app, WHOLE_APP).ok();
    let mut rec = DraftRecorder::new(name, app, initial_tree)?;
    let _sig = SigGuard::install();
    let (limits, mut seen) = (Limits::new(cli), 0u64);
    eprintln!(
        "recording {} into {} (unreviewed draft; Ctrl-C or --duration stops)",
        safe_inline(app),
        safe_inline(out)
    );
    while !STOP_FLAG.load(Ordering::Relaxed) && !limits.done(seen) {
        match rx.recv_timeout(limits.wait()) {
            Ok(ev) => {
                rec.observe(&ev, &mut || engine.tree_view(app, WHOLE_APP).ok());
                seen += 1;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    finish_draft(cli, out, rec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::parse;
    use deskhand_core::{EventKind, FakePlatform, Node, Policy};

    #[test]
    fn run_local_records_scripted_fake_bus_sequence_and_validates() {
        let dir = std::env::temp_dir().join(format!("dh-recordcmd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("draft.toml");
        let tree = Node::new("", "AXApplication").with_title("DemoApp").with_children(vec![
            Node::new("0", "AXWindow").with_title("Form").with_children(vec![
                Node::new("0.0", "AXTextField").with_title("Username"),
                Node::new("0.1", "AXSecureTextField").with_title("Password"),
                Node::new("0.2", "AXButton").with_title("Sign In"),
            ]),
        ]);
        let fp = FakePlatform::with_tree("DemoApp", tree);
        let bus = fp.bus();
        let mut engine = Engine::new(fp, Policy::new(Some(vec!["DemoApp".into()]), vec![]));
        let cli = parse(&[
            "record".into(),
            "--app".into(),
            "DemoApp".into(),
            "--out".into(),
            out.to_string_lossy().into_owned(),
            "--duration".into(),
            "2".into(),
            "--count".into(),
            "4".into(),
        ])
        .unwrap();

        let t = std::thread::spawn(move || {
            while bus.subscriber_count() == 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            bus.emit(
                Event::new("DemoApp", EventKind::FocusChanged)
                    .with_id("0.0")
                    .with_role("AXTextField")
                    .with_title("Username"),
            );
            bus.emit(
                Event::new("DemoApp", EventKind::ValueChanged)
                    .with_id("0.0")
                    .with_role("AXTextField")
                    .with_title("Username")
                    .with_value("secret-token-value-123"),
            );
            bus.emit(
                Event::new("DemoApp", EventKind::ValueChanged)
                    .with_id("0.1")
                    .with_role("AXSecureTextField")
                    .with_title("Password")
                    .with_value("hunter2"),
            );
            bus.emit(
                Event::new("DemoApp", EventKind::ValueChanged)
                    .with_id("0.2")
                    .with_role("AXButton")
                    .with_title("Sign In"),
            );
        });

        run_local(&mut engine, &cli, "DemoApp", "draft", out.to_str().unwrap()).unwrap();
        t.join().unwrap();

        let toml = std::fs::read_to_string(&out).unwrap();
        assert!(!toml.contains("secret-token-value-123"));
        assert!(!toml.contains("hunter2"));
        assert!(!toml.contains("id ="));
        // the focus on Username came right before its edit: the edit does it, so it is not a step of its own
        assert!(!toml.contains("tool = \"perform\""));
        assert!(toml.contains("tool = \"set_value\"") && toml.contains("text = \"{{username}}\""));
        assert!(toml.contains("tool = \"press\"") && toml.contains("title = \"Sign In\""));
        assert!(toml.contains("password or secure field dropped"));
        deskhand_recipes::load_file(&out).unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A compact read keeps only the visible rows of a list, so a second "Done" checkbox further down is not in it and
    /// the first one looks unique. `record` reads the whole app and drops the press as ambiguous instead of writing a
    /// step that could tick the wrong row.
    #[test]
    fn run_local_judges_uniqueness_on_the_whole_app_not_the_visible_rows() {
        let dir = std::env::temp_dir().join(format!("dh-recordcmd-rows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("rows.toml");
        let mut rows: Vec<Node> = (0..6)
            .map(|i| Node::new(format!("0.0.{i}"), "AXCheckBox").with_title(format!("Task {i}")))
            .collect();
        rows[0] = Node::new("0.0.0", "AXCheckBox").with_title("Done");
        rows[5] = Node::new("0.0.5", "AXCheckBox").with_title("Done");
        let tree = Node::new("", "AXApplication").with_title("Todo").with_children(vec![
            Node::new("0", "AXWindow").with_title("Today").with_children(vec![
                Node::new("0.0", "AXList").with_children(rows),
                Node::new("0.1", "AXButton").with_title("Add"),
            ]),
        ]);
        let fp = FakePlatform::with_tree("Todo", tree).with_visible_rows_limit(3);
        assert_eq!(fp.tree_view("Todo", false).unwrap().all_matching("AXCheckBox", "Done").len(), 1, "the compact read hides the second one");
        let bus = fp.bus();
        let mut engine = Engine::new(fp, Policy::new(Some(vec!["Todo".into()]), vec![]));
        let cli = parse(&[
            "record".into(), "--app".into(), "Todo".into(), "--out".into(), out.to_string_lossy().into_owned(),
            "--duration".into(), "2".into(), "--count".into(), "2".into(),
        ])
        .unwrap();
        let t = std::thread::spawn(move || {
            while bus.subscriber_count() == 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            bus.emit(Event::new("Todo", EventKind::ValueChanged).with_id("0.0.0").with_role("AXCheckBox").with_title("Done").with_value("1"));
            bus.emit(Event::new("Todo", EventKind::ValueChanged).with_id("0.1").with_role("AXButton").with_title("Add"));
        });
        run_local(&mut engine, &cli, "Todo", "rows", out.to_str().unwrap()).unwrap();
        t.join().unwrap();
        let toml = std::fs::read_to_string(&out).unwrap();
        assert!(!toml.contains("title = \"Done\""), "{toml}");
        assert!(toml.contains("AXCheckBox \"Done\"): cannot be uniquely re-resolved") && toml.contains("(2 matches)"), "{toml}");
        assert!(toml.contains("tool = \"press\"") && toml.contains("title = \"Add\""), "{toml}");
        deskhand_recipes::load_file(&out).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_local_respects_policy_gates_before_subscribing() {
        let dir = std::env::temp_dir().join(format!("dh-recordcmd-deny-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("denied.toml");
        let fp = FakePlatform::new("TextEdit");
        let mut engine = Engine::new(fp, Policy::deny(vec!["TextEdit".into()]));
        let cli = parse(&[
            "record".into(),
            "--app".into(),
            "TextEdit".into(),
            "--out".into(),
            out.to_string_lossy().into_owned(),
            "--duration".into(),
            "1".into(),
        ])
        .unwrap();

        let err = run_local(&mut engine, &cli, "TextEdit", "denied", out.to_str().unwrap()).unwrap_err();
        assert!(err.contains("policy_blocked"), "{err}");
        assert!(!out.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
