//! `deskhand leases list | take-back <app> [<window>] [--for SECS] | give-back <app> [<window>]` (R7.6): who holds which app or
//! window, and the person taking one back. A daemon connection with no session, the way `resume` and `approvals` connect: the daemon
//! accepts take-back from such a connection only, and refuses (and logs) an agent's.
use crate::args::{Cli, LeasesOp};
use deskhand_core::{one_line, ErrorCode, LeaseView};
use deskhand_rpc::Client;
use std::io::Write;

fn explain(code: ErrorCode) -> String {
    match code {
        ErrorCode::NotFound => "not found: the app has no such window, or the person holds nothing there to give back".into(),
        ErrorCode::PolicyBlocked => "the daemon refused: taking a window back is the person's, from a connection that has not opened a session".into(),
        ErrorCode::Unsupported => "this platform cannot list the app's windows, so a window cannot be named: take the whole app back".into(),
        other => other.to_string(),
    }
}

/// One lease as the person reads it. Names and titles are the client's and the app's own text: escaped for a terminal.
pub fn render(v: &LeaseView) -> String {
    let what = match &v.window {
        Some(w) => format!("{} window [{}] {}", one_line(&v.app), one_line(&w.id), deskhand_core::quote_title(&w.title)),
        None => format!("{} (the whole app)", one_line(&v.app)),
    };
    let who = if v.holder == deskhand_core::PERSON { "the person (a take-back)".to_string() } else { format!("session {} ({})", one_line(&v.holder), one_line(&v.name)) };
    let widened = if v.widened { "\n    widened: another window came to have the title of the window you took back, so you hold every window with that title" } else { "" };
    format!("{what}\n    held by {who}; lapses in {} s{widened}\n", v.expires_in_ms.div_ceil(1000))
}

pub fn run(cli: &Cli, op: &LeasesOp, socket: &std::path::Path, out: &mut dyn Write) -> Result<(), String> {
    let mut c = Client::connect_bare(socket).map_err(|e| deskhand_rpc::unreachable_message(e, socket))?;
    let w = |e: std::io::Error| e.to_string();
    match op {
        LeasesOp::List => {
            let v = c.leases(None).map_err(explain)?;
            if cli.json { writeln!(out, "{}", serde_json::to_string(&v).unwrap_or_default()).map_err(w)?; }
            else if v.is_empty() { writeln!(out, "no app or window is leased").map_err(w)?; }
            else { for l in &v { write!(out, "{}", render(l)).map_err(w)?; } }
        }
        LeasesOp::TakeBack { app, window } => {
            let dropped = c.take_back(app, window.as_deref(), cli.for_secs.map(|s| s.saturating_mul(1000))).map_err(explain)?;
            if cli.json { writeln!(out, "{}", serde_json::to_string(&dropped).unwrap_or_default()).map_err(w)?; }
            else {
                let at = match window { Some(win) => format!("{} window [{}]", one_line(app), one_line(win)), None => one_line(app) };
                writeln!(out, "took back {at}: no session can lease or act there until `deskhand leases give-back` (or the hold lapses)").map_err(w)?;
                for l in &dropped { write!(out, "dropped: {}", render(l)).map_err(w)?; }
            }
        }
        LeasesOp::GiveBack { app, window } => {
            c.give_back(app, window.as_deref()).map_err(explain)?;
            if !cli.json { writeln!(out, "gave back {}: sessions may lease it again", window.as_ref().map_or(one_line(app), |win| format!("{} window [{}]", one_line(app), one_line(win)))).map_err(w)?; }
            else { writeln!(out, "{{}}").map_err(w)?; }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::LeasedWindow;

    #[test]
    fn a_lease_reads_as_what_is_held_by_whom_and_for_how_long() {
        let v = LeaseView { app: "TextEdit".into(), scope: "window".into(), window: Some(LeasedWindow { id: "0.2".into(), title: "Report".into() }), holder: "f4-1".into(), name: "agent\u{1b}[31m".into(), expires_in_ms: 12_001, widened: false };
        let t = render(&v);
        assert!(t.starts_with("TextEdit window [0.2] \"Report\"\n"), "{t}");
        assert!(t.contains("session f4-1") && t.contains("lapses in 13 s"), "{t}");
        assert!(!t.contains('\u{1b}'), "a session's name cannot drive the terminal: {t:?}");
        let p = LeaseView { app: "TextEdit".into(), scope: "app".into(), window: None, holder: "person".into(), name: String::new(), expires_in_ms: 1_000, widened: false };
        assert!(render(&p).contains("the whole app") && render(&p).contains("the person"), "{}", render(&p));
        assert!(!render(&v).contains("widened"));
        let w = LeaseView { holder: "person".into(), name: String::new(), widened: true, ..v };
        assert!(render(&w).contains("widened") && render(&w).contains("every window with that title"), "{}", render(&w));
    }
}
