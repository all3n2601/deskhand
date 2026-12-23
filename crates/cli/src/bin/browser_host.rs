//! `deskhand-browser-host`: the program the browser launches for native messaging.
//! It relays between the browser (length-prefixed JSON on stdio) and the running daemon's
//! bridge socket. Browsers pass their own arguments (the extension origin); we ignore them. The first thing it sends the
//! daemon is the daemon's session secret, read from the private file next to the socket: without it the daemon refuses the host.
use deskhand_browser::host::{connect_authenticated, relay, write_frame};
use deskhand_browser::bridge_path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let path = bridge_path();
    match connect_authenticated(&path, 8) {
        Ok(daemon) => match relay(std::io::stdin(), std::io::stdout(), daemon) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("deskhand-browser-host: {e}"); ExitCode::from(1) }
        },
        Err(e) => {
            // tell the extension why, then exit so it backs off and retries
            let _ = write_frame(&mut std::io::stdout(), br#"{"type":"error","error":"daemon_unavailable"}"#);
            eprintln!("deskhand-browser-host: cannot reach the daemon at {}: {e}", path.display());
            ExitCode::from(1)
        }
    }
}
