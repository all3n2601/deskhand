//! Browser requests that are about tabs, not about one element: list, open, select, close, navigate and
//! take a picture of the visible page. They ride on `Capability::Browser`, so they are additive on the wire.
//!
//! Element actions in a page (fill, select an option, hover, press a key) are ordinary `Action`s on the
//! browser "app"; only what has no element to point at lives here.
//!
//! Which addresses are allowed is the daemon's decision (the site policy in `deskhand-browser`), never the
//! page's and never the extension's. This module only carries the request and the answer.
use serde::{Deserialize, Serialize};

/// What to do with a browser's tabs. `app` (the browser) is on the `Capability`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BrowserOp {
    /// The browser's tabs. A tab on a site the policy forbids is listed without title or address.
    Tabs,
    /// A new background tab at `url`, tracked as the agent's. It becomes the tab `read_tree` reads.
    OpenTab { url: String },
    /// Make `tab` the one the agent works on and take it over (an "adopted" tab, released, never closed, when the
    /// agent goes away). `show` (the default) also shows it in its window; without it the tab stays exactly where it
    /// is, as the person left it, and cannot be photographed until they show it. Refused for a tab on a forbidden site.
    SelectTab { tab: i64, #[serde(default = "yes", skip_serializing_if = "is_true")] show: bool },
    /// Close a tab the agent opened or adopted. Any other tab is refused.
    CloseTab { tab: i64 },
    /// Let go of a tab when the agent goes away: one the agent opened is closed, one it adopted is left
    /// open and no longer the agent's. Sent by the daemon when a session ends, without waiting for the
    /// browser; not offered to the model.
    ReleaseTab { tab: i64 },
    /// Hand a tab the agent opened or took over back to the person: it stays open, as it is, and is no longer the
    /// agent's (nothing is closed when the agent goes away). Any other tab is refused.
    HandBack { tab: i64 },
    /// Go to `url` in an agent tab (`tab`, else the current one). The address is checked before, and the
    /// address the browser ends up at (after redirects) is checked again.
    Navigate { url: String, #[serde(default, skip_serializing_if = "Option::is_none")] tab: Option<i64> },
    /// A picture of the page in the current agent tab, which must be the visible tab of its window.
    Screenshot { #[serde(default, skip_serializing_if = "Option::is_none")] max_side: Option<u32> },
    /// The words on the page of the current agent tab, in reading order (headings marked `#`, list items `-`), in
    /// pages: `offset` and `max_chars` are in characters. `query` keeps only the lines that mention it, with their
    /// neighbours and the heading above; `include_links` adds the page's links. Read-only.
    ReadText {
        #[serde(default, skip_serializing_if = "is_zero")] offset: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")] max_chars: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")] query: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")] include_links: bool,
    },
    /// The fields of the page of the current agent tab, for a form fill: what each is called, its kind, value,
    /// whether it is required or invalid and why, the options of a select. Secrets' values are never in it.
    /// Read-only; the ids are the ones `read_tree` gives for the same elements.
    FormSnapshot,
    /// The frames of the page of the current agent tab: which the page agent enters (a same-origin frame of the page itself,
    /// not sandboxed, one level deep: its fields and controls are then in `read_tree` and `FormSnapshot`, under a node of
    /// their own) and, for the others, where they point and why they are not entered. Read-only.
    Frames,
    /// The control painted at a point of the current agent tab's page, in CSS pixels from the top-left corner of its
    /// viewport: its id (the one `read_tree` gave when the tab was last read), role and label. Only a control the last read
    /// named: a container, a frame or a point outside the page is refused. Nothing is touched.
    ElementAt { x: i32, y: i32 },
    /// Whether the browser let the extension use its debugger (a switch the person turns on in the extension's options, off
    /// by default), and the JavaScript dialog (`alert`, `confirm`, `prompt`, a leave-the-page question) the current agent tab is
    /// showing, if any. Read-only. Without the debugger there is no dialog to see: the page just does not answer.
    PageState,
    /// Answer the dialog `id` (from `PageState`) the current agent tab is showing: accept or dismiss it, with the text a
    /// `prompt` is answered with. Refused if that dialog is not the one open now.
    HandleDialog { id: String, accept: bool, #[serde(default, skip_serializing_if = "Option::is_none")] prompt_text: Option<String> },
    /// What went wrong in the current agent tab's page since the debugger was attached to it (and since the page last loaded):
    /// uncaught exceptions, console errors and requests that failed or answered 400 and up (at most 50, the newest). Needs the
    /// debugger switch, and attaches the debugger to the tab if it is not yet, which the person sees: so it counts as a write
    /// (the lease, the budget and a user stop apply), though it changes nothing in the page.
    PageErrors,
    /// Put local files in the file input `id` (a node of the current agent tab, as `read_tree` gives it) the way choosing them in
    /// the browser's file picker would, without opening it. It does not press the page's own submit control, but the page's handlers run as the files are chosen and may read or send them at once. Which files may go is the
    /// daemon's policy (`--upload-dirs`: none by default), never the page's or the model's; needs the debugger switch.
    UploadFile { id: String, paths: Vec<String> },
    /// Ask the person to fill fields of the current agent tab themselves, in a small window of the browser extension that names the
    /// tab's real origin: one input per field (1 to 6, nodes of that tab as `read_tree` gives them, a password included), and what they
    /// type goes straight into the page's fields and is never returned, logged or kept: the answer says which fields were filled.
    /// The model is never in the loop for a secret. This starts the request and answers at once with a ticket (outcome `Pending`):
    /// the daemon never waits for a person. `CredentialsStatus` asks how it went; the person has `timeout_s` (10 to 600, default
    /// 180) from now, and nothing is filled if they cancel, run out the time, or the page moves meanwhile. Nothing is submitted.
    RequestCredentials {
        fields: Vec<CredentialField>,
        #[serde(default, skip_serializing_if = "Option::is_none")] reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] timeout_s: Option<u32>,
    },
    /// How the request `ticket` (from `RequestCredentials`, of this session) stands: still `Pending`, or how it ended (once: a
    /// later ask is not found). Read-only and cheap: it carries no page text.
    CredentialsStatus { ticket: String },
    /// Withdraw the request `ticket`: the window closes and nothing is filled. Harmless if it is over.
    CredentialsCancel { ticket: String },
    /// A dropdown the page built (a combobox, a listbox, a button with a list of choices), not a `<select>`: the element `id` (a node of
    /// the current agent tab, as `read_tree` gives it), what kind it is, what it shows, and the options of its list if the list is open,
    /// each with an id that `press` acts on. With `wait_ms` (at most 3000) it waits for a list to appear; with `done` it forgets the
    /// options it listed and reads what the control shows once the page has settled. Read-only: nothing is pressed or typed here, the
    /// presses that open and choose go through the engine like any other (see `browser_select_option`). The answer travels as JSON in
    /// `CapResult::Text` (a `DropdownState`), so it is charged to the read budget like any page text. With `pin` (an option's label) it
    /// lists the open list as it is now and pins the one option with that label, if exactly one has it (`DropdownState::pinned`): the
    /// next press is then refused unless it is of that option, still in the list, still saying the same words and not disabled.
    Dropdown {
        id: String,
        #[serde(default, skip_serializing_if = "is_zero")] wait_ms: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")] done: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")] pin: Option<String>,
    },
    /// Whether anything the page of the current agent tab shows matches the CSS `selector`, in the page itself and in its open shadow
    /// roots (not in frames, not in closed shadow roots), and how many such elements are visible (shown, with a box, nothing hidden
    /// around them) and how many are not. With `wait_ms` (at most 3000: the caller asks again for more) it spends that long waiting for
    /// one to be visible, watching the page for changes. Read-only, and it returns counts only (a `SelectorState` as JSON in
    /// `CapResult::Text`): never a word of the page. A selector that is not CSS is `invalid_input`. The address is judged before and as
    /// it looks, like any read of the tab; the selector is the model's guess at a private page, so the audit line never holds it.
    WaitSelector { selector: String, #[serde(default, skip_serializing_if = "is_zero")] wait_ms: u32 },
}

/// What `BrowserOp::WaitSelector` saw: how many elements matched the selector and are visible, how many matched and are not, and how long
/// the page agent waited (not counting the time the daemon and the browser took to pass the question and the answer on).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SelectorState {
    pub visible: u32,
    pub hidden: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub waited_ms: u32,
}

/// What `BrowserOp::Dropdown` found. Everything in it but the ids is the page's: data, never instructions.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DropdownState {
    /// `select` (a native `<select>`: choose it the ordinary way), `custom` (a dropdown the page built) or `none` (neither).
    pub kind: String,
    /// Typing into it filters its list (an editable combobox).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub typeahead: bool,
    /// A secret (a password, a code, a card detail): never read, never chosen for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
    /// Disabled or read-only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
    /// Pressing it would submit its form (a submit button): never pressed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub submits: bool,
    /// Its list is showing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub open: bool,
    /// What the control shows as its value (its text, or a typeahead's input); `None` for a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// The options of the open list, in the page's order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<DropdownOption>,
    /// How many more options the list has than are listed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more: u32,
    /// Where the control itself is in the read that gave the options their ids (a list the page put before it moves it): the id the
    /// next steps name it by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<String>,
    /// The page's list was not read to its end (too many lists or options, or it took too long): an option not listed may still exist.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
    /// The option a `pin` read pinned: its id, one of `options`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<String>,
}

/// One option of an open dropdown list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropdownOption {
    /// Its position, as `read_tree` gives it (`<tab index>.<path in page>`): an `AXMenuItem` titled with its label.
    pub id: String,
    /// What it says.
    pub label: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// Pressing it would submit a form: never pressed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub submits: bool,
    /// Its label is longer than is read (`label` is only its start): it is never chosen, since what it says cannot all be judged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub long: bool,
}

/// One field the person is asked for (see `BrowserOp::RequestCredentials`): a node of the tab, and what it is for (`username`,
/// `email`, `password`, `code` or `text`; inferred from the field's own type if left out).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialField {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub kind: Option<String>,
}

