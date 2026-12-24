mod approvals;
mod auditcmd;
mod leasecmd;
mod policycmd;
mod args;
#[cfg(target_os = "macos")]
mod auth;
mod evalcmd;
mod exec;
mod notify;
mod prompt;
mod recipecmd;
mod recordcmd;
mod schedulecmd;
mod selftest;
mod topcmd;
mod triggercmd;
mod viewcmd;
mod fix;
mod watch;

use args::{Cli, Command};
use deskhand_core::{FakePlatform, Hub, Platform, SystemClock};
use deskhand_browser::install::{self as binstall, Browser};
use deskhand_browser::{bridge_path, token_path, BrowserBridge, BrowserPlatform, Composite};
use deskhand_mcp::{serve_stdio_eliciting, serve_stdio_eliciting_with, ElicitMode, Local, RemoteDecider};
use deskhand_plugins::{discover, Grants, Permission, PluginHost};
use deskhand_rpc::{serve_with, Extension, Listener};
#[cfg(target_os = "macos")]
use deskhand_platform_macos::MacPlatform;

/// The backend for this OS: UI Automation on Windows, AT-SPI on Linux, Accessibility on macOS.
#[cfg(target_os = "windows")]
type Desktop = deskhand_platform_windows::WindowsPlatform;
#[cfg(target_os = "linux")]
type Desktop = deskhand_platform_linux::LinuxPlatform;
#[cfg(target_os = "macos")]
type Desktop = MacPlatform;

fn desktop() -> Desktop {
    #[cfg(target_os = "windows")]
    { deskhand_platform_windows::WindowsPlatform::connect() }
    #[cfg(target_os = "linux")]
    { deskhand_platform_linux::LinuxPlatform::connect_lazily() }
    #[cfg(target_os = "macos")]
    { MacPlatform }
}
use deskhand_rpc::{bind, default_audit_path, default_socket_path, follow_audit, verify_audit_chain, AuditOptions, Client, FileLog};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

fn socket_path(cli: &Cli) -> PathBuf {
    cli.socket.as_ref().map(PathBuf::from).unwrap_or_else(default_socket_path)
}

fn audit_path(cli: &Cli) -> Result<PathBuf, String> {
    cli.audit.as_ref().map(PathBuf::from).or_else(default_audit_path)
        .ok_or_else(|| "no audit log path: set --audit or $DESKHAND_AUDIT (HOME is not set)".to_string())
}

/// Print the log's health and its last entries; `--verify` checks the whole chain, `--follow` streams.
fn run_audit(cli: &Cli) -> Result<(), String> {
    let path = audit_path(cli)?;
    if cli.shadow_report { return run_shadow_report(&path); }
    if cli.follow {
        let stop = AtomicBool::new(false);
        return follow_audit(&path, 20, &mut std::io::stdout().lock(), &stop, std::time::Duration::from_millis(250))
            .or_else(|e| if e.kind() == std::io::ErrorKind::BrokenPipe { Ok(()) } else { Err(format!("cannot follow {}: {e}", path.display())) });
    }
    let r = verify_audit_chain(&path)?;
    let legacy = if r.legacy > 0 { format!(", {} from before the hash chain (not hashed)", r.legacy) } else { String::new() };
    println!("{}: {} records in {} file(s), last seq {}, sequence intact{legacy}", path.display(), r.records, r.files.len(), r.last_seq);
    if let Some(h) = &r.head { println!("head hash: {h}"); }
    if let Some(b) = &r.broken {
        println!("HASH CHAIN BROKEN at {b}");
        if cli.verify { return Err("the audit log has been altered, or damaged".into()); }
    } else {
        println!("hash chain intact");
    }
    if cli.verify { return Ok(()); }
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    for l in &lines[lines.len().saturating_sub(20)..] {
        println!("{l}");
    }
    Ok(())
}

// ---- shadow policy (wave 2) ----
/// `deskhand shadow-report` / `audit --shadow`: what the shadow rules would have blocked, by rule, from the
/// `shadow` events in every file of the audit log (rotated ones too). Reads the log; changes nothing.
fn run_shadow_report(path: &std::path::Path) -> Result<(), String> {
    let report = verify_audit_chain(path)?;
    let mut records = vec![];
    for f in &report.files {
        let text = std::fs::read_to_string(f).map_err(|e| format!("cannot read {}: {e}", f.display()))?;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            records.push(serde_json::from_str::<deskhand_core::AuditRecord>(line).map_err(|e| format!("{}: not a valid record ({e})", f.display()))?);
        }
    }
    if report.broken.is_some() { eprintln!("warning: the audit log's hash chain is broken (run `deskhand audit --verify`); counting what is there"); }
    print!("{}", deskhand_core::ShadowReport::from_records(&records).render());
    Ok(())
}
// ---- end shadow policy ----

