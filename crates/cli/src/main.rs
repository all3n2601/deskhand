mod args;
mod exec;

use args::{Cli, Command};
use deskhand_core::{Engine, FakePlatform, Platform};
use deskhand_platform_macos::MacPlatform;
use deskhand_rpc::{bind, default_socket_path, serve, Client};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

fn socket_path(cli: &Cli) -> PathBuf {
    cli.socket.as_ref().map(PathBuf::from).unwrap_or_else(default_socket_path)
}

fn run_daemon<P: Platform + Send + 'static>(platform: P, cli: &Cli) -> Result<(), String> {
    let path = socket_path(cli);
    let listener = bind(&path).map_err(|e| format!("cannot start daemon: {e}"))?;
    eprintln!("deskhand daemon listening on {}", path.display());
    let engine = Arc::new(Mutex::new(Engine::new(platform, exec::policy_for(cli))));
    serve(listener, engine, Arc::new(AtomicBool::new(false))).map_err(|e| format!("daemon stopped: {e}"))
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

    if cli.command == Command::Daemon {
        let r = if cli.fake { run_daemon(FakePlatform::new("TextEdit"), &cli) } else { run_daemon(MacPlatform, &cli) };
        return match r {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("error: {e}"); ExitCode::from(1) }
        };
    }

    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let result = if cli.remote() {
        match Client::connect(&socket_path(&cli)) {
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