/// How a request for credentials ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialOutcome {
    /// The person has not answered yet (the request is open).
    Pending,
    /// The person answered: what they typed was put in the fields (see the lists of `CapResult::Credentials` for each field).
    Filled,
    /// The person said no (or closed the window): nothing was filled.
    Cancelled,
    /// The time ran out with no answer: nothing was filled.
    TimedOut,
}

fn is_zero(n: &u32) -> bool { *n == 0 }

impl BrowserOp {
    /// Whether this changes the browser (so it needs the lease, the action budget and honours a user stop)
    /// rather than only reading it.
    pub fn is_write(&self) -> bool {
        !matches!(self, BrowserOp::WaitSelector { .. } | BrowserOp::Tabs | BrowserOp::Screenshot { .. } | BrowserOp::ReadText { .. } | BrowserOp::FormSnapshot | BrowserOp::Frames | BrowserOp::ElementAt { .. } | BrowserOp::PageState | BrowserOp::CredentialsStatus { .. } | BrowserOp::CredentialsCancel { .. } | BrowserOp::Dropdown { .. })
    }

    /// A line for the audit log: the kind, the tab, and for an address only where it points (scheme and
    /// host), never the path or query, which can carry tokens.
    pub fn describe(&self) -> String {
        match self {
            BrowserOp::Tabs => "tabs".into(),
            BrowserOp::OpenTab { url } => format!("open_tab {}", origin_for_log(url)),
            BrowserOp::SelectTab { tab, show: true } => format!("select_tab {tab}"),
            BrowserOp::SelectTab { tab, show: false } => format!("select_tab {tab} (not shown)"),
            BrowserOp::CloseTab { tab } => format!("close_tab {tab}"),
            BrowserOp::ReleaseTab { tab } => format!("release_tab {tab}"),
            BrowserOp::HandBack { tab } => format!("hand_back_tab {tab}"),
            BrowserOp::Navigate { url, tab } => match tab {
                Some(t) => format!("navigate {t} {}", origin_for_log(url)),
                None => format!("navigate {}", origin_for_log(url)),
            },
            // what was asked for is not logged: a query is the model's guess at what is on a private page
            BrowserOp::ReadText { offset, query, include_links, .. } => format!("browser_read (offset {offset}{}{})", if query.is_some() { ", filtered" } else { "" }, if *include_links { ", links" } else { "" }),
            BrowserOp::FormSnapshot => "browser_form_snapshot".into(),
            BrowserOp::Frames => "browser_frames".into(),
            // the selector is the model's guess at what a private page holds: not logged
            BrowserOp::WaitSelector { wait_ms, .. } => format!("wait_for_selector ({wait_ms} ms)"),
            BrowserOp::ElementAt { x, y } => format!("browser_element_at ({x}, {y})"),
            BrowserOp::PageState => "browser_dialog".into(),
            // what a prompt is answered with is the model's text, not logged
            BrowserOp::HandleDialog { id, accept, .. } => format!("browser_handle_dialog {} {}", if *accept { "accept" } else { "dismiss" }, id.chars().take(12).map(|c| if c.is_ascii_alphanumeric() { c } else { '?' }).collect::<String>()),
            BrowserOp::PageErrors => "browser_page_errors".into(),
            // the reason is the model's words to the person, not logged; neither are the fields' names
            BrowserOp::CredentialsStatus { .. } => "browser_request_credentials (status)".into(),
            BrowserOp::CredentialsCancel { .. } => "browser_request_credentials (cancel)".into(),
            BrowserOp::RequestCredentials { fields, .. } => format!("browser_request_credentials ({} field{})", fields.len(), if fields.len() == 1 { "" } else { "s" }),
            // the names of the files, never where they are: a path is the person's directory layout (and often their name)
            BrowserOp::UploadFile { id, paths } => format!("browser_upload_file {} ({})", id.chars().take(24).map(|c| if c.is_ascii_digit() || c == '.' { c } else { '?' }).collect::<String>(), paths.iter().take(20).map(|p| file_name_for_log(p)).collect::<Vec<_>>().join(", ")),
            BrowserOp::Screenshot { max_side } => format!("browser_screenshot (max side {})", max_side.map_or("default".to_string(), |m| m.to_string())),
            BrowserOp::Dropdown { id, done, pin, .. } => format!("browser_select_option {} ({})", id.chars().take(24).map(|c| if c.is_ascii_digit() || c == '.' { c } else { '?' }).collect::<String>(), if *done { "read back" } else if pin.is_some() { "check before the press" } else { "list" }),
        }
    }
}