fn run_daemon<P: Platform + Send + 'static>(platform: P, cli: &Cli) -> Result<(), String> {
    // ---- r4.2 approvals, prompt mode: the daemon asks the person itself, and denies the app that shows the dialog to every session
    let patched;
    let mut dialog: Option<Arc<dyn prompt::Dialog>> = None;
    let notifier: Option<Arc<dyn notify::Notifier>> = if cli.approver_notify {
        let n = if cli.fake { test_notifier()? } else { notify::native_notifier()? };
        if !cli.policy_has_ask() {
            eprintln!("note: --approver notify, but nothing asks for approval (no --ask, --ask-sites, --ask-actions, --risky ask, --foreground ask or policy file `ask`): no notifications will be sent");
        }
        Some(n)
    } else {
        None
    };
    let cli = if cli.approver_prompt {
        dialog = Some(if cli.fake { test_dialog()? } else { native_dialog(cli.approver_auth)? });
        if !cli.policy_has_ask() {
            eprintln!("note: --approver prompt, but nothing asks for approval (no --ask, --ask-sites, --ask-actions, --risky ask, --foreground ask or policy file `ask`): the dialog will never appear");
        }
        // the click dialog is `osascript`'s, the system sheet is drawn by the authentication processes: no session may read or press either
        let hidden: &[&str] = if cli.approver_auth { &prompt::AUTH_APPS } else { &prompt::PROMPT_APPS };
        let mut policy_flags = cli.policy_flags.clone();
        policy_flags.deny.extend(hidden.iter().map(|s| s.to_string())); // a reload of the policy file keeps them denied (R4.1)
        patched = Cli { deny: cli.deny.iter().cloned().chain(hidden.iter().map(|s| s.to_string())).collect(), policy_flags, ..cli.clone() };
        &patched
    } else { cli };
    // ---- end r4.2 approvals ----
    // ---- r4.5 secrets: a bad vault file refuses to start, rather than failing the first type_secret
    if let Some(p) = &cli.secrets_file { deskhand_core::check_secrets_file(std::path::Path::new(p))?; }
    // ---- end r4.5 secrets ----
    // ---- r7.8 observability: validate opt-in OTLP endpoint before binding the socket
    let otel = match deskhand_observability::otlp::resolve_endpoint(cli.otel_endpoint.as_deref()) {
        Some(raw) => Some(deskhand_observability::otlp::OtelEndpoint::parse(&raw, cli.otel_insecure_remote)?),
        None => {
            if cli.otel_insecure_remote {
                return Err("--otel-insecure-remote requires --otel-endpoint (or DESKHAND_OTEL_ENDPOINT / OTEL_EXPORTER_OTLP_METRICS_ENDPOINT / OTEL_EXPORTER_OTLP_ENDPOINT)".into());
            }
            None
        }
    };
    // ---- end r7.8 observability ----
    let path = socket_path(cli);
    // Fail closed: no audit log, no daemon.
    let log_path = audit_path(cli)?;
    let defaults = AuditOptions::default();
    let log = FileLog::open_with(&log_path, AuditOptions { max_bytes: cli.audit_max_bytes.unwrap_or(defaults.max_bytes), keep: cli.audit_keep.unwrap_or(defaults.keep) })?;
    let listener = bind(&path).map_err(|e| format!("cannot start daemon: {e}"))?;
    eprintln!("deskhand daemon listening on {} (audit log: {})", path.display(), log_path.display());
    if cli.policy_has_ask() && !cli.approver_prompt && !cli.approver_notify {
        // a closed stderr (a supervisor that stopped reading) must not take the daemon down with a failed print
        let _ = std::io::Write::write_all(&mut std::io::stderr(), b"approvals: ask rules are on. Anything they hold waits for a person: run `deskhand approvals --watch --daemon` (or an approval app); with nobody connected it is refused (approval_denied)\n");
    }
    let stop = Arc::new(AtomicBool::new(false));

    if cli.browser_bridge {
        let bpath = cli.bridge.as_ref().map(PathBuf::from).unwrap_or_else(bridge_path);
        // B1: the session secret exists before the socket does, so a host that finds the socket finds the secret. Both fail closed.
        let (auth, token) = deskhand_browser::BridgeAuth::create(&token_path(&bpath)).map_err(|e| format!("cannot open the browser bridge: {e}"))?;
        let auth = auth.with_extra_hosts(cli.bridge_hosts.iter().map(PathBuf::from).collect());
        let blistener = bind(&bpath).map_err(|e| format!("cannot open the browser bridge: {e}"))?;
        eprintln!("browser bridge listening on {} (hosts must present the session secret in {}, and run as this user from an installed deskhand-browser-host)", bpath.display(), token.path().display());
        let (refused_tx, refused_rx) = std::sync::mpsc::channel();
        let sites = cli.site_policy()?;
        // a blocklist unless --allow-sites names the only sites: --deny-sites wins either way
        if cli.allow_sites.is_none() {
            eprintln!("warning: every public http(s) site is open to the agent{} (no --allow-sites); pass --deny-sites for the ones that are not", if cli.deny_sites.is_empty() { String::new() } else { format!(" except {}", cli.deny_sites.join(", ")) });
        }
        if cli.allow_private_network {
            eprintln!("warning: this machine and the local network (localhost, private ranges, link-local and metadata addresses) are open to the agent (--allow-private-network)");
        }
        let uploads = deskhand_browser::UploadPolicy::new(&cli.upload_dirs)?;
        if uploads.is_off() {
            eprintln!("browser uploads are off (no --upload-dirs): browser_upload_file refuses every file");
        } else {
            eprintln!("browser uploads may take files from: {}", uploads.dirs().iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", "));
        }
        let bridge = BrowserBridge::new(sites).with_uploads(uploads).with_auth(auth).with_refusal_reports(refused_tx);
        let (b, s) = (bridge.clone(), Arc::clone(&stop));
        std::thread::spawn(move || { let _ = b.serve(blistener, s); });
        let composite = Composite { inner: platform, browser: BrowserPlatform::new(bridge) };
        let hub = whole_lock_if_asked(Hub::new(exec::engine_for(composite, cli), Box::new(SystemClock), Box::new(log)));
        let done = finish(hub, listener, stop, cli, dialog, notifier, otel, Some(refused_rx));
        drop(token); // the secret goes when the daemon stops
        return done;
    }
    let hub = whole_lock_if_asked(Hub::new(exec::engine_for(platform, cli), Box::new(SystemClock), Box::new(log)));
    finish(hub, listener, stop, cli, dialog, notifier, otel, None)
}

