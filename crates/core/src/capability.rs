//! Requests that are not an action on one element and answer with text or a picture instead of an
//! `Outcome`: the clipboard and window screenshots. One call (`Api::capability`) carries them all, so a
//! new kind of request does not need a new method on every layer.
use crate::snippet;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Capability {
    ClipboardRead,
    /// The attached displays: each one's index, size and position in the points clicks use, and which is the main one (macOS). It is a
    /// read of the machine, not of any app: no app's content is in it, and nothing is captured.
    ListDisplays,
    ClipboardWrite { text: String },
    /// The main window of `app`, captured on its own (what is in front of it, or behind it, is not in the
    /// picture), scaled so its longer side is at most `max_side` pixels.
    Screenshot { app: String, max_side: Option<u32> },
    /// One rectangle of the main window of `app` (see `zoom`), cut from a picture of the window taken at its own
    /// resolution and shrunk only if its longer side passes `max_side` pixels. `x`, `y`, `w`, `h` are in window
    /// points, from the window's top-left corner. A read of the app, exactly like a screenshot.
    Zoom { app: String, x: f64, y: f64, w: f64, h: f64, max_side: Option<u32> },
    /// The text in the main window of `app`, read from its picture (see `ocr`): each piece with where it is.
    /// A read of the app, like a screenshot (it shows whatever is in the window); the policy applies, the
    /// answer counts against the read budget and as reading the app for the taint guard.
    Ocr { app: String },
    /// The items of one menu of `app`, read on its own: `path` is the titles that lead to it (`["File"]`,
    /// `["File", "Export As"]`; none is the menu bar's own items). Only the menus on the path are read,
    /// each once, never the whole bar. A read, so it needs no lease; the policy for `app` applies.
    MenuList { app: String, #[serde(default)] path: Vec<String> },
    // ---- wave3/windows ----
    /// The windows of `app` (see `window`). A read: no lease, the policy for `app` applies, and the titles
    /// count as text read from the app.
    Windows { app: String },
    // ---- end wave3/windows ----
    // ---- wave2/browser: tabs, navigation and the visible page of a browser (see `browser.rs`) ----
    Browser { app: String, op: crate::BrowserOp },
    // ---- end wave2/browser ----
    /// Hand a web address, a mail link or an existing file or folder to the system's opener (see `resource`): in `app` (an installed
    /// app by name, which the app policy judges) or in the default app, in the background unless `activate`. Changes what is open
    /// on the machine, so it is an action: the stop, the taint gate, the budget and the `ask` rules (`open_resource`, and sites
    /// for an address) apply. Opening a program with the default app is refused.
    OpenResource { resource: String, app: Option<String>, activate: bool },
    /// List the native Open panels that belong to `app` (macOS; see `picker`): each with a short-lived id for `FilePickerChoose`.
    /// A read of that app.
    FilePickerState { app: String, window: Option<u32> },
    /// Choose `path` in the Open panel `picker_id` of `app`, or cancel it when `path` is `None`. Hands a local file to an app, so it is
    /// an action: the path must pass the platform's file policy (`Platform::judge_file`: none by default), and the stop, the app policy,
    /// the taint gate, the budget and the `ask` rules apply. It never presses a page's own submit control.
    FilePickerChoose { app: String, picker_id: String, path: Option<String>, timeout_ms: u64 },
}

impl Capability {
    /// The app a request is about, for the policy; the clipboard belongs to no app.
    pub fn app(&self) -> Option<&str> {
        match self { Capability::Screenshot { app, .. } | Capability::Zoom { app, .. } | Capability::Ocr { app } | Capability::MenuList { app, .. } | Capability::Browser { app, .. } | Capability::Windows { app } | Capability::FilePickerState { app, .. } | Capability::FilePickerChoose { app, .. } => Some(app), Capability::OpenResource { app, .. } => app.as_deref(), _ => None }
    }

    /// A line for the audit log. Never the text itself.
    pub fn describe(&self) -> String {
        match self {
            Capability::ClipboardRead => "clipboard_read".into(),
            Capability::ListDisplays => "list_displays".into(),
            Capability::ClipboardWrite { text } => format!("clipboard_write ({} chars)", text.chars().count()),
            Capability::Screenshot { max_side, .. } => format!("screenshot (max side {})", max_side.map_or("default".to_string(), |m| m.to_string())),
            Capability::Zoom { x, y, w, h, .. } => format!("zoom ({},{} {}x{})", pt(*x), pt(*y), pt(*w), pt(*h)),
            Capability::Ocr { .. } => "ocr".into(),
            Capability::Browser { op, .. } => format!("browser {}", op.describe()),
            Capability::Windows { .. } => "list_windows".into(), // wave3/windows
            Capability::OpenResource { resource, app, activate } => format!("open_resource {}{}{}", crate::resource::describe_raw(resource), app.as_deref().map_or(String::new(), |a| format!(" in {}", snippet(a, 60))), if *activate { " (activate)" } else { "" }),
            Capability::FilePickerState { window, .. } => format!("file_picker_state{}", window.map_or(String::new(), |w| format!(" (window {w})"))),
            Capability::FilePickerChoose { path, .. } => format!("file_picker_choose {}", path.as_deref().map_or("(cancel)".to_string(), crate::browser::file_name_for_log)),
            Capability::MenuList { path, .. } => format!("menu_list {}", if path.is_empty() { "(menu bar)".to_string() } else { crate::menu::join(&path.iter().map(|t| snippet(t, 60)).collect::<Vec<_>>()) }),
        }
    }
}

/// A number of points for the audit line: whole, bounded, and never longer than it should be (a request with
/// nonsense numbers is written down before anything has judged it).
fn pt(v: f64) -> String { if v.is_finite() { format!("{:.0}", v.clamp(-1.0e9, 1.0e9)) } else { "?".into() } }

/// A picture of a window, with what is needed to turn a position in it back into a screen position:
/// `origin` is the window's top-left corner and `width_pt`/`height_pt` its size in screen points (the unit
/// accessibility positions use); `scale` is picture pixels per point (after any shrinking).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Image {
    pub width_px: u32,
    pub height_px: u32,
    pub origin_x: f64,
    pub origin_y: f64,
    pub width_pt: f64,
    pub height_pt: f64,
    pub scale: f64,
    pub title: String,
    /// PNG, base64.
    pub png_b64: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CapResult {
    Text { text: String },
    Done { summary: String, verified: bool },
    Image(Image),
    /// The texts read from a window picture, as a tree: the region (the window) with one `AXPixelText` per
    /// text, ids `o0`, `o1`, ... in reading order (see `Capability::Ocr`).
    Pixels { tree: crate::Node },
    /// A menu's items (see `Capability::MenuList`), with the canonical titles of the path that was read.
    Menu { path: Vec<String>, items: Vec<crate::MenuItem> },
    // ---- wave3/windows ----
    /// An app's windows (see `Capability::Windows`).
    Windows { windows: Vec<crate::WindowInfo> },
    // ---- end wave3/windows ----
    // ---- wave2/browser ----
    /// The tabs of a browser (see `BrowserOp::Tabs`).
    Tabs { tabs: Vec<crate::TabInfo> },
    /// One tab, after opening, selecting or navigating it.
    Tab(crate::TabInfo),
    /// The fields of the current tab's page (see `BrowserOp::FormSnapshot`). `truncated`: the page has more than
    /// were listed. `frames`: embedded frames that are not entered. `entered`: the nodes (as `read_tree` gives them) of the
    /// frames that are: the fields below one are that frame's. `challenges`: detected CAPTCHA / bot-wall markers.
    Form {
        title: String,
        url: String,
        fields: Vec<crate::FormField>,
        truncated: bool,
        frames: u32,
        entered: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        challenges: Vec<crate::ChallengeInfo>,
    },
    /// The words on a page on which a CAPTCHA or bot-wall was detected (see `BrowserOp::ReadText`): `head` is the header,
    /// `body` the page's words, and the challenges are shown between them with their nodes named as the session names them.
    /// A page with no challenge comes back as `Text`.
    PageText { head: String, challenges: Vec<crate::ChallengeInfo>, body: String },
    /// The page's frames (see `BrowserOp::Frames`); `more`: the page has more than were listed. `page` is where the page itself is
    /// (origin and path, never a query), as the extension reports it, judged by the policy.
    Frames { page: String, frames: Vec<crate::FrameInfo>, more: bool },
    /// How a request for credentials ended (see `BrowserOp::RequestCredentials`). `origin`: the site the person was shown. When
    /// `filled`: `filled` are the ids that took what was typed, `empty` those the person left blank (left as they were), `gone` those that
    /// were no longer what they were shown, `rejected` those the page wiped or rewrote at once. Never a value.
    Credentials { ticket: String, origin: String, outcome: crate::CredentialOutcome, filled: Vec<String>, empty: Vec<String>, gone: Vec<String>, rejected: Vec<String> },
    /// The control under a point of the current tab's page (see `BrowserOp::ElementAt`): its id as `read_tree` gives it.
    Element { id: String, role: String, title: Option<String> },
    /// The debugger switch and the open dialog (see `BrowserOp::PageState`).
    PageState { debugger: bool, dialog: Option<crate::DialogInfo> },
    /// What went wrong in the page (see `BrowserOp::PageErrors`): the entries, oldest first, and how many older ones were dropped.
    PageErrors { entries: Vec<crate::PageErrorEntry>, dropped: u32 },
    // ---- end wave2/browser ----
}

/// Who may use the clipboard through this engine. Off unless the person who started it says otherwise,
/// because the clipboard holds whatever was last copied, from any app, passwords included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipboardMode {
    #[default]
    Off,
    Read,
    Write,
    ReadWrite,
}