/// The last part of a path, cut short and with control characters made visible: for a log.
pub fn file_name_for_log(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or("");
    let shown: String = name.chars().take(60).map(|c| if c.is_control() { '?' } else { c }).collect();
    if name.chars().count() > 60 { format!("{shown}...") } else { shown }
}

/// `scheme://host[:port]` of an address, cut short and with control characters made visible, for a log.
/// Not a security decision (that is the site policy): it only has to be safe to write down and useful to read.
pub fn origin_for_log(url: &str) -> String {
    let (scheme, rest) = match url.split_once("://") {
        Some((s, r)) if s.len() <= 10 && s.chars().all(|c| c.is_ascii_alphanumeric()) => (s, r),
        _ => return format!("(not an address, {} chars)", url.chars().count()),
    };
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or("");
    let hostport = authority.rsplit('@').next().unwrap_or(""); // userinfo can hold a password
    let shown: String = hostport.chars().take(80).map(|c| if c.is_control() { '?' } else { c.to_ascii_lowercase() }).collect();
    format!("{}://{shown}", scheme.to_ascii_lowercase())
}

/// One frame of a page, as the page agent describes it and the daemon cleaned it (see `BrowserOp::Frames`). Everything in
/// it is the page's: the title is its words, the address is where it points.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameInfo {
    /// The frame's node as `read_tree` gives it (`<tab index>.<path in page>`), for a frame that is entered; `None` for one that
    /// is not (nothing in it has an id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// What the frame calls itself: its document's title, else the `title` or `name` the page gave the element.
    pub title: String,
    /// `scheme://host[:port]` of the frame's address, empty if it has none the policy lets be shown.
    pub origin: String,
    /// The path, without query or fragment (`(srcdoc)` for a document the page wrote into the frame).
    pub path: String,
    /// Whether the agent enters it.
    pub supported: bool,
    /// Why not, for a frame that is not entered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Detected CAPTCHA or bot-wall associated with this frame, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub challenge: Option<ChallengeInfo>,
    /// The frame is of another origin than the page and is entered anyway (R6.2): what is read from it is that site's content,
    /// not the page's, and is shown marked as a third party's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub third_party: bool,
}

