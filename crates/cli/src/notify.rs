//! `deskhand daemon --approver notify`: post an OS notification when an action parks on `ask` (R4.2).
//!
//! Honest limit: a plain OS notification alone cannot approve an action (none of `osascript display
//! notification`, `notify-send`, or a BurntToast-free PowerShell toast gives a safe, unforgeable
//! approval reply without a bundled signed app/helper). So `--approver notify` registers as an
//! approver (so `ask` parks instead of refusing immediately) and posts one sanitized notification
//! per new pending request, telling the person the id and how to approve via `deskhand approvals
//! approve <id>`. Unlike `--approver prompt` and `--approver auth`, socket decisions remain allowed
//! (that is how the person approves or denies).
//!
//! A notification can outlive the request: OS notification history and lock screens keep it. So the
//! summary in it is redacted first (`redact_summary`): every quoted value (typed or pasted text,
//! clipboard text, element titles, keys, menu items, file paths an upload names) becomes `"…"`, and
//! any bare word that is not a plain word, a number or an element id (a path, a mail address, a host)
//! becomes `…`. What stays is the kind of action, the counts, element ids and roles and plain words,
//! e.g. `append 12 characters ("…") to [0.1] AXTextArea "…" in Mail`. The full summary is read with
//! `deskhand approvals list`.
//!
//! Everything that came from the app or the agent is treated as untrusted: control, bidi, zero-width
//! and invisible format characters are stripped, line breaks are collapsed, and lengths are capped
//! before anything is handed to the OS. Text is always passed via argv / env vars, never spliced into
//! AppleScript or PowerShell source code.
use deskhand_core::{sanitize_untrusted, ApprovalView, Hub, Platform};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// After this many consecutive notification failures, detach so `ask` refuses instead of parking
/// requests nobody is notified about.
const MAX_FAILURES: u32 = 3;

/// Maximum lengths for untrusted fields inside a notification.
pub const MAX_APP_CHARS: usize = 40;
pub const MAX_ID_CHARS: usize = 40;
pub const MAX_SUMMARY_CHARS: usize = 180;
pub const MAX_TITLE_CHARS: usize = 80;
pub const MAX_SUBTITLE_CHARS: usize = 80;
pub const MAX_BODY_CHARS: usize = 280;

/// A sanitized OS notification ready for a platform backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub subtitle: String,
    pub body: String,
    pub approval_id: String,
    pub expires_in_secs: u64,
}

/// Platform seam for posting an OS notification.
pub trait Notifier: Send + Sync {
    fn send(&self, n: &Notification) -> Result<(), String>;
}

/// Build a sanitized notification for a pending approval. The approval id and `deskhand approvals
/// approve` command are appended AFTER the capped summary so hostile long text can never push the
/// id out of the message.
pub fn format_notification(v: &ApprovalView, now_ms: u64) -> Notification {
    let app = sanitize_untrusted(&v.app, MAX_APP_CHARS);
    let id = sanitize_untrusted(&v.id, MAX_ID_CHARS);
    let summary = sanitize_untrusted(&redact_summary(&v.summary), MAX_SUMMARY_CHARS);
    let left = v.expires_ms.saturating_sub(now_ms).div_ceil(1000);
    let title = sanitize_untrusted(&format!("deskhand: approval needed in {app}"), MAX_TITLE_CHARS);
    let subtitle = sanitize_untrusted(&format!("{id} (lapses in {left} s)"), MAX_SUBTITLE_CHARS);
    let body = sanitize_untrusted(
        &format!("{summary} — run: deskhand approvals approve {id}"),
        MAX_BODY_CHARS,
    );
    Notification {
        title,
        subtitle,
        body,
        approval_id: id,
        expires_in_secs: left,
    }
}