/// `DESKHAND_HUB_LOCK=whole` puts every platform call back under the whole hub lock (see `docs/hub-lock.md`): the way out if a backend
/// or an app misbehaves when it is called from several threads. Anything else (or nothing) is the default, split lock.
fn whole_lock_if_asked<P: deskhand_core::Platform>(hub: Hub<P>) -> Hub<P> {
    if std::env::var("DESKHAND_HUB_LOCK").is_ok_and(|v| v.eq_ignore_ascii_case("whole")) {
        eprintln!("DESKHAND_HUB_LOCK=whole: every platform call is made under the whole hub lock (one hung app can block the others)");
        return hub.with_whole_lock();
    }
    hub
}

/// The dialog this build can show for `--approver prompt` or, with `auth`, the system's Touch ID / password sheet.
fn native_dialog(auth: bool) -> Result<Arc<dyn prompt::Dialog>, String> {
    if !auth { return prompt::native_dialog(); }
    #[cfg(target_os = "macos")]
    { Ok(Arc::new(auth::TouchId)) }
    #[cfg(not(target_os = "macos"))]
    { Err("--approver auth uses macOS's LocalAuthentication (Touch ID or the account password); there is no such sheet for this platform yet. Use --approver socket and `deskhand approvals --watch`".into()) }
}