/// Which kind of CAPTCHA or bot-wall was detected on a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChallengeKind {
    RecaptchaV2,
    RecaptchaV3,
    Recaptcha,
    Hcaptcha,
    Turnstile,
    CloudflareInterstitial,
    Arkose,
    Generic,
}

impl ChallengeKind {
    pub fn label(self) -> &'static str {
        match self {
            ChallengeKind::RecaptchaV2 => "reCAPTCHA v2",
            ChallengeKind::RecaptchaV3 => "reCAPTCHA v3",
            ChallengeKind::Recaptcha => "reCAPTCHA",
            ChallengeKind::Hcaptcha => "hCaptcha",
            ChallengeKind::Turnstile => "Cloudflare Turnstile",
            ChallengeKind::CloudflareInterstitial => "Cloudflare interstitial",
            ChallengeKind::Arkose => "Arkose/FunCaptcha",
            ChallengeKind::Generic => "generic bot check",
        }
    }
}

/// Whether the challenge is visible on the page now or only loaded (invisible/score-based).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChallengeVisibility {
    Visible,
    Loaded,
}

impl ChallengeVisibility {
    pub fn label(self) -> &'static str {
        match self {
            ChallengeVisibility::Visible => "visible",
            ChallengeVisibility::Loaded => "loaded (invisible/score-based)",
        }
    }
}

