//! The capability matrix (R4.1, policy v2): seven kinds of power an agent can have over an app, each `allow`, `ask` or `deny`,
//! set once for every app and overridable per app.
//!
//! | capability   | what it covers |
//! |--------------|----------------|
//! | `read`       | reading an app: its tree, a menu, its windows, a browser page's text, tabs, form or frames, event watches |
//! | `act`        | changing an app through its accessibility interface: press, set_value, append_text, perform, menus, undo, windows, launch, quit, browser tab and dialog changes |
//! | `input`      | synthesized keyboard and pointer events: type_text, type_secret, press_key, click_at, hover, drag, a pointer scroll |
//! | `foreground` | bringing an app in front: activate_app, a launch or open_resource that activates, a bring-forward under `--foreground allow/ask` |
//! | `screenshot` | pictures of an app: screenshot, zoom, ocr, browser_screenshot |
//! | `clipboard`  | clipboard_read, clipboard_write (app-less: only the global setting applies) |
//! | `files`      | handing files or resources to an app: open_resource, file_picker_state, file_picker_choose, browser_upload_file |
//!
//! Precedence, in one line: **deny beats ask beats allow**, and an `ask` or `allow` never grants what another rule refuses.
//! In full (`docs/policy.md` has the conformance table, and the tests below check every pair):
//!
//! 1. A broken policy denies every capability.
//! 2. The app rules (`allow`, `deny`) come first: an app they refuse is refused whatever its capabilities say.
//! 3. For one capability of one app, a per-app entry that matches the app replaces the global value for that capability
//!    (specific beats general, in both directions: that is what "overridable per app" means). Several matching per-app
//!    entries: the strictest. No per-app entry: the global value. No global value: `allow` (what a v1 file meant).
//! 4. A request that needs several capabilities (activate_app is `act` and `foreground`) gets the strictest of them.
//! 5. The v1 `ask` rules (apps, sites, actions, risky) and the other gates (`--clipboard`, `--foreground`, `--upload-dirs`,
//!    budgets, the stop, the taint guard) still apply on top: the strictest answer wins. A capability `allow` never turns one
//!    of them off.
//!
//! Per-app entries are matched like the app rules: a `deny` or `ask` entry generously (case, `.app`, accents, every alias the
//! app goes by, and a `Name#pid` entry for the bare name too), an `allow` entry strictly (the name asked for and the app's own
//! name only). Matching too much only refuses or asks too much; allowing stays exact.
//!
//! `read` takes `allow` or `deny` only: a read is not held for a person's approval in this build, and a rule that says `ask`
//! about one must not quietly mean something else, so a file that says it does not load.
use crate::policy::{folded, instance_rule_for_bare};

/// One capability (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Cap { Read, Act, Input, Foreground, Screenshot, Clipboard, Files }

/// Every capability, in the order the docs and `policy explain` list them.
pub const CAPS: [Cap; 7] = [Cap::Read, Cap::Act, Cap::Input, Cap::Foreground, Cap::Screenshot, Cap::Clipboard, Cap::Files];

impl Cap {
    pub fn as_str(self) -> &'static str {
        match self { Cap::Read => "read", Cap::Act => "act", Cap::Input => "input", Cap::Foreground => "foreground", Cap::Screenshot => "screenshot", Cap::Clipboard => "clipboard", Cap::Files => "files" }
    }
    pub fn parse(s: &str) -> Option<Cap> { CAPS.into_iter().find(|c| c.as_str() == s) }
    fn index(self) -> usize { CAPS.iter().position(|c| *c == self).unwrap_or(0) }
}

impl std::fmt::Display for Cap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) }
}

/// What a rule says about a capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision { Allow, Ask, Deny }

impl Decision {
    pub fn as_str(self) -> &'static str { match self { Decision::Allow => "allow", Decision::Ask => "ask", Decision::Deny => "deny" } }
    pub fn parse(s: &str) -> Option<Decision> { match s { "allow" => Some(Decision::Allow), "ask" => Some(Decision::Ask), "deny" => Some(Decision::Deny), _ => None } }
    /// deny 2, ask 1, allow 0: the one rank every combination is decided by.
    pub fn strictness(self) -> u8 { match self { Decision::Allow => 0, Decision::Ask => 1, Decision::Deny => 2 } }
    /// The stricter of two: deny beats ask beats allow.
    pub fn stricter(self, other: Decision) -> Decision { if other.strictness() > self.strictness() { other } else { self } }
}