/// A `--fake` daemon (tests only) takes its dialog's answers from `DESKHAND_TEST_DIALOG=approve|deny|fail`.
fn test_dialog() -> Result<Arc<dyn prompt::Dialog>, String> {
    let delay = std::time::Duration::from_millis(std::env::var("DESKHAND_TEST_DIALOG_DELAY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0));
    Ok(match std::env::var("DESKHAND_TEST_DIALOG").as_deref() {
        Ok("approve") => Arc::new(prompt::Scripted(prompt::Answer::Approve, false, delay)),
        Ok("fail") => Arc::new(prompt::Scripted(prompt::Answer::Deny, true, delay)),
        Ok("deny") => Arc::new(prompt::Scripted(prompt::Answer::Deny, false, delay)),
        _ => return Err("with --fake, --approver prompt needs DESKHAND_TEST_DIALOG=approve, deny or fail".into()),
    })
}

/// A `--fake` daemon (tests only) takes its notifier behavior from `DESKHAND_TEST_NOTIFY=ok|fail`
/// and optionally logs emitted notifications as JSONL to `DESKHAND_TEST_NOTIFY_OUT`.
fn test_notifier() -> Result<Arc<dyn notify::Notifier>, String> {
    let out_path = std::env::var_os("DESKHAND_TEST_NOTIFY_OUT").map(PathBuf::from);
    match std::env::var("DESKHAND_TEST_NOTIFY").as_deref() {
        Ok("ok") => Ok(Arc::new(notify::ScriptedNotifier { fail: false, out_path })),
        Ok("fail") => Ok(Arc::new(notify::ScriptedNotifier { fail: true, out_path })),
        _ => Err("with --fake, --approver notify needs DESKHAND_TEST_NOTIFY=ok or fail".into()),
    }
}

/// Start plugins (if asked) and serve until killed.
#[allow(clippy::too_many_arguments)]
fn finish<P: Platform + Send + 'static>(mut hub: Hub<P>, listener: Listener, stop: Arc<AtomicBool>, cli: &Cli, dialog: Option<Arc<dyn prompt::Dialog>>, notifier: Option<Arc<dyn notify::Notifier>>, otel: Option<deskhand_observability::otlp::OtelEndpoint>, bridge_refusals: Option<std::sync::mpsc::Receiver<deskhand_browser::PeerRefusal>>) -> Result<(), String> {
    // ---- r4.2 approvals, prompt mode: the prompt is the one approver whose decision counts, attached before the first connection
    let prompt_who = match &dialog {
        Some(_) => Some(hub.attach_prompt_approver().map_err(|c| format!("cannot start the approval prompt: {c} (is the audit log writable?)"))?),
        None => None,
    };
    let notify_who = match &notifier {
        Some(_) => Some(hub.attach_approver("notify").map_err(|c| format!("cannot start the approval notifier: {c} (is the audit log writable?)"))?),
        None => None,
    };
    // ---- r7.2 replay: a live recording, when asked for. A copy of each session for `deskhand replay`; it gates nothing.
    if let Some(dir) = &cli.record {
        let rec = deskhand_trace::LiveRecorder::new(std::path::Path::new(dir))?;
        hub.set_recorder(Some(Box::new(rec)));
        eprintln!("recording: every session's reads and actions go to {dir} (one file per session; owner only on Unix). The files hold what was on screen and what was typed (browser, clipboard and screenshot calls are not recorded): keep them private, and read a `deskhand view` page (typed text and values are blanked, titles are not) before sharing one");
    }
    // ---- end r7.2 replay ----
    let hub = Arc::new(Mutex::new(hub));
    // ---- R4.1 policy hot reload: the policy file is read again when its content changes, and swapped in whole
    if let Some(path) = cli.policy_file.as_ref().filter(|_| !cli.no_policy_reload) {
        let reloader = policy_reloader(cli, path)?;
        let (h, s) = (Arc::clone(&hub), Arc::clone(&stop));
        let every = policy_poll_interval();
        std::thread::spawn(move || watch_policy(reloader, every, s, move |r| h.lock().unwrap_or_else(|p| p.into_inner()).apply_policy_reload(r)));
        eprintln!("policy: {path} is watched for changes (every {} ms); an edit that is not valid blocks everything until it is fixed", every.as_millis());
    }
    // ---- end R4.1 ----
    // ---- B1: a peer the browser bridge turned away is written to the audit log, by the one thread that may
    if let Some(rx) = bridge_refusals {
        let h = Arc::clone(&hub);
        std::thread::spawn(move || {
            for r in rx {
                eprintln!("browser bridge refused a peer: {}: {}", r.code, r.detail);
                h.lock().unwrap_or_else(|p| p.into_inner()).note_bridge_peer_refused(r.code, &r.detail, r.peer_pid, r.suppressed);
            }
        });
    }
    if let (Some(who), Some(d)) = (prompt_who, dialog) {
        let (h, s) = (Arc::clone(&hub), Arc::clone(&stop));
        std::thread::spawn(move || prompt::run_loop(h, who, d, s));
        eprintln!("approvals: a dialog on screen decides every ask; a decision sent over the socket is refused");
    }
    if let (Some(who), Some(n)) = (notify_who, notifier) {
        let (h, s) = (Arc::clone(&hub), Arc::clone(&stop));
        std::thread::spawn(move || notify::run_loop(h, who, n, s));
        let _ = std::io::Write::write_all(&mut std::io::stderr(), b"approvals: posting OS notifications for each ask (a notification alone cannot approve; approve via `deskhand approvals approve <id>`)\n");
    }
    // ---- end r4.2 approvals ----
    let mut ext: Option<Arc<dyn Extension>> = None;
    if let Some(dir) = &cli.plugins {
        let mut grants = Grants::new();
        for (name, perms) in &cli.grants {
            let ps = perms.iter().map(|p| Permission::parse(p).ok_or_else(|| format!("unknown permission {p:?} in --grant {name} (use read_tree, act)")))
                .collect::<Result<Vec<_>, _>>()?;
            grants.entry(name.clone()).or_default().extend(ps);
        }
        let host = Arc::new(PluginHost::new(Arc::clone(&hub)));
        for w in host.start_all(std::path::Path::new(dir), &grants) {
            eprintln!("warning: {w}");
        }
        for s in host.status() {
            eprintln!("plugin {} {}: requested [{}], granted [{}]", s.name, s.version, s.requested.join(","), s.granted.join(","));
        }
        ext = Some(host);
    }
    // ---- r7.8 observability: opt-in OTLP/HTTP JSON metrics exporter ----
    if let Some(ep) = otel {
        let interval = cli
            .otel_interval_secs
            .map(std::time::Duration::from_secs)
            .unwrap_or(deskhand_observability::otlp::DEFAULT_EXPORT_INTERVAL);
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            format!("otel exporter: sending counters and action latency histograms every {}s to {}\n", interval.as_secs(), ep.url).as_bytes(),
        );
        let _ = deskhand_observability::otlp::spawn_exporter(Arc::clone(&hub), ep, interval, Arc::clone(&stop));
    }
    // ---- end r7.8 observability ----
    serve_with(listener, hub, stop, ext).map_err(|e| format!("daemon stopped: {e}"))
}

