mod args;
mod evalcmd;
mod exec;
mod watch;

use args::{Cli, Command};
use deskhand_core::{Engine, FakePlatform, Hub, Platform, SystemClock};
use deskhand_browser::install::{self as binstall, Browser};
use deskhand_browser::{bridge_path, BrowserBridge, BrowserPlatform, Composite, SitePolicy};
use deskhand_mcp::{serve_stdio, Local};
use deskhand_platform_macos::MacPlatform;
use deskhand_rpc::{bind, default_audit_path, default_socket_path, serve, verify_audit, Client, FileLog};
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

/// Print the log's health and its last entries.
fn run_audit(cli: &Cli) -> Result<(), String> {
    let path = audit_path(cli)?;
    let n = verify_audit(&path)?;
    println!("{}: {n} records, sequence intact", path.display());
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    for l in &lines[lines.len().saturating_sub(20)..] {
        println!("{l}");
    }
    Ok(())
}

fn run_daemon<P: Platform + Send + 'static>(platform: P, cli: &Cli) -> Result<(), String> {
    let path = socket_path(cli);
    // Fail closed: no audit log, no daemon.
    let log_path = audit_path(cli)?;
    let log = FileLog::open(&log_path)?;
    let listener = bind(&path).map_err(|e| format!("cannot start daemon: {e}"))?;
    eprintln!("deskhand daemon listening on {} (audit log: {})", path.display(), log_path.display());
    let stop = Arc::new(AtomicBool::new(false));

    if cli.browser_bridge {
        let bpath = cli.bridge.as_ref().map(PathBuf::from).unwrap_or_else(bridge_path);
        let blistener = bind(&bpath).map_err(|e| format!("cannot open the browser bridge: {e}"))?;
        eprintln!("browser bridge listening on {}", bpath.display());
        let sites = if cli.allow_all_sites {
            eprintln!("warning: every http(s) site is open to the agent (--allow-all-sites)");
            SitePolicy::allow_all()
        } else {
            SitePolicy::new(cli.allow_sites.clone(), cli.deny_sites.clone())
        };
        let bridge = BrowserBridge::new(sites);
        let (b, s) = (bridge.clone(), Arc::clone(&stop));
        std::thread::spawn(move || { let _ = b.serve(blistener, s); });
        let composite = Composite { inner: platform, browser: BrowserPlatform::new(bridge) };
        let hub = Hub::new(Engine::new(composite, exec::policy_for(cli)), Box::new(SystemClock), Box::new(log));
        return serve(listener, Arc::new(Mutex::new(hub)), stop).map_err(|e| format!("daemon stopped: {e}"));
    }
    let hub = Hub::new(Engine::new(platform, exec::policy_for(cli)), Box::new(SystemClock), Box::new(log));
    serve(listener, Arc::new(Mutex::new(hub)), stop).map_err(|e| format!("daemon stopped: {e}"))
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
        let removed = binstall::uninstall(&dir)?;
        println!("{}", if removed { format!("removed {}/{}.json", dir.display(), binstall::HOST_NAME) } else { "nothing to remove".to_string() });
        return Ok(());
    }
    let built = std::env::current_exe().map_err(|e| e.to_string())?
        .parent().ok_or("cannot find the install directory")?.join("deskhand-browser-host");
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
    let cli = match args::parse(&argv) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}\n\n{}", args::USAGE);
            return ExitCode::from(2);
        }
    };

    if let Command::Browser { install } = cli.command {
        return match run_browser(&cli, install) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    if cli.command == Command::Mcp {
        // stdout belongs to the protocol: every diagnostic goes to stderr
        let stdin = std::io::stdin().lock();
        let stdout = std::io::stdout().lock();
        let r = if cli.remote() {
            match Client::connect_named(&socket_path(&cli), "mcp") {
                Ok(mut c) => serve_stdio(&mut c, stdin, stdout).map_err(|e| e.to_string()),
                Err(code) => Err(format!("{code} (is `deskhand daemon` running at {}?)", socket_path(&cli).display())),
            }
        } else if cli.fake {
            serve_stdio(&mut Local(Engine::new(FakePlatform::new("TextEdit"), exec::policy_for(&cli))), stdin, stdout)
                .map_err(|e| e.to_string())
        } else {
            serve_stdio(&mut Local(Engine::new(MacPlatform, exec::policy_for(&cli))), stdin, stdout)
                .map_err(|e| e.to_string())
        };
        return match r {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    if cli.command == Command::Eval || matches!(cli.command, Command::Replay { .. }) {
        let r = if cli.command == Command::Eval { evalcmd::run_eval(&cli) } else { evalcmd::run_replay(&cli) };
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

    if cli.command == Command::Daemon {
        let r = if cli.fake { run_daemon(FakePlatform::new("TextEdit"), &cli) } else { run_daemon(MacPlatform, &cli) };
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
                    eprintln!("error: {code} (is `deskhand daemon` running at {}?)", socket_path(&cli).display());
                    return ExitCode::from(1);
                }
            }
        } else if cli.fake {
            watch::run_local(&mut Engine::new(FakePlatform::new("TextEdit"), exec::policy_for(&cli)), &cli, &mut out)
        } else {
            watch::run_local(&mut Engine::new(MacPlatform, exec::policy_for(&cli)), &cli, &mut out)
        };
        return match r {
            Ok(()) => ExitCode::SUCCESS,
            Err(code) => { eprintln!("error: {code}"); ExitCode::from(1) }
        };
    }
    let result = if cli.remote() {
        match Client::connect_named(&socket_path(&cli), "cli") {
            Ok(mut client) => exec::run(&mut client, &cli, &mut out, &mut err),
            Err(code) => {
                eprintln!("error: {code} (is `deskhand daemon` running at {}?)", socket_path(&cli).display());
                return ExitCode::from(1);
            }
        }
    } else if cli.fake {
        exec::run(&mut Engine::new(FakePlatform::new("TextEdit"), exec::policy_for(&cli)), &cli, &mut out, &mut err)
    } else {
        exec::run(&mut Engine::new(MacPlatform, exec::policy_for(&cli)), &cli, &mut out, &mut err)
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => {
            eprintln!("error: {code}");
            ExitCode::from(1)
        }
    }
}