impl std::fmt::Display for Decision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) }
}

/// A value (or none) for each of the seven capabilities.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CapSet([Option<Decision>; 7]);

impl CapSet {
    pub fn get(&self, c: Cap) -> Option<Decision> { self.0[c.index()] }
    pub fn set(&mut self, c: Cap, d: Option<Decision>) { self.0[c.index()] = d; }
    pub fn with(mut self, c: Cap, d: Decision) -> Self { self.set(c, Some(d)); self }
    pub fn is_empty(&self) -> bool { self.0.iter().all(Option::is_none) }
    pub fn entries(&self) -> impl Iterator<Item = (Cap, Decision)> + '_ { CAPS.into_iter().filter_map(|c| self.get(c).map(|d| (c, d))) }
}

/// Where a capability's answer came from, for `policy explain`, `doctor` and every refusal's detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapSource {
    /// The policy is broken: everything is denied.
    Broken,
    /// No rule names this capability: `allow`, as a v1 file meant.
    Default,
    /// `capabilities.<cap>`.
    Global,
    /// `capabilities.apps.<entry>.<cap>`.
    App(String),
}

/// One capability's answer for one app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapVerdict { pub cap: Cap, pub decision: Decision, pub source: CapSource }

impl CapVerdict {
    /// Which rule it was, in the words of the policy file.
    pub fn rule(&self) -> String {
        match &self.source {
            CapSource::Broken => "the policy is broken (not loaded, or not valid), so every capability is denied".into(),
            CapSource::Default => format!("no rule names {}: allow (the v1 default)", self.cap),
            CapSource::Global => format!("capabilities.{} = {}", self.cap, self.decision),
            CapSource::App(e) => format!("capabilities.apps[{}].{} = {} (a per-app entry replaces the global value)", crate::shown(e), self.cap, self.decision),
        }
    }
}

/// The capability rules of one policy: a global value per capability and per-app overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapRules {
    pub global: CapSet,
    /// In the order the file gives them; one entry per app name (a repeated name does not load).
    pub apps: Vec<(String, CapSet)>,
}

impl CapRules {
    pub fn is_empty(&self) -> bool { self.global.is_empty() && self.apps.iter().all(|(_, s)| s.is_empty()) }

    /// Whether any rule says `ask`.
    pub fn has_ask(&self) -> bool { std::iter::once(&self.global).chain(self.apps.iter().map(|(_, s)| s)).any(|s| s.entries().any(|(_, d)| d == Decision::Ask)) }

    /// `Err` names what cannot be kept: `read` set to `ask`, an empty app name or one with a control character in it.
    pub fn validated(self) -> Result<Self, String> {
        if self.global.get(Cap::Read) == Some(Decision::Ask) {
            return Err("capabilities.read cannot be \"ask\": a read is not held for approval in this build (use allow or deny)".into());
        }
        for (name, set) in &self.apps {
            if name.trim().is_empty() || name.chars().any(char::is_control) { return Err("capabilities.apps has an empty app name or a control character in one".into()); }
            if let Some(why) = crate::apps::unmatchable_instance(name) { return Err(format!("capabilities.apps: {why}")); }
            // the clipboard belongs to no app: a per-app value for it could never apply, and must not look as if it did
            if set.get(Cap::Clipboard).is_some() {
                return Err(format!("capabilities.apps[{}].clipboard cannot be set: the clipboard belongs to no app, so only the global capabilities.clipboard applies", crate::shown(name)));
            }
            if set.get(Cap::Read) == Some(Decision::Ask) {
                return Err(format!("capabilities.apps[{}].read cannot be \"ask\": a read is not held for approval in this build (use allow or deny)", crate::shown(name)));
            }
        }
        Ok(self)
    }

