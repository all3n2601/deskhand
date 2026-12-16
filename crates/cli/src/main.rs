mod args;
mod exec;

use deskhand_core::Engine;
use deskhand_platform_macos::MacPlatform;
use std::process::ExitCode;

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let cli = match args::parse(&argv) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}\n\n{}", args::USAGE);
            return ExitCode::from(2);
        }
    };
    let mut engine = Engine::new(MacPlatform, exec::policy_for(&cli));
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    match exec::run(&mut engine, &cli, &mut out, &mut err) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => {
            eprintln!("error: {code}");
            ExitCode::from(1)
        }
    }
}