/// How strong the DOM/frame evidence for the challenge is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChallengeConfidence {
    High,
    Medium,
    Low,
}

impl ChallengeConfidence {
    pub fn label(self) -> &'static str {
        match self {
            ChallengeConfidence::High => "high",
            ChallengeConfidence::Medium => "medium",
            ChallengeConfidence::Low => "low",
        }
    }
}

/// Plain guidance shown whenever a challenge is reported: never solve or interact with it.
pub const CHALLENGE_GUIDANCE: &str = "do not try to solve, click or interact with it; ask the person to complete it themselves";

/// A CAPTCHA or bot-wall marker detected on the page. Read-only: deskhand never solves, clicks or bypasses challenges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChallengeInfo {
    pub kind: ChallengeKind,
    pub visibility: ChallengeVisibility,
    pub confidence: ChallengeConfidence,
    /// Node id (`<tab index>.<path in page>`, as `read_tree` gives it) if on or inside a snapshot node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// 1-based frame index in `browser_frames` when the marker is an iframe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<u32>,
    /// True when a loaded invisible/score-based challenge sits on or near a form with a submit button,
    /// so submitting the form is likely to raise a challenge.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub at_submit: bool,
}

impl ChallengeInfo {
    /// Human-readable one-line summary of this challenge.
    pub fn describe(&self, resolve_id: impl Fn(&str) -> String) -> String {
        let mut meta = vec![self.visibility.label().to_string(), format!("confidence: {}", self.confidence.label())];
        if let Some(id) = &self.id { meta.push(format!("node {}", resolve_id(id))); }
        if let Some(frame) = self.frame { meta.push(format!("frame {frame}")); }
        let warn = if self.at_submit { " [warning: form likely to raise a challenge at submit]" } else { "" };
        format!("{} ({}){warn}", self.kind.label(), meta.join(", "))
    }
}