// ---- R4.1 policy hot reload ----
/// The reloader for the daemon's or in-process mcp's policy file, seeded with the content read at startup (so the first poll only
/// reports a change made since then). The flags it merges with are the command line's, before the file.
fn policy_reloader(cli: &Cli, path: &str) -> Result<deskhand_core::PolicyReloader, String> {
    let (r, _) = deskhand_core::PolicyReloader::start(path, cli.policy_flags.clone())?;
    // the file may have changed between the parse at startup and now: say so on the first poll rather than miss it
    Ok(if cli.policy_hash.as_deref() == Some(r.hash()) { r } else { r.seeded_with(cli.policy_hash.clone().unwrap_or_default()) })
}

/// How often the daemon looks at its policy file: `DESKHAND_POLICY_POLL_MS` (50 ms to 60 s), 500 ms by default.
fn policy_poll_interval() -> std::time::Duration {
    let ms = std::env::var("DESKHAND_POLICY_POLL_MS").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(500).clamp(50, 60_000);
    std::time::Duration::from_millis(ms)
}

/// One line on stderr for a reload (the daemon also writes it to the audit log). A closed stderr must not stop anything.
fn report_reload(r: &deskhand_core::Reload, withdrawn: usize) {
    let more = if withdrawn > 0 { format!("; {withdrawn} waiting approval(s) withdrawn") } else { String::new() };
    let line = if r.applied() { format!("policy: reloaded {}{more}\n", r.audit_detail()) } else { format!("error: policy: {}{more}\n", r.audit_detail()) };
    let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
}

/// Poll the policy file until `stop`, handing each change to `apply` (which returns how many approvals it withdrew).
fn watch_policy(mut r: deskhand_core::PolicyReloader, every: std::time::Duration, stop: Arc<AtomicBool>, apply: impl Fn(&deskhand_core::Reload) -> usize) {
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        std::thread::sleep(every);
        if let Some(change) = r.poll() {
            let n = apply(&change);
            report_reload(&change, n);
        }
    }
}
// ---- end R4.1 ----

