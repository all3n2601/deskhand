//! R7.6: two sessions, two TextEdit windows (the scratch document and an empty window this check opens with File > New and
//! closes at the end), through the path an agent uses: `manage_window` with op `lease` / `release`. Each session leases one
//! window; the second cannot lease the first's (`locked`); `list_windows` names the holders; the first edits its own window; the
//! second's edit there is refused (`no_lease`); both release. Skipped when TextEdit's windows are on another Space (behind a
//! full-screen terminal accessibility lists only one of them); a failure when the second window is not listed otherwise.
//!
//! Ids: the window ids passed to `lease` are the ids `list_windows` gives, which are the windows' ids in `read_tree` (#166). Each
//! session reads the tree itself before it acts, so the element ids it uses are its own and lie inside the leased window; no
//! element id is carried from one session to the other. What the check asserts is which session's edit lands and the refusal
//! codes, not how ids are spelled.
use super::{done, Step};
use crate::selftest::desk::{self, windows, Reply};
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::json;

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

pub fn list_argv(sock: &str) -> Vec<String> { vec!["deskhand".into(), "leases".into(), "list".into(), "--socket".into(), sock.into()] }

pub fn lease_args(window: &str, take: bool) -> serde_json::Value {
    json!({"app": APP, "id": window, "op": if take { "lease" } else { "release" }})
}

/// What is wrong with what the two sessions saw, or nothing.
pub fn judge(clash: &Reply, listed: &str, own: &Reply, theirs: &Reply, text: &str, token: &str) -> Vec<String> {
    let mut bad = vec![];
    if !(clash.error && clash.says("locked")) { bad.push(format!("the second session's lease of the first's window was not refused locked: {}", first(clash))); }
    if !(listed.contains("you, ") && listed.contains("session ")) { bad.push("list_windows does not name both holders (you / session ...)".into()); }
    if own.error { bad.push(format!("the holder's edit in its own window failed: {}", first(own))); }
    if !(theirs.error && theirs.says("no_lease")) { bad.push(format!("the other session's edit in the leased window was not refused no_lease: {}", first(theirs))); }
    if !text.contains(&format!("LEASE-A-{token}")) { bad.push("the holder's edit is not in the document".into()); }
    if text.contains(&format!("LEASE-B-{token}")) { bad.push("the other session's edit landed in the leased window".into()); }
    bad
}

fn first(r: &Reply) -> &str { r.text.lines().next().unwrap_or("") }

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let token = ctx.scratch()?.token.clone();
    if !ctx.ensure_doc() { return Ok(Verdict::fail("the scratch document's window is not listed")); }
    let before = windows(&ctx.tool("list_windows", json!({"app": APP})).text);
    // a second window: one already listed, or one of its own (File > New, closed at the end), so this check does not depend
    // on what an earlier one left open
    let mut ws = before.clone();
    let mut made = None;
    let mut menu = None;
    let existing = before.iter().find(|w| !w.title.contains(&token)).cloned();
    if existing.is_none() {
        menu = Some(ctx.tool("menu_action", json!({"app": APP, "path": ["File", "New"]})));
        for _ in 0..10 {
            ws = windows(&ctx.tool("list_windows", json!({"app": APP})).text);
            made = super::menus::new_window(&before, &ws);
            if made.is_some() { break; }
            ctx.svc.sleep(std::time::Duration::from_millis(500));
        }
    }
    let other = existing.or_else(|| made.clone());
    let v = match (ws.iter().find(|w| w.title.contains(&token)).cloned(), other) {
        (Some(mine), Some(other)) => leases(ctx, &token, &mine, &other),
        _ if ctx.off_space() => Ok(Verdict::skip(crate::selftest::OFF_SPACE)),
        (None, Some(_)) => Ok(Verdict::fail("after File > New the scratch document's window is no longer listed, and the window server does not say it is on another Space")),
        (_, None) => Ok(Verdict::fail(format!("File > New did not give a second listed window: {}", menu.as_ref().map(first).unwrap_or_default()))),
    };
    if let Some(w) = made {
        // close only the window this check made: the id it had when it appeared, still holding its title (`manage_window` checks
        // the title at that id again before it acts). A window that moved, or a different one there, is left alone and named.
        let now = windows(&ctx.tool("list_windows", json!({"app": APP})).text);
        if now.iter().any(|x| x.id == w.id && x.title == w.title) {
            let c = ctx.tool("manage_window", json!({"app": APP, "id": w.id, "title": w.title, "op": "close"}));
            if c.error { ctx.svc.tell(&format!("r7.6: the window it opened ({}) did not close: {}", w.title, first(&c))); }
        } else {
            ctx.svc.tell(&format!("r7.6: the window it opened ({}) is no longer at {}: not closed", w.title, w.id));
        }
    }
    ctx.ensure_doc();
    v
}