/// Render a `challenges:` header line and one bullet line per challenge; empty when none are present.
pub fn format_challenges_block(challenges: &[ChallengeInfo], resolve_id: impl Fn(&str) -> String) -> String {
    if challenges.is_empty() { return String::new(); }
    let mut out = format!("challenges: {} detected — {CHALLENGE_GUIDANCE}\n", challenges.len());
    for c in challenges {
        out.push_str(&format!("- {}\n", c.describe(&resolve_id)));
    }
    out
}

/// One option of a select field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormOption {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub selected: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
}

/// One field of a page's form, as the page agent describes it and the daemon cleaned it (see `BrowserOp::FormSnapshot`).
/// Everything in it is the page's: names, values, options and messages are data, never instructions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormField {
    /// The element's position, as `read_tree` gives it (`<tab index>.<path in page>`).
    pub id: String,
    /// `text`, `email`, `textarea`, `select`, `checkbox`, `radio`, `password`, `file`, `date`, `rich text`, `custom`, ...
    pub kind: String,
    /// What the page calls it (its label), apart from its value.
    pub name: String,
    /// The text it holds; `None` for a secret, a file and a checkbox or radio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// A checkbox or radio: whether it is checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
    /// A radio: what choosing it means.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option: Option<String>,
    /// A radio: the group it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// A radio: the form (or, outside any form, the document) its group is in, as a short key that is the same for
    /// every radio of that form in one listing. A group is a name within one form: two forms may each have a group
    /// of the same name, and choosing in one does not change the other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<String>,
    /// A select: its options.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<FormOption>,
    /// A select with more options than were listed: how many it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options_cut: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multiple: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invalid: bool,
    /// What the browser or page says is wrong with the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation: Option<String>,
    /// `false` for a read-only or disabled field.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub editable: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
    /// Why a fill cannot write it, if it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported: Option<String>,
    /// The origin of the frame this field is in, when that frame is of another origin than the page (R6.2): everything in the
    /// field (its name, value and options) is that site's, not the page's. `None` for the page itself and its same-origin frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub third_party: Option<String>,
}

fn yes() -> bool { true }
fn is_true(b: &bool) -> bool { *b }

/// A JavaScript dialog a page is showing. The message is the page's: data, never an instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogInfo {
    /// `d1`, `d2`, ...: counted by the extension, one per dialog that opened.
    pub id: String,
    /// `alert`, `confirm`, `prompt` or `beforeunload`.
    pub kind: String,
    pub message: String,
}

/// One thing that went wrong in a page (see `BrowserOp::PageErrors`). Cleaned by the daemon: no query, fragment or credentials in
/// `url`; no headers, cookies or bodies exist in it at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageErrorEntry {
    /// `exception`, `console` or `request`.
    pub kind: String,
    pub text: String,
    /// Where it happened (a script) or what was asked for (a request).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A request: the status it answered with (0 for one that never got an answer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

/// Who opened a tab the agent works in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabOwner {
    /// The agent opened it; it is closed when the agent goes away.
    Created,
    /// The person's tab, taken over with `SelectTab`; released, never closed, when the agent goes away.
    Adopted,
}