    /// One capability for an app known by these names. `deny_names` are every name the app goes by (a deny or ask entry is
    /// matched against them generously); `allow_names` the name asked for and the app's own (an allow entry is matched
    /// exactly). An empty `deny_names` is a request about no app (the clipboard): only the global value applies.
    pub fn decide(&self, cap: Cap, deny_names: &[&str], allow_names: &[&str]) -> CapVerdict {
        // as the app rules do: an entry for one instance (`TextEdit#412`) holds that instance, and a bare request (which reaches
        // whichever instance runs), never another instance (`TextEdit#901`) through the bare name the engine adds for it
        let bare = deny_names.iter().all(|n| crate::split_instance(n).1.is_none());
        let mut hit: Option<(Decision, &str)> = None;
        for (entry, set) in &self.apps {
            let Some(d) = set.get(cap) else { continue };
            let matches = match d {
                Decision::Allow => allow_names.iter().any(|n| n == entry),
                Decision::Ask | Decision::Deny => deny_names.iter().any(|n| folded(n) == folded(entry) || (bare && instance_rule_for_bare(entry, n))),
            };
            if matches && hit.is_none_or(|(h, _)| d.strictness() > h.strictness()) { hit = Some((d, entry)); }
        }
        if let Some((d, e)) = hit { return CapVerdict { cap, decision: d, source: CapSource::App(e.to_string()) }; }
        match self.global.get(cap) {
            Some(d) => CapVerdict { cap, decision: d, source: CapSource::Global },
            None => CapVerdict { cap, decision: Decision::Allow, source: CapSource::Default },
        }
    }

    /// The rules as one line, for `doctor` and the reload note: `screenshot=ask clipboard=deny; Mail: input=deny`.
    pub fn summary(&self) -> String {
        if self.is_empty() { return "none (every capability allowed, as in v1)".into(); }
        let set = |s: &CapSet| s.entries().map(|(c, d)| format!("{c}={d}")).collect::<Vec<_>>().join(" ");
        let mut parts = vec![];
        if !self.global.is_empty() { parts.push(set(&self.global)); }
        for (n, s) in &self.apps { if !s.is_empty() { parts.push(format!("{}: {}", crate::shown(n), set(s))); } }
        parts.join("; ")
    }
}

/// The capabilities an action needs (a bring-forward adds `foreground` where it happens).
pub fn caps_of_action(action: &crate::Action) -> Vec<Cap> {
    use crate::Action as A;
    match action {
        A::Click(_) | A::AppendText(..) | A::SetValue(..) | A::Perform(..) | A::Menu { .. } | A::Undo | A::Window { .. } | A::Quit => vec![Cap::Act],
        A::Launch { activate: false } => vec![Cap::Act],
        A::Launch { activate: true } | A::Activate => vec![Cap::Act, Cap::Foreground],
        A::TypeText(_) | A::TypeSecret { .. } | A::Key(_) | A::Pointer(_) => vec![Cap::Input],
    }
}

/// The capabilities a request that is not an action needs. Handing back a tab the agent only took over, and the credentials
/// ticket calls, need none: giving something up is never held back (as with the stop and the budget).
pub fn caps_of_capability(req: &crate::Capability) -> Vec<Cap> {
    use crate::{BrowserOp as B, Capability as C};
    match req {
        C::ListDisplays => vec![],
        C::ClipboardRead | C::ClipboardWrite { .. } => vec![Cap::Clipboard],
        C::Screenshot { .. } | C::Zoom { .. } | C::Ocr { .. } => vec![Cap::Screenshot],
        C::MenuList { .. } | C::Windows { .. } => vec![Cap::Read],
        C::OpenResource { activate: false, .. } => vec![Cap::Files],
        C::OpenResource { activate: true, .. } => vec![Cap::Files, Cap::Foreground],
        C::FilePickerState { .. } | C::FilePickerChoose { .. } => vec![Cap::Files],
        C::Browser { op, .. } => match op {
            B::Screenshot { .. } => vec![Cap::Screenshot],
            B::UploadFile { .. } => vec![Cap::Files],
            B::CloseTab { .. } | B::ReleaseTab { .. } | B::HandBack { .. } | B::CredentialsStatus { .. } | B::CredentialsCancel { .. } => vec![],
            op if op.is_write() => vec![Cap::Act],
            _ => vec![Cap::Read],
        },
    }
}