fn leases(ctx: &mut Ctx, token: &str, mine: &desk::Win, other: &desk::Win) -> Step<Verdict> {
    let token = token.to_string();
    let mut a = ctx.svc.session("selftest-lease-a").map_err(Verdict::fail)?;
    let mut b = ctx.svc.session("selftest-lease-b").map_err(Verdict::fail)?;
    let la = ctx.tool_on(&mut *a, "lease-a", "manage_window", lease_args(&mine.id, true));
    if la.says("unsupported") { return Ok(Verdict::skip(format!("this daemon has no window leases: {}", first(&la)))); }
    let lb = ctx.tool_on(&mut *b, "lease-b", "manage_window", lease_args(&other.id, true));
    if la.error || lb.error {
        return Ok(Verdict::fail(format!("a window lease on a free window was refused: a: {}; b: {}", first(&la), first(&lb))));
    }
    let clash = ctx.tool_on(&mut *b, "lease-b", "manage_window", lease_args(&mine.id, true));
    let listed = ctx.tool_on(&mut *a, "lease-a", "list_windows", json!({"app": APP})).text;
    // each session reads (element ids are per session), then acts in the scratch document
    let ta = ctx.tool_on(&mut *a, "lease-a", "read_tree", json!({"app": APP})).text;
    let tb = ctx.tool_on(&mut *b, "lease-b", "read_tree", json!({"app": APP})).text;
    let ida = desk::in_window(&desk::lines(&ta), &token, "TextArea").map(|l| l.id.clone());
    let idb = desk::in_window(&desk::lines(&tb), &token, "TextArea").map(|l| l.id.clone());
    let (Some(ida), Some(idb)) = (ida, idb) else { return Ok(Verdict::fail("a session could not find the scratch document's text area")) };
    let own = ctx.tool_on(&mut *a, "lease-a", "append_text", json!({"app": APP, "id": ida, "text": format!(" LEASE-A-{token}")}));
    let theirs = ctx.tool_on(&mut *b, "lease-b", "append_text", json!({"app": APP, "id": idb, "text": format!(" LEASE-B-{token}")}));
    let sock = ctx.svc.socket().to_string_lossy().into_owned();
    let list = ctx.svc.run(&list_argv(&sock), std::time::Duration::from_secs(10));
    let ra = ctx.tool_on(&mut *a, "lease-a", "manage_window", lease_args(&mine.id, false));
    let rb = ctx.tool_on(&mut *b, "lease-b", "manage_window", lease_args(&other.id, false));
    drop((a, b));
    let text = ctx.doc_text().unwrap_or_default();
    let mut bad = judge(&clash, &listed, &own, &theirs, &text, &token);
    if ra.error || rb.error { bad.push(format!("a release failed: a: {}; b: {}", first(&ra), first(&rb))); }
    Ok(Verdict::check(bad.is_empty(), "two window leases side by side; the other's window refused locked; list_windows names both holders; only the holder's edit landed (the other's refused no_lease); both released",
        bad.join("; "))
        .with("list_windows_with_leases", listed).with("leases_list", list.tail(2000)).with("clash", clash.text).with("other_edit", theirs.text))
}