/// `deskhand plugin list|call`.
fn run_plugin(cli: &Cli, call: &Option<(String, String, String)>) -> Result<(), String> {
    match call {
        None if !cli.remote() => {
            let dir = cli.plugins.as_deref().ok_or("give --plugins <dir> to inspect manifests, or --daemon to ask the running daemon")?;
            let found = discover(std::path::Path::new(dir));
            if found.is_empty() { println!("no plugins in {dir}"); }
            for (path, m) in found {
                match m {
                    Ok(m) => println!("{} {} wants [{}] tools [{}]", m.name, m.version,
                        m.permissions.iter().map(|p| p.as_str()).collect::<Vec<_>>().join(","),
                        m.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(",")),
                    Err(e) => println!("INVALID {}: {e}", path.display()),
                }
            }
            Ok(())
        }
        None => {
            let mut c = Client::connect_named(&socket_path(cli), "cli").map_err(|e| deskhand_rpc::unreachable_message(e, &socket_path(cli)))?;
            let v = c.call_detailed("plugin.list", serde_json::Value::Null).map_err(|(_, m)| m)?;
            for p in v.as_array().into_iter().flatten() {
                println!("{} {} running={} requested={} granted={} tools={}", p["name"].as_str().unwrap_or("?"), p["version"].as_str().unwrap_or("?"),
                    p["running"], p["requested"], p["granted"], p["tools"]);
            }
            Ok(())
        }
        Some((plugin, tool, args)) => {
            if !cli.remote() { return Err("`plugin call` needs the daemon: add --daemon (or --socket)".into()); }
            let args: serde_json::Value = serde_json::from_str(args).map_err(|e| format!("args are not valid JSON: {e}"))?;
            let mut c = Client::connect_named(&socket_path(cli), "cli").map_err(|e| deskhand_rpc::unreachable_message(e, &socket_path(cli)))?;
            let v = c.call_detailed("plugin.call", serde_json::json!({"plugin": plugin, "tool": tool, "args": args})).map_err(|(code, m)| format!("{code}: {m}"))?;
            println!("{}", if cli.json { v.to_string() } else { serde_json::to_string_pretty(&v).unwrap_or_default() });
            Ok(())
        }
    }
}