/// The capabilities of an action kind as the `ask.actions` list and the tool list name it (see `ASK_KINDS`), for the docs'
/// conformance table and `policy explain`. A kind this does not know needs none.
pub fn caps_of_kind(kind: &str) -> &'static [Cap] {
    match kind {
        "press" | "append_text" | "set_value" | "perform" | "menu_action" | "undo" | "manage_window" | "quit_app" | "launch_app"
        | "browser_open_tab" | "browser_select_tab" | "browser_navigate" | "browser_handle_dialog" | "browser_request_credentials" => &[Cap::Act],
        "activate_app" => &[Cap::Act, Cap::Foreground],
        "type_text" | "type_secret" | "press_key" | "click_at" | "hover" | "drag" | "scroll" => &[Cap::Input],
        "screenshot" | "zoom" | "ocr" | "browser_screenshot" => &[Cap::Screenshot],
        "clipboard_read" | "clipboard_write" => &[Cap::Clipboard],
        "open_resource" | "file_picker_state" | "file_picker_choose" | "browser_upload_file" => &[Cap::Files],
        "read_tree" | "find" | "element_at" | "wait_for" | "watch_events" | "menu_list" | "list_windows" | "browser_read" | "browser_tabs" | "browser_form_snapshot" | "browser_frames" => &[Cap::Read],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, BrowserOp, Capability, ElementId};
    use Decision::{Allow, Ask, Deny};

    const DS: [Decision; 3] = [Allow, Ask, Deny];

    #[test]
    fn deny_beats_ask_beats_allow_for_every_pair() {
        // every ordered pair: the stricter is the same whichever side it is on
        for a in DS { for b in DS {
            let want = if a == Deny || b == Deny { Deny } else if a == Ask || b == Ask { Ask } else { Allow };
            assert_eq!(a.stricter(b), want, "{a} with {b}");
            assert_eq!(b.stricter(a), want, "{b} with {a}");
        } }
    }

    #[test]
    fn a_per_app_entry_replaces_the_global_value_in_both_directions_for_every_pair() {
        // specific beats general: every (global, per-app) pair, the per-app value is the answer for that app and the global for others
        for g in DS { for a in DS {
            let r = CapRules { global: CapSet::default().with(Cap::Screenshot, g), apps: vec![("Mail".into(), CapSet::default().with(Cap::Screenshot, a))] };
            let v = r.decide(Cap::Screenshot, &["Mail"], &["Mail"]);
            assert_eq!((v.decision, v.source), (a, CapSource::App("Mail".into())), "global {g}, Mail {a}");
            let o = r.decide(Cap::Screenshot, &["Notes"], &["Notes"]);
            assert_eq!((o.decision, o.source), (g, CapSource::Global), "global {g}, another app");
            assert_eq!(r.decide(Cap::Input, &["Mail"], &["Mail"]).source, CapSource::Default, "another capability is untouched");
        } }
    }

    #[test]
    fn two_matching_per_app_entries_give_the_stricter_for_every_pair() {
        for a in DS { for b in DS {
            let r = CapRules { global: CapSet::default(), apps: vec![("Mail".into(), CapSet::default().with(Cap::Act, a)), ("mail.app".into(), CapSet::default().with(Cap::Act, b))] };
            // `mail.app` is matched generously for deny and ask, and never for allow (it is not the name asked for)
            let want = match (a, b) { (x, Allow) => x, (x, y) => x.stricter(y) };
            assert_eq!(r.decide(Cap::Act, &["Mail"], &["Mail"]).decision, want, "Mail {a}, mail.app {b}");
        } }
    }

    #[test]
    fn deny_and_ask_entries_match_generously_and_an_allow_entry_strictly() {
        let r = CapRules { global: CapSet::default().with(Cap::Input, Deny), apps: vec![
            ("TextEdit".into(), CapSet::default().with(Cap::Input, Allow)),
            ("Microsoft Teams".into(), CapSet::default().with(Cap::Input, Ask)),
            ("Notes#412".into(), CapSet::default().with(Cap::Input, Deny).with(Cap::Act, Deny)),
        ] };
        assert_eq!(r.decide(Cap::Input, &["TextEdit"], &["TextEdit"]).decision, Allow);
        assert_eq!(r.decide(Cap::Input, &["textedit.app"], &["textedit.app"]).decision, Deny, "an allow is exact: another spelling gets the global deny");
        assert_eq!(r.decide(Cap::Input, &["MSTeams", "Microsoft Teams"], &["MSTeams"]).decision, Ask, "an ask reaches every alias");
        assert_eq!(r.decide(Cap::Act, &["Notes"], &["Notes"]).decision, Deny, "a rule for one instance holds the bare name");
        assert_eq!(r.decide(Cap::Act, &["Notes#413"], &["Notes#413"]).decision, Allow, "another instance is not that one");
        assert_eq!(r.decide(Cap::Clipboard, &[], &[]).source, CapSource::Default, "an app-less request only sees the global value");
    }

    #[test]
    fn read_cannot_be_ask_and_names_must_be_clean() {
        assert!(CapRules { global: CapSet::default().with(Cap::Read, Ask), apps: vec![] }.validated().unwrap_err().contains("read"));
        assert!(CapRules { global: CapSet::default(), apps: vec![("Mail".into(), CapSet::default().with(Cap::Read, Ask))] }.validated().is_err());
        assert!(CapRules { global: CapSet::default(), apps: vec![(" ".into(), CapSet::default())] }.validated().is_err());
        for d in DS { assert!(CapRules { global: CapSet::default(), apps: vec![("Mail".into(), CapSet::default().with(Cap::Clipboard, d))] }.validated().unwrap_err().contains("no app"), "per-app clipboard {d}"); }
        assert!(CapRules { global: CapSet::default(), apps: vec![("a\nb".into(), CapSet::default())] }.validated().is_err());
        for d in [Allow, Deny] { assert!(CapRules { global: CapSet::default().with(Cap::Read, d), apps: vec![] }.validated().is_ok()); }
    }

    #[test]
    fn every_action_and_every_request_needs_the_capabilities_the_table_says() {
        assert_eq!(caps_of_action(&Action::Click(ElementId("0.1".into()))), [Cap::Act]);
        assert_eq!(caps_of_action(&Action::TypeText("x".into())), [Cap::Input]);
        assert_eq!(caps_of_action(&Action::Key("cmd+s".into())), [Cap::Input]);
        assert_eq!(caps_of_action(&Action::Activate), [Cap::Act, Cap::Foreground]);
        assert_eq!(caps_of_action(&Action::Launch { activate: true }), [Cap::Act, Cap::Foreground]);
        assert_eq!(caps_of_action(&Action::Launch { activate: false }), [Cap::Act]);
        assert_eq!(caps_of_capability(&Capability::ClipboardRead), [Cap::Clipboard]);
        assert_eq!(caps_of_capability(&Capability::Screenshot { app: "A".into(), max_side: None }), [Cap::Screenshot]);
        assert_eq!(caps_of_capability(&Capability::Ocr { app: "A".into() }), [Cap::Screenshot]);
        assert_eq!(caps_of_capability(&Capability::OpenResource { resource: "x".into(), app: None, activate: true }), [Cap::Files, Cap::Foreground]);
        assert_eq!(caps_of_capability(&Capability::FilePickerState { app: "A".into(), window: None }), [Cap::Files]);
        assert_eq!(caps_of_capability(&Capability::Browser { app: "C".into(), op: BrowserOp::Tabs }), [Cap::Read]);
        assert_eq!(caps_of_capability(&Capability::Browser { app: "C".into(), op: BrowserOp::Navigate { url: "https://a.example".into(), tab: None } }), [Cap::Act]);
        assert_eq!(caps_of_capability(&Capability::Browser { app: "C".into(), op: BrowserOp::Screenshot { max_side: None } }), [Cap::Screenshot]);
        assert_eq!(caps_of_capability(&Capability::Browser { app: "C".into(), op: BrowserOp::UploadFile { id: "f".into(), paths: vec![] } }), [Cap::Files]);
        assert!(caps_of_capability(&Capability::Browser { app: "C".into(), op: BrowserOp::HandBack { tab: 1 } }).is_empty(), "giving a tab back is never held");
        assert!(caps_of_capability(&Capability::ListDisplays).is_empty());
        // every kind a person can name in ask.actions has a capability (a new tool kind must be put in the table)
        for k in crate::ASK_KINDS { assert!(!caps_of_kind(k).is_empty(), "{k} has no capability"); }
    }

    #[test]
    fn the_summary_names_every_rule() {
        let r = CapRules { global: CapSet::default().with(Cap::Screenshot, Ask), apps: vec![("Mail".into(), CapSet::default().with(Cap::Input, Deny))] };
        assert_eq!(r.summary(), "screenshot=ask; Mail: input=deny");
        assert!(CapRules::default().summary().contains("v1"));
    }
}