/// The summary as a notification may show it: each quoted value (`"..."`, with `\"` escapes; an
/// unclosed quote runs to the end) becomes `"…"`, and each bare word that is not a plain ASCII word,
/// a number, or a bracketed element id becomes `…`. Runs of `…` words collapse into one.
pub fn redact_summary(s: &str) -> String {
    let mut unquoted = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            unquoted.push(c);
            continue;
        }
        unquoted.push_str("\"…\"");
        // skip to the closing quote (past `\"` escapes); an unclosed one runs to the end
        while let Some(d) = chars.next() {
            match d {
                '\\' => { chars.next(); }
                '"' => break,
                _ => {}
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    for word in unquoted.split_whitespace() {
        let w = redact_word(word);
        if w == "…" && out.last().is_some_and(|l| l == "…") {
            continue;
        }
        out.push(w);
    }
    out.join(" ")
}

/// One whitespace-separated word of a summary, kept when it is plain, else `…`.
fn redact_word(word: &str) -> String {
    const OPEN: &[char] = &['(', '[', '{', '"'];
    const CLOSE: &[char] = &[')', ']', '}', '"', ',', '.', ':', ';', '!', '?', '…'];
    let core = word.trim_start_matches(OPEN).trim_end_matches(CLOSE);
    if core.is_empty() {
        return word.to_string();
    }
    let start = word.len() - word.trim_start_matches(OPEN).len();
    let (lead, rest) = word.split_at(start);
    let trail = &rest[core.len()..];
    let plain_word = core.chars().all(|c| c.is_ascii_alphanumeric() || c == '\'' || c == '-') && core.chars().any(|c| c.is_ascii_alphanumeric());
    let number = core.starts_with(|c: char| c.is_ascii_digit())
        && core.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '%' | 'x'))
        && core.matches('.').count() <= 1;
    // an element id, `[0.2.1]`: digits and dots inside brackets
    let element_id = lead.ends_with('[') && trail.starts_with(']') && core.chars().all(|c| c.is_ascii_digit() || c == '.');
    if plain_word || number || element_id {
        word.to_string()
    } else {
        format!("{lead}…{trail}")
    }
}

/// Escape XML / Pango markup characters (`&`, `<`, `>`, `"`, `'`) so notification daemons that
/// interpret markup in notification text (e.g. libnotify/dunst/mako on Linux, WinRT toast XML on
/// Windows) never render injected tags or break XML structure.
pub fn escape_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Arguments for macOS `/usr/bin/osascript`: every untrusted string is passed via `argv` after `--`,
/// never interpolated into the AppleScript text.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn osascript_args(n: &Notification) -> Vec<String> {
    vec![
        "-e".into(),
        "on run argv".into(),
        "-e".into(),
        "display notification (item 2 of argv) with title (item 1 of argv) subtitle (item 3 of argv)".into(),
        "-e".into(),
        "end run".into(),
        "--".into(),
        n.title.clone(),
        n.body.clone(),
        n.subtitle.clone(),
    ]
}

/// Arguments for Linux `notify-send`: markup-escaped text placed after `--` so strings starting
/// with `-` are never interpreted as flags.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn notify_send_args(n: &Notification) -> Vec<String> {
    let expire_ms = n.expires_in_secs.clamp(5, 120).saturating_mul(1000);
    vec![
        "--app-name=deskhand".into(),
        "--urgency=normal".into(),
        format!("--expire-time={expire_ms}"),
        "--".into(),
        escape_markup(&n.title),
        escape_markup(&n.body),
    ]
}

/// Fixed PowerShell script for Windows WinRT Toast notifications (no BurntToast dependency).
/// Reads title, subtitle and body from environment variables and assigns them via DOM `InnerText`
/// so untrusted characters can never escape into PowerShell code or toast XML.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_toast_script() -> &'static str {
    "$ErrorActionPreference = 'Stop'; \
     [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
     [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] > $null; \
     $xml = New-Object Windows.Data.Xml.Dom.XmlDocument; \
     $xml.LoadXml('<toast><visual><binding template=\"ToastGeneric\"><text id=\"1\"></text><text id=\"2\"></text></binding></visual></toast>'); \
     $texts = $xml.GetElementsByTagName('text'); \
     $texts.Item(0).InnerText = $env:DESKHAND_NOTIFY_TITLE; \
     $texts.Item(1).InnerText = $env:DESKHAND_NOTIFY_BODY; \
     $toast = [Windows.UI.Notifications.ToastNotification]::new($xml); \
     [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe').Show($toast)"
}

