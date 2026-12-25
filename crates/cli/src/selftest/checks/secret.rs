//! R4.5: type_secret into a native secure field. The field is the kit's own: a small window that `osascript` draws from the
//! script below (an accessory process: it is shown, never activated, and never takes the front), titled with the scratch
//! token. The daemon binds this sitting's throwaway secret to `osascript` only. The check focuses the field, types the secret,
//! and compares what the field holds (the script prints it when told to finish) with the secret, without ever writing the
//! value anywhere: the evidence keeps only whether it matched, and the answers, reads and audit log are searched for it.
use super::{done, Step};
use crate::selftest::desk::{self, windows};
use crate::selftest::model::Verdict;
use crate::selftest::services::SECRET_NAME;
use crate::selftest::Ctx;
use serde_json::{json, Value};
use std::time::Duration;

pub const FIELD_APP: &str = "osascript";

/// JXA: a titled window with one secure text field, shown without activating, pumping its own events until the done file
/// appears (or the time is up); then it prints the field's value and exits. The field is the window's first responder and the
/// window the app's key window, as a real app's password field has the caret: that is not activation (the app stays behind
/// the front one and gets no keys from the person), but without it the app has no focused element for `type_secret` to aim at.
pub const FIELD_SCRIPT: &str = r#"ObjC.import('Cocoa');
function run(argv) {
  const token = argv[0], secs = Number(argv[1] || 90), done = argv[2];
  const app = $.NSApplication.sharedApplication;
  app.setActivationPolicy($.NSApplicationActivationPolicyAccessory);
  app.finishLaunching;
  const win = $.NSWindow.alloc.initWithContentRectStyleMaskBackingDefer($.NSMakeRect(60, 60, 440, 110), $.NSWindowStyleMaskTitled, $.NSBackingStoreBuffered, false);
  win.title = $('deskhand-selftest-secure-' + token);
  const field = $.NSSecureTextField.alloc.initWithFrame($.NSMakeRect(20, 40, 400, 24));
  field.placeholderString = $('scratch secure field (deskhand selftest)');
  win.contentView.addSubview(field);
  win.orderFrontRegardless;
  win.makeFirstResponder(field);
  win.makeKeyWindow;
  const fm = $.NSFileManager.defaultManager;
  const end = Date.now() + secs * 1000;
  while (Date.now() < end && !fm.fileExistsAtPath($(done))) {
    const ev = app.nextEventMatchingMaskUntilDateInModeDequeue($.NSEventMaskAny, $.NSDate.dateWithTimeIntervalSinceNow(0.2), $.NSDefaultRunLoopMode, true);
    if (ev && !ev.isNil()) app.sendEvent(ev);
  }
  const v = ObjC.unwrap(field.stringValue);
  win.close;
  return v;
}
"#;

pub fn run(ctx: &mut Ctx) -> Verdict { done(go(ctx)) }

/// Put `<secret>` where the value appears in what the check keeps.
fn redact(calls: &mut [Value], secret: &str) {
    for c in calls {
        if let Some(a) = c.get_mut("answer") {
            if let Some(t) = a.as_str().filter(|t| t.contains(secret)) { *a = json!(t.replace(secret, "<secret>")); }
        }
    }
}

fn go(ctx: &mut Ctx) -> Step<Verdict> {
    let s = ctx.scratch()?;
    let secret = s.secret().ok_or_else(|| Verdict::fail("the sitting's secrets file cannot be read"))?;
    let v = field(ctx, &secret).map(|mut v| {
        v.reason = v.reason.replace(&secret, "<secret>");
        for e in v.evidence.values_mut() {
            if let Some(t) = e.as_str().filter(|t| t.contains(&secret)) { *e = json!(t.replace(&secret, "<secret>")); }
        }
        v
    });
    redact(&mut ctx.calls, &secret);
    v
}

fn field(ctx: &mut Ctx, secret: &str) -> Step<Verdict> {
    let s = ctx.scratch()?;
    let (token, script, flag) = (s.token.clone(), s.dir.join("secure-field.js"), s.dir.join("secure-field.done"));
    let audit = s.dir.join("audit-main.jsonl");
    std::fs::write(&script, FIELD_SCRIPT).map_err(|e| Verdict::fail(format!("cannot write the field script: {e}")))?;
    let argv: Vec<String> = vec!["osascript".into(), "-l".into(), "JavaScript".into(), script.to_string_lossy().into(), token.clone(), "90".into(), flag.to_string_lossy().into()];
    let h = ctx.svc.spawn(&argv).map_err(Verdict::fail)?;
    let title = format!("deskhand-selftest-secure-{token}");
    let finish = |ctx: &mut Ctx| { let _ = std::fs::write(&flag, "done"); ctx.svc.wait(h, Duration::from_secs(10)) };
    let mut seen = false;
    for _ in 0..20 {
        seen = windows(&ctx.tool("list_windows", json!({"app": FIELD_APP})).text).iter().any(|w| w.title == title);
        if seen { break; }
        ctx.svc.sleep(Duration::from_millis(500));
    }
    if !seen {
        let out = finish(ctx);
        return Ok(Verdict::fail("the scratch secure field's window did not appear").with("osascript_exit", json!(out.status)).with("osascript_stderr", out.stderr));
    }
    let t = ctx.tool("read_tree", json!({"app": FIELD_APP})).text;
    let ls = desk::lines(&t);
    let id = desk::in_window(&ls, &token, "SecureTextField").or_else(|| desk::in_window(&ls, &token, "TextField")).map(|l| l.id.clone());
    let Some(id) = id else { let _ = finish(ctx); return Ok(Verdict::fail("no secure field in a read of the scratch window").with("tree", t)) };
    let unbound = ctx.tool("type_secret", json!({"app": FIELD_APP, "name": "not_bound"}));
    let focus = ctx.tool("perform", json!({"app": FIELD_APP, "id": id, "verb": "focus"}));
    let typed = ctx.tool("type_secret", json!({"app": FIELD_APP, "name": SECRET_NAME}));
    let reread = ctx.tool("read_tree", json!({"app": FIELD_APP})).text;
    let out = finish(ctx);
    let matched = out.stdout.trim_end_matches('\n') == secret;
    let leaked_answer = ctx.calls.iter().any(|c| c["answer"].as_str().is_some_and(|a| a.contains(secret)));
    let leaked_audit = std::fs::read_to_string(&audit).map(|a| a.contains(secret)).unwrap_or(false);
    let ok = unbound.error && unbound.says("policy_blocked") && !typed.error && matched && !leaked_answer && !leaked_audit && !reread.contains(secret);
    Ok(Verdict::check(ok, "the secret reached the scratch secure field; no answer, read or audit line held it; an unbound name was refused",
        format!("typed: {}; field holds the secret: {matched}; leaked in an answer: {leaked_answer}, in the audit log: {leaked_audit}; unbound refused: {}; focus: {}",
            super::screen::first_line(&typed.text), unbound.error, super::screen::first_line(&focus.text)))
        .with("field_holds_secret", matched).with("field_length_matches", out.stdout.trim_end_matches('\n').len() == secret.len())
        .with("osascript_exit", json!(out.status)))
}
