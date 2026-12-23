//! R7.6: two sessions, two TextEdit windows (the scratch document and the window File > New opened). Each takes a window
//! lease; the second cannot take the first's window; the first edits its own; the second's edit of the first's window is
//! refused. Skipped when there is only one window (run the menus check first).
//!
//! The window ids passed to `lease.acquire` are the `list_windows` ids (`[id]`), and the element ids each session then acts on
//! come from its own `read_tree` and name elements inside the leased window: the check never carries an element id from one
//! session to the other. If window leases come to scope element ids to a window (so `e3` means "e3 of window N"), this check
//! still holds, since it reads in each session before acting; what it asserts is only which session's edit lands.
use super::{done, Step};
use crate::selftest::desk::{self, windows, Desk};
use crate::selftest::model::Verdict;
use crate::selftest::{Ctx, APP};
use serde_json::{json, Value};

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

pub fn list_argv(sock: &str) -> Vec<String> { vec!["deskhand".into(), "leases".into(), "list".into(), "--socket".into(), sock.into()] }

fn rpc(ctx: &mut Ctx, d: &mut dyn Desk, label: &str, method: &str, params: Value) -> Result<Value, String> {
    let r = d.rpc(method, params.clone());
    ctx.calls.push(json!({"session": label, "rpc": method, "args": params, "error": r.is_err(), "answer": match &r { Ok(v) => v.to_string(), Err(e) => e.clone() }}));
    r
}

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let token = ctx.scratch()?.token.clone();
    let ws = windows(&ctx.tool("list_windows", json!({"app": APP})).text);
    let Some(mine) = ws.iter().find(|w| w.title.contains(&token)).cloned() else { return Ok(Verdict::fail("the scratch document's window is not listed")) };
    let Some(other) = ws.iter().find(|w| w.id != mine.id).cloned() else {
        return Ok(Verdict::skip("only one TextEdit window: the menus check (File > New) makes the second; run it first"));
    };
    let mut a = ctx.svc.session("selftest-lease-a").map_err(Verdict::fail)?;
    let mut b = ctx.svc.session("selftest-lease-b").map_err(Verdict::fail)?;
    let la = rpc(ctx, &mut *a, "lease-a", "lease.acquire", json!({"app": APP, "window": mine.id}));
    let lb = rpc(ctx, &mut *b, "lease-b", "lease.acquire", json!({"app": APP, "window": other.id}));
    if la.is_err() || lb.is_err() {
        if la.as_ref().err().or(lb.as_ref().err()).is_some_and(|e| e.contains("unsupported") || e.contains("method")) {
            return Ok(Verdict::skip("this daemon has no window leases (lease.acquire with a window)"));
        }
        return Ok(Verdict::fail(format!("a window lease on a free window was refused: a={la:?} b={lb:?}")));
    }
    let clash = rpc(ctx, &mut *b, "lease-b", "lease.acquire", json!({"app": APP, "window": mine.id}));
    // each session reads (names are per session), then acts in the scratch document
    let ta = ctx.tool_on(&mut *a, "lease-a", "read_tree", json!({"app": APP})).text;
    let tb = ctx.tool_on(&mut *b, "lease-b", "read_tree", json!({"app": APP})).text;
    let ida = desk::in_window(&desk::lines(&ta), &token, "TextArea").map(|l| l.id.clone());
    let idb = desk::in_window(&desk::lines(&tb), &token, "TextArea").map(|l| l.id.clone());
    let (Some(ida), Some(idb)) = (ida, idb) else { return Ok(Verdict::fail("a session could not find the scratch document's text area")) };
    let own = ctx.tool_on(&mut *a, "lease-a", "append_text", json!({"app": APP, "id": ida, "text": format!(" LEASE-A-{token}")}));
    let theirs = ctx.tool_on(&mut *b, "lease-b", "append_text", json!({"app": APP, "id": idb, "text": format!(" LEASE-B-{token}")}));
    let sock = ctx.svc.socket().to_string_lossy().into_owned();
    let list = ctx.svc.run(&list_argv(&sock), std::time::Duration::from_secs(10));
    let text = ctx.doc_text().unwrap_or_default();
    let ok = clash.is_err() && !own.error && theirs.error && text.contains(&format!("LEASE-A-{token}")) && !text.contains(&format!("LEASE-B-{token}"));
    Ok(Verdict::check(ok, "both window leases granted side by side; the other's window was refused to each; only the holder's edit landed",
        format!("clash refused: {}, holder's edit ok: {}, other's edit refused: {} ({})", clash.is_err(), !own.error, theirs.error, super::screen::first_line(&theirs.text)))
        .with("leases_list", list.tail(2000)).with("clash", format!("{clash:?}")))
}