/// How long a notification backend (`osascript`, `notify-send`, `powershell.exe`) may run before it is stopped: a hung
/// one must not hold up the loop that notifies about every later request.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux", windows)), allow(dead_code))]
pub const NOTIFY_TIMEOUT: Duration = Duration::from_secs(10);

/// Run a notification backend with `timeout`: stdin and stdout closed, the first 2 KiB of stderr kept for the error. A
/// backend still running at the deadline is killed and reaped, and that is a failure like any other (three in a row
/// detach the notifier).
#[cfg_attr(not(any(target_os = "macos", target_os = "linux", windows)), allow(dead_code))]
pub fn run_bounded(cmd: &mut std::process::Command, what: &str, timeout: Duration) -> Result<(), String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| format!("failed to run {what}: {e}"))?;
    let mut err_pipe = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let (mut kept, mut buf) = (Vec::new(), [0u8; 512]);
        while let Some(p) = err_pipe.as_mut() {
            match p.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => { let room = 2048usize.saturating_sub(kept.len()); kept.extend_from_slice(&buf[..n.min(room)]); }
            }
        }
        kept
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{what} did not finish within {} s and was stopped", timeout.as_secs_f32()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => { let _ = child.kill(); let _ = child.wait(); return Err(format!("{what}: {e}")); }
        }
    };
    let stderr = reader.join().unwrap_or_default();
    if status.success() { Ok(()) } else { Err(format!("{what} failed: {}", String::from_utf8_lossy(&stderr).trim())) }
}

#[cfg(target_os = "macos")]
pub struct MacOsascriptNotifier;

#[cfg(target_os = "macos")]
impl Notifier for MacOsascriptNotifier {
    fn send(&self, n: &Notification) -> Result<(), String> {
        run_bounded(std::process::Command::new("/usr/bin/osascript").args(osascript_args(n)), "osascript", NOTIFY_TIMEOUT)
    }
}

#[cfg(target_os = "linux")]
pub struct LinuxNotifySendNotifier;

#[cfg(target_os = "linux")]
impl Notifier for LinuxNotifySendNotifier {
    fn send(&self, n: &Notification) -> Result<(), String> {
        run_bounded(std::process::Command::new("notify-send").args(notify_send_args(n)), "notify-send (is libnotify-bin installed?)", NOTIFY_TIMEOUT)
    }
}

#[cfg(windows)]
pub struct WindowsToastNotifier;

#[cfg(windows)]
impl Notifier for WindowsToastNotifier {
    fn send(&self, n: &Notification) -> Result<(), String> {
        let body = if n.subtitle.is_empty() {
            n.body.clone()
        } else {
            format!("{} — {}", n.subtitle, n.body)
        };
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", windows_toast_script()]).env("DESKHAND_NOTIFY_TITLE", &n.title).env("DESKHAND_NOTIFY_BODY", body);
        run_bounded(&mut cmd, "powershell.exe (toast notification)", NOTIFY_TIMEOUT)
    }
}

/// Test notifier for `daemon --fake --approver notify`, driven by `DESKHAND_TEST_NOTIFY=ok|fail`
/// and optional `DESKHAND_TEST_NOTIFY_OUT=<path>` (JSONL log of emitted notifications).
pub struct ScriptedNotifier {
    pub fail: bool,
    pub out_path: Option<std::path::PathBuf>,
}

impl Notifier for ScriptedNotifier {
    fn send(&self, n: &Notification) -> Result<(), String> {
        if let Some(p) = &self.out_path {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .map_err(|e| e.to_string())?;
            let line = serde_json::json!({
                "title": n.title,
                "subtitle": n.subtitle,
                "body": n.body,
                "approval_id": n.approval_id,
                "expires_in_secs": n.expires_in_secs,
            })
            .to_string();
            writeln!(f, "{line}").map_err(|e| e.to_string())?;
        }
        if self.fail {
            Err("scripted notification failure".into())
        } else {
            Ok(())
        }
    }
}