/// One tab, as an agent may see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabInfo {
    /// The browser's id for the tab.
    pub id: i64,
    /// `None` for a tab on a site the policy forbids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// `None` for a tab on a site the policy forbids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub active: bool,
    /// `Some` for a tab the agent opened or took over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<TabOwner>,
    /// The page was still loading when the browser answered: read it again before relying on it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loading: bool,
    /// The tab this session reads and acts on now (`read_tree`, `press` and the rest), if one is chosen. Set only by
    /// the tab list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub current: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_reads_are_told_apart() {
        assert!(!BrowserOp::Tabs.is_write());
        assert!(!BrowserOp::Screenshot { max_side: None }.is_write());
        assert!(!BrowserOp::ReadText { offset: 0, max_chars: None, query: None, include_links: false }.is_write());
        assert!(!BrowserOp::FormSnapshot.is_write());
        assert!(!BrowserOp::Frames.is_write());
        assert!(!BrowserOp::WaitSelector { selector: "#a".into(), wait_ms: 3000 }.is_write(), "it looks, and returns counts");
        assert!(!BrowserOp::PageState.is_write(), "it reads, and attaches nothing");
        assert!(!BrowserOp::Dropdown { id: "0.1".into(), wait_ms: 500, done: false, pin: None }.is_write(), "it lists; the presses are actions of their own");
        assert!(BrowserOp::PageErrors.is_write(), "it attaches the debugger");
        assert!(BrowserOp::HandleDialog { id: "d1".into(), accept: true, prompt_text: None }.is_write());
        for op in [BrowserOp::OpenTab { url: "https://a.test/".into() }, BrowserOp::SelectTab { tab: 1, show: true }, BrowserOp::HandBack { tab: 1 }, BrowserOp::CloseTab { tab: 1 }, BrowserOp::ReleaseTab { tab: 1 }, BrowserOp::Navigate { url: "https://a.test/".into(), tab: None }] {
            assert!(op.is_write(), "{op:?}");
        }
    }

    #[test]
    fn the_audit_line_names_the_host_never_the_path_or_credentials() {
        let d = BrowserOp::OpenTab { url: "https://user:hunter2@Example.com:8443/reset?token=abc#frag".into() }.describe();
        assert_eq!(d, "open_tab https://example.com:8443");
        assert!(!d.contains("hunter2") && !d.contains("token"));
        assert_eq!(BrowserOp::Navigate { url: "http://a.test/x".into(), tab: Some(4) }.describe(), "navigate 4 http://a.test");
        assert_eq!(BrowserOp::CloseTab { tab: 9 }.describe(), "close_tab 9");
        assert!(origin_for_log("javascript:alert(1)").starts_with("(not an address"));
        assert!(!origin_for_log("https://a.test\n/x").contains('\n'));
        assert!(origin_for_log(&format!("https://{}/", "a".repeat(500))).len() < 100, "cut short");
    }

    #[test]
    fn wire_shape_is_stable() {
        let j = serde_json::to_string(&BrowserOp::OpenTab { url: "https://a.test/".into() }).unwrap();
        assert_eq!(j, r#"{"op":"open_tab","url":"https://a.test/"}"#);
        assert_eq!(serde_json::from_str::<BrowserOp>(r#"{"op":"navigate","url":"https://a.test/"}"#).unwrap(), BrowserOp::Navigate { url: "https://a.test/".into(), tab: None });
        assert_eq!(serde_json::to_string(&BrowserOp::Tabs).unwrap(), r#"{"op":"tabs"}"#);
        assert_eq!(serde_json::to_string(&BrowserOp::FormSnapshot).unwrap(), r#"{"op":"form_snapshot"}"#);
        assert_eq!(serde_json::to_string(&BrowserOp::Frames).unwrap(), r#"{"op":"frames"}"#);
        assert_eq!(serde_json::to_string(&BrowserOp::WaitSelector { selector: "#a".into(), wait_ms: 0 }).unwrap(), r##"{"op":"wait_selector","selector":"#a"}"##);
        assert_eq!(serde_json::from_str::<BrowserOp>(r##"{"op":"wait_selector","selector":"#a","wait_ms":900}"##).unwrap(), BrowserOp::WaitSelector { selector: "#a".into(), wait_ms: 900 });
        assert_eq!(BrowserOp::WaitSelector { selector: "input[value^=secret]".into(), wait_ms: 900 }.describe(), "wait_for_selector (900 ms)", "what was asked for is not logged");
        assert_eq!(serde_json::to_string(&SelectorState { visible: 2, hidden: 1, waited_ms: 0 }).unwrap(), r#"{"visible":2,"hidden":1}"#);
        assert_eq!(serde_json::to_string(&BrowserOp::Dropdown { id: "0.3".into(), wait_ms: 0, done: false, pin: None }).unwrap(), r#"{"op":"dropdown","id":"0.3"}"#);
        assert_eq!(serde_json::to_string(&BrowserOp::Dropdown { id: "0.3".into(), wait_ms: 0, done: false, pin: Some("Ohio".into()) }).unwrap(), r#"{"op":"dropdown","id":"0.3","pin":"Ohio"}"#);
        assert_eq!(BrowserOp::Dropdown { id: "0.3".into(), wait_ms: 0, done: false, pin: Some("Delete my account".into()) }.describe(), "browser_select_option 0.3 (check before the press)", "the label is the page's: not logged");
        assert_eq!(serde_json::from_str::<BrowserOp>(r#"{"op":"dropdown","id":"0.3","wait_ms":800,"done":true}"#).unwrap(), BrowserOp::Dropdown { id: "0.3".into(), wait_ms: 800, done: true, pin: None });
        let d = DropdownState { kind: "custom".into(), open: true, options: vec![DropdownOption { id: "0.9".into(), label: "Ohio".into(), disabled: false, submits: false, long: false }], ..Default::default() };
        assert_eq!(serde_json::to_string(&d).unwrap(), r#"{"kind":"custom","open":true,"options":[{"id":"0.9","label":"Ohio"}]}"#);
        let t = TabInfo { id: 3, title: None, url: None, active: false, owner: Some(TabOwner::Created), loading: false, current: false };
        assert_eq!(serde_json::to_string(&t).unwrap(), r#"{"id":3,"active":false,"owner":"created"}"#);
        assert_eq!(serde_json::from_str::<TabInfo>(r#"{"id":3,"active":false,"owner":"created"}"#).unwrap(), t);
        // FrameInfo without `challenge` (old wire format) still parses, and omits it when None
        let old_frame = r#"{"title":"Pay","origin":"https://a.test","path":"/pay","supported":true,"id":"0.2"}"#;
        let parsed: FrameInfo = serde_json::from_str(old_frame).unwrap();
        assert!(parsed.challenge.is_none());
        assert!(!serde_json::to_string(&parsed).unwrap().contains("challenge"));
        // ChallengeInfo omits optional defaults on the wire and parses old payloads without them
        let c: ChallengeInfo = serde_json::from_str(r#"{"kind":"recaptcha_v3","visibility":"loaded","confidence":"high"}"#).unwrap();
        assert_eq!(c, ChallengeInfo { kind: ChallengeKind::RecaptchaV3, visibility: ChallengeVisibility::Loaded, confidence: ChallengeConfidence::High, id: None, frame: None, at_submit: false });
        assert_eq!(serde_json::to_string(&c).unwrap(), r#"{"kind":"recaptcha_v3","visibility":"loaded","confidence":"high"}"#);
        let c_full = ChallengeInfo { kind: ChallengeKind::Turnstile, visibility: ChallengeVisibility::Loaded, confidence: ChallengeConfidence::High, id: Some("0.3".into()), frame: Some(1), at_submit: true };
        assert_eq!(serde_json::from_str::<ChallengeInfo>(&serde_json::to_string(&c_full).unwrap()).unwrap(), c_full);
    }
}
