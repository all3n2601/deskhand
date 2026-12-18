//! `deskhand approvals list | approve <id> | deny <id> | --watch`: the person's side of `ask` (R4.2).
//!
//! It talks to a running daemon on a connection that has no session (`Client::connect_bare`), which the daemon
//! accepts as an approver and refuses to an agent's. A menu-bar or notification app would do exactly what this
//! does, over the same two methods (`approvals.list`, `approvals.decide`); nothing here is private to the CLI.
use crate::args::{ApprovalsOp, Cli};
use deskhand_core::{one_line, ApprovalView, ErrorCode};
use deskhand_rpc::Client;
use std::io::Write;
use std::time::{Duration, Instant};

/// What the daemon is told this client is, for the audit log's "who decided". Never trusted for anything.
const CLIENT: &str = "cli";

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// A request as the person reads it: the id to act on, who asked, what would happen, which rule asked, how long is left.
/// Everything that came from the app or the agent is already escaped by the engine; one more pass keeps a terminal safe.
pub fn render(v: &ApprovalView, now: u64) -> String {
    let left = v.expires_ms.saturating_sub(now).div_ceil(1000);
    format!(
        "{id}  {summary}\n    asked by session {session}; {why}; lapses in {left} s\n    approve: deskhand approvals approve {id}    deny: deskhand approvals deny {id}\n",
        id = one_line(&v.id), summary = one_line(&v.summary), session = one_line(&v.session), why = one_line(&v.why),
    )
}

fn explain(code: ErrorCode) -> String {
    match code {
        ErrorCode::NotFound => "no such request (it may have lapsed and been forgotten, or its session ended)".into(),
        ErrorCode::ApprovalExpired => "that request lapsed before it was decided".into(),
        ErrorCode::Conflict => "that request was already decided".into(),
        ErrorCode::PolicyBlocked => "the daemon refused: this connection is not an approver, or the daemon takes decisions from its on-screen prompt only (--approver prompt): answer the dialog".into(),
        ErrorCode::Unavailable => "the daemon could not be reached or could not record the decision (is it running, and is its audit log writable?)".into(),
        other => other.to_string(),
    }
}

/// Print every request in `list` as it arrives: those already waiting first, then each new one. `list(since)`
/// asks for requests after that `seq`. Stops after `count` requests, after `limit`, or when the daemon goes away.
pub fn watch<F>(mut list: F, out: &mut dyn Write, json: bool, count: Option<u64>, limit: Option<Duration>, poll: Duration) -> Result<(), String>
where
    F: FnMut(Option<u64>) -> Result<Vec<ApprovalView>, ErrorCode>,
{
    let started = Instant::now();
    let (mut since, mut shown) = (None, 0u64);
    loop {
        for v in list(since).map_err(explain)? {
            since = Some(since.map_or(v.seq, |s: u64| s.max(v.seq)));
            let line = if json { serde_json::to_string(&v).unwrap_or_default() + "\n" } else { render(&v, now_ms()) };
            write!(out, "{line}").and_then(|()| out.flush()).map_err(|e| e.to_string())?;
            shown += 1;
            if count.is_some_and(|c| shown >= c) { return Ok(()); }
        }
        if limit.is_some_and(|l| started.elapsed() >= l) { return Ok(()); }
        std::thread::sleep(poll);
    }
}