/// Select the native OS notification backend for this platform.
pub fn native_notifier() -> Result<Arc<dyn Notifier>, String> {
    #[cfg(target_os = "macos")]
    { Ok(Arc::new(MacOsascriptNotifier)) }
    #[cfg(target_os = "linux")]
    { Ok(Arc::new(LinuxNotifySendNotifier)) }
    #[cfg(windows)]
    { Ok(Arc::new(WindowsToastNotifier)) }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    { Err("--approver notify has no notification backend for this platform; use --approver socket and `deskhand approvals --watch`".into()) }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Poll once for new pending approvals and post one notification per new request.
/// The hub lock is never held while calling `notifier.send`. On failure, the request is left
/// pending (another approver can still decide it); after `MAX_FAILURES` consecutive failures,
/// this notifier detaches so `ask` fails closed again.
pub fn step<P: Platform>(
    hub: &Mutex<Hub<P>>,
    who: &str,
    notifier: &dyn Notifier,
    since: &mut Option<u64>,
    failures: &mut u32,
    clock: &dyn Fn() -> u64,
) -> usize {
    let waiting = match hub.lock().unwrap_or_else(|p| p.into_inner()).approvals_list(who, *since, false) {
        Ok(v) => v,
        Err(_) => return 0,
    };
    let mut sent = 0;
    for v in waiting {
        *since = Some(since.map_or(v.seq, |s| s.max(v.seq)));
        let now = clock();
        if v.expires_ms <= now {
            continue;
        }
        let n = format_notification(&v, now);
        sent += 1;
        match notifier.send(&n) {
            Ok(()) => *failures = 0,
            Err(e) => {
                *failures += 1;
                let _ = std::io::Write::write_all(
                    &mut std::io::stderr(),
                    format!(
                        "approval notify: could not post notification for {}: {e}\n",
                        sanitize_untrusted(&v.id, MAX_ID_CHARS)
                    )
                    .as_bytes(),
                );
                if *failures >= MAX_FAILURES {
                    hub.lock().unwrap_or_else(|p| p.into_inner()).detach_approver(who);
                    let _ = std::io::Write::write_all(
                        &mut std::io::stderr(),
                        b"approval notify: notifications keep failing; detaching notifier so unmonitored asks are refused\n",
                    );
                    return sent;
                }
            }
        }
    }
    sent
}

/// Run `step` until `stop` is set or `MAX_FAILURES` consecutive errors detach this notifier.
pub fn run_loop<P: Platform + Send + 'static>(
    hub: Arc<Mutex<Hub<P>>>,
    who: String,
    notifier: Arc<dyn Notifier>,
    stop: Arc<AtomicBool>,
) {
    struct Detach<P: Platform>(Arc<Mutex<Hub<P>>>, String);
    impl<P: Platform> Drop for Detach<P> {
        fn drop(&mut self) {
            self.0.lock().unwrap_or_else(|p| p.into_inner()).detach_approver(&self.1);
        }
    }
    let _guard = Detach(Arc::clone(&hub), who.clone());
    let (mut since, mut failures) = (None, 0u32);
    while !stop.load(Ordering::Relaxed) {
        step(&hub, &who, notifier.as_ref(), &mut since, &mut failures, &now_ms);
        if failures >= MAX_FAILURES {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::{Action, ApprovalState, AskRules, ElementId, Engine, FakePlatform, ManualClock, MemoryLog, Policy};

    #[derive(Default)]
    struct FakeNotifier {
        sent: Mutex<Vec<Notification>>,
        fail: Mutex<bool>,
    }

    impl Notifier for FakeNotifier {
        fn send(&self, n: &Notification) -> Result<(), String> {
            self.sent.lock().unwrap().push(n.clone());
            if *self.fail.lock().unwrap() {
                Err("notify backend down".into())
            } else {
                Ok(())
            }
        }
    }

    fn view(seq: u64, app: &str, summary: &str) -> ApprovalView {
        ApprovalView {
            id: format!("ap-{seq}-abcdef"),
            seq,
            session: "s-1".into(),
            app: app.into(),
            summary: summary.into(),
            why: "the policy asks".into(),
            state: ApprovalState::Pending,
            requested_ms: 0,
            expires_ms: 120_000,
            decided_by: None,
        }
    }

    fn notified_hub() -> (Mutex<Hub<FakePlatform>>, String, String) {
        let policy = Policy::deny(vec![]).with_ask(AskRules { apps: vec!["Mail".into()], ..Default::default() });
        let mut h = Hub::new(
            Engine::new(FakePlatform::new("Mail"), policy),
            Box::new(ManualClock::new(1_000)),
            Box::new(MemoryLog::new()),
        );
        let who = h.attach_approver("notify").unwrap();
        let sid = h.open_session("agent", Policy::deny(vec![])).unwrap();
        h.lease(&sid, "Mail", Some(60_000)).unwrap();
        (Mutex::new(h), who, sid)
    }

    fn park(h: &Mutex<Hub<FakePlatform>>, sid: &str, text: &str) -> String {
        let mut g = h.lock().unwrap();
        assert_eq!(g.act(sid, "Mail", &Action::AppendText(ElementId("0.1".into()), text.into())).unwrap_err(), deskhand_core::ErrorCode::ApprovalRequired);
        g.take_approval_notice().unwrap().id
    }

    #[test]
    fn notification_escapes_controls_bidi_markup_and_caps_untrusted_text() {
        let hostile_app = format!("-Mail\n\u{202e}<script>{}", "A".repeat(200));
        let hostile_summary = format!("press \"Send\"\r\n\u{0}\u{1b}[2J\u{202e}\u{200b}\u{2066}<img src=x>&{}", "Z".repeat(500));
        let n = format_notification(&view(7, &hostile_app, &hostile_summary), 20_000);
        // Title & body strictly capped, single-line, zero controls or bidi chars
        assert!(n.title.chars().count() <= MAX_TITLE_CHARS, "{}", n.title.len());
        assert!(n.subtitle.chars().count() <= MAX_SUBTITLE_CHARS, "{}", n.subtitle.len());
        assert!(n.body.chars().count() <= MAX_BODY_CHARS, "{}", n.body.len());
        assert!(n.body.contains("deskhand approvals approve ap-7-abcdef"), "id must never be truncated: {}", n.body);
        assert!(n.subtitle.contains("lapses in 100 s"), "{}", n.subtitle);
        for field in [&n.title, &n.subtitle, &n.body] {
            assert!(!field.chars().any(|c| c.is_control()), "{field:?}");
            for bad in ['\u{202e}', '\u{200b}', '\u{2066}', '\n', '\r', '\t'] {
                assert!(!field.contains(bad), "leaked U+{:04X} in {field:?}", bad as u32);
            }
        }
        // Markup escaping for notify-send / toast XML
        let escaped = escape_markup("<b attr=\"x\">a & 'b'</b>");
        assert_eq!(escaped, "&lt;b attr=&quot;x&quot;&gt;a &amp; &apos;b&apos;&lt;/b&gt;");
        // macOS osascript uses argv after `--` (never splices untrusted text into script code)
        let osa = osascript_args(&n);
        let dash = osa.iter().position(|a| a == "--").expect("must separate argv with --");
        assert_eq!(&osa[dash + 1..], &[n.title.clone(), n.body.clone(), n.subtitle.clone()]);
        assert!(!osa[..dash].join(" ").contains("Send") && !osa[..dash].join(" ").contains("script"));
        // Linux notify-send uses `--` and escapes markup
        let ns = notify_send_args(&n);
        let dash = ns.iter().position(|a| a == "--").expect("must separate argv with --");
        assert_eq!(ns[dash + 1], escape_markup(&n.title));
        assert_eq!(ns[dash + 2], escape_markup(&n.body));
        assert!(!ns[dash + 2].contains("<img"));
        // Windows toast script reads from env vars, never interpolated text
        let ps = windows_toast_script();
        assert!(ps.contains("$env:DESKHAND_NOTIFY_TITLE") && ps.contains("$env:DESKHAND_NOTIFY_BODY") && ps.contains(".InnerText"));
    }

    #[test]
    fn a_notification_never_shows_typed_text_titles_or_paths_only_the_kind_and_counts() {
        // the real summary of a parked append, as the hub writes it
        let (h, who, sid) = notified_hub();
        park(&h, &sid, "wire 4000 to acct 991 pin 1234");
        let fake = FakeNotifier::default();
        let (mut since, mut failures) = (None, 0);
        assert_eq!(step(&h, &who, &fake, &mut since, &mut failures, &|| 1_000), 1);
        let n = fake.sent.lock().unwrap()[0].clone();
        for secret in ["wire", "acct", "991", "pin", "1234"] {
            assert!(!n.body.contains(secret), "{secret} leaked: {}", n.body);
        }
        assert!(n.body.starts_with("append 30 characters (\"…\")"), "{}", n.body);
        assert!(n.body.contains("in Mail"), "{}", n.body);

        let file = format!("open {} with the default app, in the background", deskhand_core::resource::describe_for_person("/Users/x/My Taxes 2026.pdf"));
        let mail = format!("open {} with the default app", deskhand_core::resource::describe_for_person("mailto:ann smith@b.test"));
        let cases = [
            // quoted text, with an escaped quote inside, and an element title
            (r#"append 12 characters ("my \"pass\" 99") to [0.1] AXTextArea "Body" in Mail"#,
             r#"append 12 characters ("…") to [0.1] AXTextArea "…" in Mail"#),
            // the clipboard
            (r#"replace the clipboard with 6 characters ("s3cr3t")"#, r#"replace the clipboard with 6 characters ("…")"#),
            // a path or mail address as the hub writes it (always quoted, so spaces cannot split it)
            (file.as_str(),
             r#"open the file "…" with the default app, in the background"#),
            (mail.as_str(),
             r#"open a mail link to "…" with the default app"#),
            // bare paths and mail addresses, should one ever come unquoted
            ("open the file /Users/x/taxes-2026.pdf with the default app, in the background",
             "open the file … with the default app, in the background"),
            ("open a mail link to bob@example.com with the default app", "open a mail link to … with the default app"),
            // a long title cut by head_quoted
            (r#"press [0.4] AXButton "Pay now to"… (300 characters in all, the first 100 shown) in Bank"#,
             r#"press [0.4] AXButton "…"… (300 characters in all, the first 100 shown) in Bank"#),
            // a page host and a tab title
            (r#"take over browser tab 3 in Chrome: "Statement" on bank.example.com"#,
             r#"take over browser tab 3 in Chrome: "…" on …"#),
            // an unclosed quote hides everything after it
            (r#"type 5 characters ("abc def ghi"#, r#"type 5 characters ("…""#),
            // a bare address with dots is not a number
            ("open a page on 10.0.0.7 in Safari", "open a page on … in Safari"),
            // a page's host, quoted by the hub, a one-word intranet name included
            (r#"take over browser tab 3 in Chrome: "Payroll" on "intranet""#, r#"take over browser tab 3 in Chrome: "…" on "…""#),
            (r#"choose the file "C:\\x" in the open dialog of Chrome (the dialog belongs to a page on "bank")"#,
             r#"choose the file "…" in the open dialog of Chrome (the dialog belongs to a page on "…")"#),
            // a pointer place keeps its numbers
            ("1 left click on the point (120, 45) in Maps", "1 left click on the point (120, 45) in Maps"),
        ];
        for (raw, want) in cases {
            assert_eq!(redact_summary(raw), want, "{raw}");
        }
        // a path of every kind as the hub writes it, Windows ones included: nothing of it reaches the notification
        for path in [r"C:\Users\Ann\My Taxes", r"D:\x", r"\\fileserver\finance\Payroll Q3", r"C:\Users\Ann\Bank Statements", "~/Private Notes/Diary"] {
            let summary = format!("open {} with the default app, in the background", deskhand_core::resource::describe_for_person(path));
            let n = format_notification(&view(4, "Explorer", &summary), 0);
            assert!(n.body.starts_with(r#"open the file "…" with the default app, in the background"#), "{path}: {}", n.body);
            for word in ["Users", "Ann", "Taxes", "fileserver", "finance", "Payroll", "Bank", "Statements", "Private", "Diary", "x "] {
                assert!(!n.body.contains(word), "{path}: {word} leaked: {}", n.body);
            }
        }
        let n = format_notification(&view(3, "Finder", "open the file /Users/x/secret.txt with the default app"), 0);
        assert!(!n.body.contains("secret") && !n.body.contains("/Users"), "{}", n.body);
        assert!(n.body.ends_with("deskhand approvals approve ap-3-abcdef"), "{}", n.body);
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_notification_backend_is_stopped_at_the_timeout() {
        // mutation check: wait without a deadline (`child.wait()`) and this test hangs for the full 30 s sleep
        let t0 = std::time::Instant::now();
        let e = run_bounded(std::process::Command::new("sleep").arg("30"), "sleep", Duration::from_millis(300)).unwrap_err();
        assert!(e.contains("did not finish") && e.contains("stopped"), "{e}");
        assert!(t0.elapsed() < Duration::from_secs(5), "stopped at the timeout, not when it ended: {:?}", t0.elapsed());
        // a quick success and a failure that says why
        run_bounded(&mut std::process::Command::new("true"), "true", Duration::from_secs(5)).unwrap();
        let e = run_bounded(std::process::Command::new("sh").args(["-c", "echo nope >&2; exit 3"]), "sh", Duration::from_secs(5)).unwrap_err();
        assert!(e.contains("sh failed: nope"), "{e}");
    }

    #[test]
    fn step_sends_each_new_request_once_and_leaves_socket_decisions_open() {
        let (h, who, sid) = notified_hub();
        let id = park(&h, &sid, "hello");
        let fake = FakeNotifier::default();
        let (mut since, mut failures) = (None, 0);
        assert_eq!(step(&h, &who, &fake, &mut since, &mut failures, &|| 1_000), 1);
        assert_eq!(step(&h, &who, &fake, &mut since, &mut failures, &|| 1_000), 0);
        assert_eq!(fake.sent.lock().unwrap().len(), 1);
        assert_eq!(fake.sent.lock().unwrap()[0].approval_id, id);
        // Socket decisions still work (notify alone cannot approve)
        let mut g = h.lock().unwrap();
        assert!(!g.prompt_only());
        let cli = g.attach_approver("cli").unwrap();
        assert_eq!(g.approvals_decide(&cli, &id, true).unwrap().state, ApprovalState::Approved);
    }

    #[test]
    fn repeated_notification_failures_detach_the_notifier_so_ask_fails_closed() {
        let (h, who, sid) = notified_hub();
        let fake = FakeNotifier::default();
        *fake.fail.lock().unwrap() = true;
        let (mut since, mut failures) = (None, 0);
        for i in 0..MAX_FAILURES {
            park(&h, &sid, &format!("m{i}"));
            step(&h, &who, &fake, &mut since, &mut failures, &|| 1_000);
        }
        assert_eq!(h.lock().unwrap().approver_count(), 0);
        assert_eq!(
            h.lock().unwrap().act(&sid, "Mail", &Action::AppendText(ElementId("0.1".into()), "z".into())).unwrap_err(),
            deskhand_core::ErrorCode::ApprovalDenied
        );
    }

    #[test]
    fn expired_requests_are_skipped_without_notifying() {
        let (h, who, sid) = notified_hub();
        park(&h, &sid, "old");
        let fake = FakeNotifier::default();
        let (mut since, mut failures) = (None, 0);
        assert_eq!(step(&h, &who, &fake, &mut since, &mut failures, &|| u64::MAX / 2), 0);
        assert!(fake.sent.lock().unwrap().is_empty());
    }
}