/// `deskhand browser install|uninstall`: register (or remove) the native-messaging host manifest.
fn run_browser(cli: &Cli, install: bool) -> Result<(), String> {
    let name = cli.browser.as_deref().ok_or("--browser is required (chrome, chromium, firefox or zen)")?;
    let browser = Browser::parse(name).ok_or_else(|| format!("unknown browser {name:?} (use chrome, chromium, firefox or zen)"))?;
    let dir = match &cli.dir {
        Some(d) => PathBuf::from(d),
        None => browser.manifest_dir().ok_or("cannot work out the browser's manifest directory (HOME is not set); pass --dir")?,
    };
    if !install {
        let removed = binstall::uninstall(browser, &dir)?;
        println!("{}", if removed { format!("removed {}/{}.json", dir.display(), binstall::HOST_NAME) } else { "nothing to remove".to_string() });
        return Ok(());
    }
    let host_name = if cfg!(windows) { "deskhand-browser-host.exe" } else { "deskhand-browser-host" };
    let built = std::env::current_exe().map_err(|e| e.to_string())?
        .parent().ok_or("cannot find the install directory")?.join(host_name);
    let host_dir = match &cli.host_dir {
        Some(d) => PathBuf::from(d),
        None => binstall::default_host_dir().ok_or("cannot work out where to install the host (HOME is not set); pass --host-dir")?,
    };
    // Copy it out of the build tree: a stable path, and one the OS does not guard from the browser.
    let host = binstall::copy_host(&built, &host_dir)?;
    let ids = if cli.extension_ids.is_empty() { vec![browser.default_extension_id().to_string()] } else { cli.extension_ids.clone() };
    let file = binstall::install(browser, &host, &ids, &dir)?;
    println!("wrote {}", file.display());
    println!("host: {} (copied from {}; re-run install after rebuilding)", host.display(), built.display());
    println!("allowed extension(s): {}", ids.join(", "));
    println!("next: load the extension (extension/build.sh {}), then run `deskhand daemon --browser-bridge`",
        if matches!(browser, Browser::Firefox) { "firefox" } else { "chrome" });
    Ok(())
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    // the helper that draws the activity pill: started by the engine itself, never by a person, so it has no place in the usage text
    #[cfg(target_os = "macos")]
    if argv.first().map(String::as_str) == Some(deskhand_platform_macos::indicator::HELPER_ARG) && argv.len() == 1 {
        return ExitCode::from(u8::try_from(deskhand_platform_macos::indicator::run_helper()).unwrap_or(1));
    }
    // ---- live check kit: `selftest` has flags of its own (docs/live-checks.md) ----
    if argv.first().map(String::as_str) == Some("selftest") {
        return ExitCode::from(selftest::main(&argv[1..]));
    }
    // ---- end live check kit ----
    let cli = match args::parse(&argv) {
        Ok(c) => c,
        Err(e) if e.starts_with(args::POLICY_FILE_REFUSED) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{}", args::USAGE);
            // `replay` has its own exit codes (0 ok, 1 diverged, 2 refused, 3 error): a bad command line is an error
            return ExitCode::from(if argv.first().map(String::as_str) == Some("replay") { 3 } else { 2 });
        }
    };

    if let Command::Plugin { call } = &cli.command {
        return match run_plugin(&cli, call) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    if let Command::Recipe(c) = &cli.command {
        return match recipecmd::run(&cli, c) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::from(1),
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    if cli.command == Command::Record {
        return match recordcmd::run(&cli) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    if let Command::Trigger(c) = &cli.command {
        return match triggercmd::run(&cli, c) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::from(1),
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }
    if matches!(cli.command, Command::Schedule(_) | Command::Scheduler) {
        return match schedulecmd::run(&cli) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::from(1),
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    if let Command::Browser { install } = cli.command {
        return match run_browser(&cli, install) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    // ---- r4.2 approvals: the person's side of `ask`, over a connection with no session ----
    if let Command::Approvals { op } = &cli.command {
        return match approvals::run(&cli, op, &socket_path(&cli), &mut std::io::stdout()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }
    // ---- end r4.2 approvals ----
    // ---- R4.1: how the policy decides, offline ----
    if let Command::Policy { op } = &cli.command {
        return match policycmd::run(&cli, op, &mut std::io::stdout()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }
    // ---- r7.6: who holds which window, and the person taking one back, over a connection with no session ----
    if let Command::Leases { op } = &cli.command {
        return match leasecmd::run(&cli, op, &socket_path(&cli), &mut std::io::stdout()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }
    // ---- end r7.6 ----

    if cli.command == Command::Mcp {
        // ---- r4.5 secrets ----
        if let Some(p) = &cli.secrets_file {
            if let Err(e) = deskhand_core::check_secrets_file(std::path::Path::new(p)) {
                eprintln!("error: {e}");
                return ExitCode::from(1);
            }
        }
        // ---- end r4.5 secrets ----
        // ---- r4.2 approvals: an in-process server has nobody who can approve, unless the person turned on elicitation
        if !cli.remote() && cli.policy_has_ask() && !cli.elicit_approvals {
            eprintln!("note: ask rules are on, but an in-process `deskhand mcp` has nobody who can approve: every asked action is refused (approval_denied). Run `deskhand daemon` with the same rules and `deskhand approvals --watch`, and attach with `deskhand mcp --daemon` (or, the weaker approver, let the MCP client answer: --elicit-approvals --audit <path>, see docs/trust.md)");
        }
        if cli.elicit_approvals {
            eprintln!("note: --elicit-approvals: a request an `ask` rule holds is put to this MCP client, if it supports form elicitation. Its host answers, so this protects nothing if the host is the agent (docs/trust.md)");
        }
        // ---- end r4.2 approvals ----
        // stdout belongs to the protocol: every diagnostic goes to stderr
        let stdout = std::io::stdout().lock();
        let r = if cli.remote() {
            let sock = socket_path(&cli);
            match Client::connect_named(&sock, "mcp") {
                Ok(mut c) => {
                    let mode = if cli.elicit_approvals {
                        match c.session_id() {
                            Some(sid) => ElicitMode::Remote(Box::new(RemoteDecider::new(sock, sid.to_string()))),
                            None => { eprintln!("error: the daemon did not name this session, so --elicit-approvals cannot be scoped to it"); return ExitCode::from(1); }
                        }
                    } else {
                        ElicitMode::Off
                    };
                    serve_stdio_eliciting(&mut c, std::io::stdin(), stdout, mode).map_err(|e| e.to_string())
                }
                Err(code) => Err(deskhand_rpc::unreachable_message(code, &sock)),
            }
        } else {
            // in-process elicitation decides on the record or not at all: `parse` refuses it without --audit
            let mode = match (cli.elicit_approvals, cli.audit.as_deref()) {
                (true, Some(p)) => match FileLog::open(std::path::Path::new(p)) {
                    Ok(log) => ElicitMode::Local(Box::new(log)),
                    Err(e) => { eprintln!("error: {e}"); return ExitCode::from(1); }
                },
                (true, None) => { eprintln!("error: --elicit-approvals in an in-process `deskhand mcp` needs --audit <path>"); return ExitCode::from(1); }
                (false, _) => ElicitMode::Off,
            };
            // R4.1: an in-process server reads its policy file again before each request (it has no audit log: stderr says it)
            let mut reloader = match cli.policy_file.as_deref().filter(|_| !cli.no_policy_reload).map(|p| policy_reloader(&cli, p)).transpose() {
                Ok(r) => r,
                Err(e) => { eprintln!("error: {e}"); return ExitCode::from(1); }
            };
            if let Some(r) = &reloader { eprintln!("policy: {} is read again before each request; an edit that is not valid blocks everything until it is fixed", r.path().display()); }
            fn before<P: Platform>(reloader: &mut Option<deskhand_core::PolicyReloader>) -> impl FnMut(&mut Local<P>) + '_ {
                move |local: &mut Local<P>| {
                    let Some(change) = reloader.as_mut().and_then(|r| r.poll()) else { return };
                    let eff = match &change.outcome { deskhand_core::ReloadOutcome::Applied(e) => Some(e), _ => None };
                    let n = local.0.apply_policy(eff, change.note());
                    report_reload(&change, n);
                }
            }
            if cli.fake {
                let mut local = Local(exec::engine_for(FakePlatform::new("TextEdit"), &cli));
                serve_stdio_eliciting_with(&mut local, std::io::stdin(), stdout, mode, before(&mut reloader)).map_err(|e| e.to_string())
            } else {
                let mut local = Local(exec::engine_for(desktop(), &cli));
                serve_stdio_eliciting_with(&mut local, std::io::stdin(), stdout, mode, before(&mut reloader)).map_err(|e| e.to_string())
            }
        };
        return match r {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    if matches!(cli.command, Command::Replay { .. }) {
        return ExitCode::from(evalcmd::run_replay(&cli));
    }

    if cli.command == Command::Eval || matches!(cli.command, Command::View { .. } | Command::Leaderboard(_)) {
        let r = match &cli.command {
            Command::Eval => evalcmd::run_eval(&cli),
            Command::Leaderboard(op) => evalcmd::run_leaderboard(&cli, op),
            Command::View { .. } => viewcmd::run_view(&cli),
            _ => unreachable!(),
        };
        return match r {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    if cli.command == Command::Audit {
        return match run_audit(&cli) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    if cli.command == Command::AuditExport {
        let path = match audit_path(&cli) {
            Ok(p) => p,
            Err(e) => { eprintln!("error: {e}"); return ExitCode::from(1); }
        };
        return match auditcmd::run_export(&cli, &path, &mut std::io::stdout().lock(), &mut std::io::stderr().lock()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    if cli.command == Command::Top {
        return match topcmd::run(&cli, &socket_path(&cli)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    if cli.command == Command::Daemon {
        let r = if cli.fake { run_daemon(FakePlatform::new("TextEdit"), &cli) } else { run_daemon(desktop(), &cli) };
        return match r {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    if matches!(cli.command, Command::Watch { .. }) {
        let r = if cli.remote() {
            match Client::connect_named(&socket_path(&cli), "cli-watch") {
                Ok(mut c) => watch::run_remote(&mut c, &cli, &mut out),
                Err(code) => {
                    eprintln!("error: {}", deskhand_rpc::unreachable_message(code, &socket_path(&cli)));
                    return ExitCode::from(1);
                }
            }
        } else if cli.fake {
            watch::run_local(&mut exec::engine_for(FakePlatform::new("TextEdit"), &cli), &cli, &mut out)
        } else {
            watch::run_local(&mut exec::engine_for(desktop(), &cli), &cli, &mut out)
        };
        return match r {
            Ok(()) => ExitCode::SUCCESS,
            Err(code) => { eprintln!("error: {code}"); ExitCode::from(1) }
        };
    }
    if cli.command == Command::Resume && cli.remote() {
        // the person's call: a connection with no session, which the daemon accepts and an agent's never is
        let r = Client::connect_bare(&socket_path(&cli)).and_then(|mut c| deskhand_core::Api::resume(&mut c));
        return match r {
            Ok(()) => { println!("resumed: actions are accepted again"); ExitCode::SUCCESS }
            Err(code) => { eprintln!("error: {}", deskhand_rpc::unreachable_message(code, &socket_path(&cli))); ExitCode::from(1) }
        };
    }
    let (result, detail) = if cli.remote() {
        match Client::connect_named(&socket_path(&cli), "cli") {
            Ok(mut client) => (exec::run(&mut client, &cli, &mut out, &mut err), deskhand_core::Api::error_detail(&mut client)),
            Err(code) => {
                eprintln!("error: {}", deskhand_rpc::unreachable_message(code, &socket_path(&cli)));
                return ExitCode::from(1);
            }
        }
    } else if cli.fake {
        let mut eng = exec::engine_for(FakePlatform::new("TextEdit"), &cli);
        (exec::run(&mut eng, &cli, &mut out, &mut err), eng.take_detail())
    } else {
        let mut eng = exec::engine_for(desktop(), &cli);
        (exec::run(&mut eng, &cli, &mut out, &mut err), eng.take_detail())
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => {
            match detail {
                Some(d) => eprintln!("error: {code}: {d}"),
                None => eprintln!("error: {code}"),
            }
            ExitCode::from(1)
        }
    }
}