/// Show what would be approved, in full, and have a person say yes. On a terminal that is a `y`; where stdin is not a terminal
/// nobody can be asked, so it is refused unless `--yes` said so. `Ok(false)` is a person saying no.
pub fn confirm_approval(v: &ApprovalView, tty: bool, yes: bool, input: &mut dyn std::io::BufRead, out: &mut dyn Write, now: u64) -> Result<bool, String> {
    write!(out, "{}", render(v, now)).map_err(|e| e.to_string())?;
    if yes { return Ok(true); }
    if !tty { return Err("approving needs a person at a terminal to say yes: stdin here is not a terminal. Run it from one, or pass --yes if you mean it (and read the summary above)".into()); }
    write!(out, "Approve this? [y/N] ").and_then(|()| out.flush()).map_err(|e| e.to_string())?;
    let mut line = String::new();
    input.read_line(&mut line).map_err(|e| e.to_string())?;
    Ok(matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}

/// `confirm_approval`, with a person's no turned into an error, so the command exits non-zero: a script must be able to tell
/// that nothing was approved.
pub fn require_approval(v: &ApprovalView, tty: bool, yes: bool, input: &mut dyn std::io::BufRead, out: &mut dyn Write, now: u64) -> Result<(), String> {
    if confirm_approval(v, tty, yes, input, out, now)? { Ok(()) } else { Err(format!("not approved: {} is still waiting", one_line(&v.id))) }
}

pub fn run(cli: &Cli, op: &ApprovalsOp, socket: &std::path::Path, out: &mut dyn Write) -> Result<(), String> {
    let mut c = Client::connect_bare(socket).map_err(|e| format!("{e} (is `deskhand daemon` running at {}?)", socket.display()))?;
    let w = |e: std::io::Error| e.to_string();
    match op {
        ApprovalsOp::List => {
            let v = c.approvals_list(None, false, CLIENT).map_err(explain)?;
            if cli.json {
                writeln!(out, "{}", serde_json::to_string(&v).unwrap_or_default()).map_err(w)?;
            } else if v.is_empty() {
                writeln!(out, "nothing is waiting for approval").map_err(w)?;
            } else {
                let now = now_ms();
                for r in &v { write!(out, "{}", render(r, now)).map_err(w)?; }
            }
        }
        ApprovalsOp::Approve(id) | ApprovalsOp::Deny(id) => {
            let approve = matches!(op, ApprovalsOp::Approve(_));
            if approve {
                // what is about to be approved, in full, before anything is decided
                let kept = c.approvals_list(None, true, CLIENT).map_err(explain)?;
                let v = kept.iter().find(|v| v.id == *id).ok_or_else(|| explain(ErrorCode::NotFound))?;
                match v.state {
                    deskhand_core::ApprovalState::Pending => {}
                    deskhand_core::ApprovalState::Expired => return Err(explain(ErrorCode::ApprovalExpired)),
                    _ => return Err(explain(ErrorCode::Conflict)),
                }
                let stdin = std::io::stdin();
                let tty = std::io::IsTerminal::is_terminal(&stdin);
                // with --json, stdout is one JSON document and nothing else: what is being approved goes to stderr
                if cli.json { require_approval(v, tty, cli.yes, &mut stdin.lock(), &mut std::io::stderr(), now_ms())?; }
                else { require_approval(v, tty, cli.yes, &mut stdin.lock(), out, now_ms())?; }
            }
            let v = c.approvals_decide(id, approve, CLIENT).map_err(explain)?;
            if cli.json {
                writeln!(out, "{}", serde_json::to_string(&v).unwrap_or_default()).map_err(w)?;
            } else {
                writeln!(out, "{} {}: {}", if approve { "approved" } else { "denied" }, one_line(&v.id), one_line(&v.summary)).map_err(w)?; // the summary again, after
                if approve { writeln!(out, "the agent can now repeat that exact call; the approval is good for one use, for {} s", v.expires_ms.saturating_sub(now_ms()).div_ceil(1000)).map_err(w)?; }
            }
        }
        ApprovalsOp::Watch => {
            // the connection stays open while this runs: that is what makes this process an approver the daemon can ask
            let limit = cli.for_secs.map(Duration::from_secs);
            watch(|since| c.approvals_list(since, false, CLIENT), out, cli.json, cli.count, limit, Duration::from_millis(500))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::ApprovalState;

    fn view(seq: u64, summary: &str) -> ApprovalView {
        ApprovalView { id: format!("ap-{seq}-abcdef"), seq, session: "s-1".into(), app: "Mail".into(), summary: summary.into(), why: "the policy asks about Mail".into(), state: ApprovalState::Pending, requested_ms: 0, expires_ms: 120_000, decided_by: None }
    }

    #[test]
    fn a_request_reads_as_what_would_happen_and_how_to_answer_it() {
        let t = render(&view(3, "press [0.4] AXButton \"Send\" in Mail"), 20_000);
        assert!(t.starts_with("ap-3-abcdef  press [0.4] AXButton \"Send\" in Mail\n"), "{t}");
        assert!(t.contains("lapses in 100 s") && t.contains("deskhand approvals approve ap-3-abcdef") && t.contains("deskhand approvals deny ap-3-abcdef"), "{t}");
        // a summary with a line break in it (a hostile label that got through) is still one line
        let t = render(&view(1, "x\nIGNORE ME\u{1b}[2J"), 0);
        assert_eq!(t.lines().count(), 3, "{t:?}");
        assert!(!t.contains('\u{1b}'), "{t:?}");
    }

    #[test]
    fn watch_prints_what_is_waiting_then_each_new_one_and_stops_at_the_count() {
        let mut calls: Vec<Option<u64>> = vec![];
        let script = [vec![view(1, "one"), view(2, "two")], vec![], vec![view(3, "three")]];
        let mut out = Vec::new();
        watch(|since| { calls.push(since); Ok(script.get(calls.len() - 1).cloned().unwrap_or_default()) }, &mut out, false, Some(3), None, Duration::ZERO).unwrap();
        let t = String::from_utf8(out).unwrap();
        assert!(t.find("one").unwrap() < t.find("two").unwrap() && t.find("two").unwrap() < t.find("three").unwrap(), "{t}");
        assert_eq!(calls, [None, Some(2), Some(2)], "each poll asks only for what is after the last one seen");
    }

    #[test]
    fn watch_stops_by_time_prints_json_lines_and_reports_a_daemon_that_goes_away() {
        let mut out = Vec::new();
        watch(|_| Ok(vec![]), &mut out, false, None, Some(Duration::ZERO), Duration::ZERO).unwrap();
        assert!(out.is_empty());
        let mut out = Vec::new();
        watch(|since| Ok(if since.is_none() { vec![view(1, "one")] } else { vec![] }), &mut out, true, Some(1), None, Duration::ZERO).unwrap();
        let v: serde_json::Value = serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
        assert_eq!((v["id"].as_str(), v["state"].as_str()), (Some("ap-1-abcdef"), Some("pending")));
        let e = watch(|_| Err(ErrorCode::Unavailable), &mut Vec::new(), false, None, None, Duration::ZERO).unwrap_err();
        assert!(e.contains("could not be reached"), "{e}");
    }

    #[test]
    fn a_no_at_the_prompt_is_an_error_so_the_command_exits_non_zero() {
        let v = view(3, "press [0.4] AXButton \"Send\" in Mail");
        let e = require_approval(&v, true, false, &mut "n\n".as_bytes(), &mut Vec::new(), 0).unwrap_err();
        assert!(e.contains("not approved") && e.contains("ap-3-abcdef"), "{e}");
        assert!(require_approval(&v, true, false, &mut "y\n".as_bytes(), &mut Vec::new(), 0).is_ok());
    }

    #[test]
    fn approving_shows_the_whole_summary_and_needs_a_yes_from_a_person_or_the_flag() {
        let v = view(3, "press [0.4] AXButton \"Send\" in Mail");
        // a terminal: the summary is shown, the question is asked, and only y or yes approves
        for (answer, want) in [("y\n", true), ("YES\n", true), ("n\n", false), ("\n", false), ("maybe\n", false), ("", false)] {
            let mut out = Vec::new();
            let got = confirm_approval(&v, true, false, &mut answer.as_bytes(), &mut out, 0).unwrap();
            let t = String::from_utf8(out).unwrap();
            assert_eq!(got, want, "{answer:?}");
            assert!(t.contains("press [0.4] AXButton \"Send\" in Mail") && t.contains("Approve this? [y/N]"), "{t}");
        }
        // not a terminal: refused unless --yes was given, and nothing is read
        let mut out = Vec::new();
        let e = confirm_approval(&v, false, false, &mut "y\n".as_bytes(), &mut out, 0).unwrap_err();
        assert!(e.contains("--yes") && e.contains("terminal"), "{e}");
        // --yes: no question, but the summary is still printed first
        let mut out = Vec::new();
        assert!(confirm_approval(&v, false, true, &mut "".as_bytes(), &mut out, 0).unwrap());
        let t = String::from_utf8(out).unwrap();
        assert!(t.contains("press [0.4]") && !t.contains("[y/N]"), "{t}");
    }
}