impl ClipboardMode {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "off" => Self::Off,
            "read" => Self::Read,
            "write" => Self::Write,
            "both" | "read,write" | "readwrite" => Self::ReadWrite,
            _ => return None,
        })
    }
    pub fn can_read(self) -> bool { matches!(self, Self::Read | Self::ReadWrite) }
    pub fn can_write(self) -> bool { matches!(self, Self::Write | Self::ReadWrite) }
}

/// Standard base64 (RFC 4648, with padding).
pub fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_rfc_vectors() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(i.as_bytes()), o, "{i:?}");
        }
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
        assert_eq!(base64(&[0, 0, 0, 0]), "AAAAAA==");
    }

    #[test]
    fn clipboard_modes() {
        assert!(!ClipboardMode::default().can_read() && !ClipboardMode::default().can_write());
        assert!(ClipboardMode::Read.can_read() && !ClipboardMode::Read.can_write());
        assert!(!ClipboardMode::Write.can_read() && ClipboardMode::Write.can_write());
        assert!(ClipboardMode::ReadWrite.can_read() && ClipboardMode::ReadWrite.can_write());
        assert_eq!(ClipboardMode::parse("both"), Some(ClipboardMode::ReadWrite));
        assert_eq!(ClipboardMode::parse("sometimes"), None);
    }

    #[test]
    fn the_audit_line_never_holds_the_text() {
        let c = Capability::ClipboardWrite { text: "hunter2".into() };
        assert!(!c.describe().contains("hunter2") && c.describe().contains("7 chars"));
        assert_eq!(Capability::Screenshot { app: "A".into(), max_side: None }.app(), Some("A"));
        assert_eq!(Capability::ClipboardRead.app(), None);
        // an OCR line names the app and nothing it read
        let o = Capability::Ocr { app: "TextEdit".into() };
        assert_eq!((o.describe().as_str(), o.app()), ("ocr", Some("TextEdit")));
        assert_eq!(serde_json::to_string(&o).unwrap(), r#"{"type":"ocr","app":"TextEdit"}"#);
    }

    #[test]
    fn wire_shape_is_stable() {
        let j = serde_json::to_string(&Capability::Screenshot { app: "TextEdit".into(), max_side: Some(800) }).unwrap();
        assert_eq!(j, r#"{"type":"screenshot","app":"TextEdit","max_side":800}"#);
        assert_eq!(serde_json::from_str::<Capability>(r#"{"type":"clipboard_read"}"#).unwrap(), Capability::ClipboardRead);
        let j = serde_json::to_string(&Capability::MenuList { app: "TextEdit".into(), path: vec!["File".into()] }).unwrap();
        assert_eq!(j, r#"{"type":"menu_list","app":"TextEdit","path":["File"]}"#);
        assert_eq!(serde_json::from_str::<Capability>(r#"{"type":"menu_list","app":"A"}"#).unwrap(), Capability::MenuList { app: "A".into(), path: vec![] }, "no path is the menu bar");
        let r = CapResult::Menu { path: vec!["File".into()], items: vec![crate::MenuItem::new("Save").with_shortcut("cmd+s")] };
        assert_eq!(serde_json::to_string(&r).unwrap(), r#"{"type":"menu","path":["File"],"items":[{"title":"Save","enabled":true,"shortcut":"cmd+s"}]}"#);
        assert_eq!(serde_json::from_str::<CapResult>(&serde_json::to_string(&r).unwrap()).unwrap(), r);
        assert_eq!(Capability::MenuList { app: "A".into(), path: vec![] }.app(), Some("A"));
        assert_eq!(Capability::MenuList { app: "A".into(), path: vec!["File".into(), "Open Recent".into()] }.describe(), "menu_list File > Open Recent");
    }

    // ---- wave2/browser ----
    #[test]
    fn browser_requests_have_a_stable_wire_shape_and_an_audit_line_without_addresses_paths() {
        use crate::{BrowserOp, TabInfo, TabOwner};
        let c = Capability::Browser { app: "Chrome".into(), op: BrowserOp::OpenTab { url: "https://a.test/x?token=1".into() } };
        let j = serde_json::to_string(&c).unwrap();
        assert_eq!(j, r#"{"type":"browser","app":"Chrome","op":{"op":"open_tab","url":"https://a.test/x?token=1"}}"#);
        assert_eq!(serde_json::from_str::<Capability>(&j).unwrap(), c);
        assert_eq!(c.app(), Some("Chrome"));
        assert_eq!(c.describe(), "browser open_tab https://a.test");
        let r = CapResult::Tabs { tabs: vec![TabInfo { id: 1, title: Some("T".into()), url: Some("https://a.test/".into()), active: true, owner: Some(TabOwner::Adopted), loading: false, current: false }] };
        assert_eq!(serde_json::to_string(&r).unwrap(), r#"{"type":"tabs","tabs":[{"id":1,"title":"T","url":"https://a.test/","active":true,"owner":"adopted"}]}"#);
        assert_eq!(serde_json::from_str::<CapResult>(&serde_json::to_string(&r).unwrap()).unwrap(), r);
        let one = CapResult::Tab(TabInfo { id: 2, title: None, url: None, active: false, owner: None, loading: true, current: false });
        assert_eq!(serde_json::from_str::<CapResult>(&serde_json::to_string(&one).unwrap()).unwrap(), one);
        // Form without `challenges` (older daemon) still parses; empty challenges is omitted on the wire
        let old_form = r#"{"type":"form","title":"T","url":"https://a.test/","fields":[],"truncated":false,"frames":0,"entered":[]}"#;
        let parsed = serde_json::from_str::<CapResult>(old_form).unwrap();
        assert!(matches!(parsed, CapResult::Form { ref challenges, .. } if challenges.is_empty()));
        assert!(!serde_json::to_string(&parsed).unwrap().contains("challenges"));
        let with_ch = CapResult::Form {
            title: "T".into(), url: "https://a.test/".into(), fields: vec![], truncated: false, frames: 0, entered: vec![],
            challenges: vec![crate::ChallengeInfo { kind: crate::ChallengeKind::RecaptchaV3, visibility: crate::ChallengeVisibility::Loaded, confidence: crate::ChallengeConfidence::High, id: Some("0.1".into()), frame: None, at_submit: true }],
        };
        let encoded = serde_json::to_string(&with_ch).unwrap();
        assert!(encoded.contains("\"challenges\":[{"));
        assert_eq!(serde_json::from_str::<CapResult>(&encoded).unwrap(), with_ch);
    }
}
