use crate::caps::{Cap, CapRules, CapSet, CapSource, CapVerdict, Decision};
use crate::shown;

/// App-level policy. Fails closed: a broken policy blocks everything, a deny
/// entry always wins, and a present allow-list blocks everything not on it.
/// A third decision, `ask`, sits between the two: what an `ask` rule matches is held for a person's
/// approval (see `approvals`). Deny beats ask, ask beats allow; an `ask` never grants what an allow-list
/// or a deny entry refuses. (Site rules for the browser live in `deskhand-browser`; the `ask` rules for
/// sites are here, because the engine is what holds an action back.)
///
/// Policy v2 (R4.1) adds the capability matrix (`caps`): read, act, input, foreground, screenshot, clipboard and files,
/// each allow / ask / deny globally and per app, under the same order (deny beats ask beats allow).
#[derive(Debug, Clone)]
pub struct Policy {
    rules: Option<Rules>,
}

#[derive(Debug, Clone)]
struct Rules {
    allow: Option<Vec<String>>,
    deny: Vec<String>,
    ask: AskRules,
    caps: CapRules,
}

/// The newest policy file version this build reads. A file without `version` is version 1.
pub const POLICY_VERSION: u32 = 2;

/// The kinds of action an `ask` rule can name: the tool that makes them, so a person writes what they see in
/// the tool list. A press is `press`, a pointer click `click_at`, a menu choice `menu_action`.
pub const ASK_KINDS: [&str; 27] = [
    "press", "append_text", "set_value", "perform", "type_text", "type_secret", "press_key", "launch_app", "activate_app",
    "menu_action", "undo", "click_at", "hover", "drag", "scroll", "manage_window", "quit_app", "zoom", "clipboard_write",
    "browser_open_tab", "browser_select_tab", "browser_navigate", "browser_handle_dialog", "browser_upload_file", "browser_request_credentials", "open_resource", "file_picker_choose",
];

/// What happens to a pointer action (`click_at`, `hover`, `drag`, a point or pixel `scroll`) or a `cmd` chord aimed at an
/// app that is not in front, which would otherwise be refused with `foreground_required`. Global, not per app: the allow
/// and deny lists still apply first. Never overrides the person using the keyboard or mouse, the stop key, a budget, the
/// risky gate, or a window covering the point once the app is in front.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForegroundRule {
    /// Today's behaviour: refused (`foreground_required`); only `activate_app` brings the app forward.
    #[default]
    Block,
    /// As `Allow`, once a person approves bringing that app forward for that one action (`approval_required` first).
    Ask,
    /// Bring the app forward for that one action, act, then hand the front back to the app that was in front.
    Allow,
}

impl ForegroundRule {
    /// `block`, `ask` or `allow`.
    pub fn parse(s: &str) -> Option<Self> {
        match s { "block" => Some(Self::Block), "ask" => Some(Self::Ask), "allow" => Some(Self::Allow), _ => None }
    }

    pub fn as_str(self) -> &'static str {
        match self { Self::Block => "block", Self::Ask => "ask", Self::Allow => "allow" }
    }

    /// The stricter of two rules (block, then ask, then allow): what a flag and a policy file that both set it come to.
    pub fn stricter(self, other: Self) -> Self {
        let rank = |r: Self| match r { Self::Block => 0, Self::Ask => 1, Self::Allow => 2 };
        if rank(other) < rank(self) { other } else { self }
    }
}

impl ForegroundRule {
    /// Whether an error's detail is the engine's account of a bring-forward (`--foreground allow` or `ask`) that did not get the
    /// action sent: every such detail names the rule as `(--foreground allow)` or `(--foreground ask)`. A tool's hint for
    /// `foreground_required` then says that, instead of the `block` hint (call activate_app).
    pub fn is_bring_forward_detail(detail: &str) -> bool {
        detail.contains("(--foreground allow)") || detail.contains("(--foreground ask)")
    }
}

impl std::fmt::Display for ForegroundRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) }
}

/// What an `ask` rule for sites says about a web address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteAsk<'a> {
    /// No rule holds it.
    No,
    /// This entry does.
    Entry(&'a str),
    /// There are rules for sites and the address cannot be read as a plain http(s) address.
    Unreadable,
}

/// What the person wants asked about. Every list is independent: an action is held when ANY entry matches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AskRules {
    /// Apps to act in only with approval. Matched generously, like a deny (case, `.app`, accents, every alias
    /// the app goes by): matching too much only asks too much.
    pub apps: Vec<String>,
    /// Sites (and their subdomains) a browser tab may be opened or navigated to only with approval.
    pub sites: Vec<String>,
    /// Kinds of action (see `ASK_KINDS`) to approve in every app.
    pub actions: Vec<String>,
}

impl AskRules {
    pub fn is_empty(&self) -> bool { self.apps.is_empty() && self.sites.is_empty() && self.actions.is_empty() }

    /// `Err` names the first action kind that is not one of `ASK_KINDS`: a typo must not quietly ask about nothing.
    pub fn validated(mut self) -> Result<Self, String> {
        if let Some(bad) = self.actions.iter().find(|a| !ASK_KINDS.contains(&a.as_str())) {
            return Err(format!("{bad:?} is not an action kind to ask about (use: {})", ASK_KINDS.join(", ")));
        }
        if self.apps.iter().any(|e| e.trim().is_empty() || e.chars().any(char::is_control)) {
            return Err("an app to ask about is empty or has a control character in it".into());
        }
        if let Some(why) = self.apps.iter().find_map(|e| crate::apps::unmatchable_instance(e)) { return Err(format!("an app to ask about: {why}")); }
        // a site entry that could never equal a host is an error, not a rule about nothing
        self.sites = std::mem::take(&mut self.sites).iter().map(|e| crate::sites::normalize_site_entry(e)).collect::<Result<_, _>>()?;
        Ok(self)
    }

    /// Everything either list asks about (for combining a flag and a file).
    pub fn merged(mut self, other: AskRules) -> AskRules {
        for (mine, theirs) in [(&mut self.apps, other.apps), (&mut self.sites, other.sites), (&mut self.actions, other.actions)] {
            for e in theirs { if !mine.contains(&e) { mine.push(e); } }
        }
        self
    }
}

/// The policy file: JSON, one object. Unknown keys, wrong types and unknown action kinds are an error,
/// and a caller that gets an error must refuse to start (fail closed), never fall back to "no rules".
///
/// ```json
/// { "version": 2, "allow": ["TextEdit", "Mail"], "deny": ["Terminal"],
///   "ask": { "apps": ["Mail"], "sites": ["bank.example"], "actions": ["type_text"], "risky": true },
///   "foreground": "ask",
///   "capabilities": { "screenshot": "ask", "clipboard": "deny",
///                     "apps": { "Mail": { "input": "deny" }, "TextEdit": { "screenshot": "allow" } } } }
/// ```
///
/// Version 1 (no `version`, or `"version": 1`) is everything but `capabilities`, and means exactly what it always meant.
/// `capabilities` needs `"version": 2`: a file that uses it says so, and an older build (which does not know the key)
/// refuses it rather than ignoring it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyFile {
    pub allow: Option<Vec<String>>,
    pub deny: Vec<String>,
    pub ask: AskRules,
    /// `ask.risky`: a press on a control labelled Send, Delete, Buy ... is asked about, as `--risky ask` does.
    pub risky_ask: bool,
    /// `foreground`: `block`, `ask` or `allow` (see `ForegroundRule`); absent = not set by the file.
    pub foreground: Option<ForegroundRule>,
    /// `version`: 1 (also when absent) or 2.
    pub version: u32,
    /// `capabilities` (version 2): the capability matrix.
    pub caps: CapRules,
}

impl Default for PolicyFile {
    fn default() -> Self { Self { allow: None, deny: vec![], ask: AskRules::default(), risky_ask: false, foreground: None, version: 1, caps: CapRules::default() } }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FileShape {
    #[serde(default)] version: Option<u32>,
    #[serde(default)] allow: Option<Vec<String>>,
    #[serde(default)] deny: Vec<String>,
    #[serde(default)] ask: Option<FileAsk>,
    #[serde(default)] foreground: Option<ForegroundRule>,
    #[serde(default)] capabilities: Option<FileCaps>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FileCapSet {
    #[serde(default)] read: Option<Decision>,
    #[serde(default)] act: Option<Decision>,
    #[serde(default)] input: Option<Decision>,
    #[serde(default)] foreground: Option<Decision>,
    #[serde(default)] screenshot: Option<Decision>,
    #[serde(default)] clipboard: Option<Decision>,
    #[serde(default)] files: Option<Decision>,
}

impl FileCapSet {
    fn set(&self) -> CapSet {
        let mut s = CapSet::default();
        for (c, d) in [(Cap::Read, self.read), (Cap::Act, self.act), (Cap::Input, self.input), (Cap::Foreground, self.foreground), (Cap::Screenshot, self.screenshot), (Cap::Clipboard, self.clipboard), (Cap::Files, self.files)] { s.set(c, d); }
        s
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FileCaps {
    #[serde(default)] read: Option<Decision>,
    #[serde(default)] act: Option<Decision>,
    #[serde(default)] input: Option<Decision>,
    #[serde(default)] foreground: Option<Decision>,
    #[serde(default)] screenshot: Option<Decision>,
    #[serde(default)] clipboard: Option<Decision>,
    #[serde(default)] files: Option<Decision>,
    #[serde(default)] apps: AppCaps,
}

/// `capabilities.apps`: an object of app name to capability set, kept in order. A name given twice is refused (a map would
/// keep the last and hide the first).
#[derive(Default)]
struct AppCaps(Vec<(String, CapSet)>);

impl<'de> serde::Deserialize<'de> for AppCaps {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = AppCaps;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("an object of app name to capabilities") }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<AppCaps, A::Error> {
                let mut out: Vec<(String, CapSet)> = vec![];
                while let Some((k, v)) = m.next_entry::<String, FileCapSet>()? {
                    if out.iter().any(|(n, _)| *n == k) { return Err(serde::de::Error::custom(format!("duplicate app {k:?} in capabilities.apps"))); }
                    out.push((k, v.set()));
                }
                Ok(AppCaps(out))
            }
        }
        d.deserialize_map(V)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FileAsk {
    #[serde(default)] apps: Vec<String>,
    #[serde(default)] sites: Vec<String>,
    #[serde(default)] actions: Vec<String>,
    #[serde(default)] risky: bool,
}

/// Largest policy file accepted by [`PolicyFile::parse`] (256 KiB).
pub const MAX_POLICY_BYTES: usize = 256 * 1024;

impl PolicyFile {
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.len() > MAX_POLICY_BYTES {
            return Err(format!("policy file is too large ({} bytes; the limit is {MAX_POLICY_BYTES})", text.len()));
        }
        // straight into the structs, which refuse an unknown key and a repeated one (a `Value` would keep the last
        // and hide the first); a list `[]` also parses as a struct, so the first character is checked
        if !text.trim_start().starts_with('{') { return Err("not a valid policy file: it must be one JSON object".into()); }
        let f: FileShape = serde_json::from_str(text).map_err(|e| format!("not a valid policy file: {e}"))?;
        let version = f.version.unwrap_or(1);
        if !(1..=POLICY_VERSION).contains(&version) { return Err(format!("policy file version {version} is not understood (this build reads versions 1 and {POLICY_VERSION})")); }
        if f.capabilities.is_some() && version < 2 { return Err("capabilities needs \"version\": 2 (a version 1 file has no capabilities; see docs/policy.md for the migration note)".into()); }
        let clean = |what: &str, v: &[String]| -> Result<(), String> {
            if v.iter().any(|e| e.trim().is_empty() || e.chars().any(char::is_control)) { return Err(format!("{what} has an empty entry or a control character in one")); }
            crate::apps::check_app_entries(what, v)?;
            Ok(())
        };
        if let Some(a) = &f.allow { clean("allow", a)?; }
        clean("deny", &f.deny)?;
        let ask = f.ask.unwrap_or(FileAsk { apps: vec![], sites: vec![], actions: vec![], risky: false });
        let rules = AskRules { apps: ask.apps, sites: ask.sites, actions: ask.actions }.validated().map_err(|e| format!("ask: {e}"))?;
        // a list `[]` also parses as a struct: the capability tables must be objects, as written
        if f.capabilities.is_some() {
            let v: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("not a valid policy file: {e}"))?;
            let c = &v["capabilities"];
            if !c.is_object() || c.get("apps").is_some_and(|a| !a.as_object().is_some_and(|m| m.values().all(serde_json::Value::is_object))) {
                return Err("not a valid policy file: capabilities, capabilities.apps and each app in it must be JSON objects".into());
            }
        }
        let caps = match f.capabilities {
            None => CapRules::default(),
            Some(c) => {
                let global = FileCapSet { read: c.read, act: c.act, input: c.input, foreground: c.foreground, screenshot: c.screenshot, clipboard: c.clipboard, files: c.files }.set();
                CapRules { global, apps: c.apps.0 }.validated()?
            }
        };
        Ok(Self { allow: f.allow, deny: f.deny, ask: rules, risky_ask: ask.risky, foreground: f.foreground, version, caps })
    }
}

impl Policy {
    /// Blocks everything. Use when policy config could not be loaded.
    pub fn broken() -> Self { Self { rules: None } }

    /// Allow every app except those in `deny`.
    pub fn deny(deny: Vec<String>) -> Self { Self::new(None, deny) }

    /// Allow only the apps in `allow`.
    pub fn allow_only(allow: Vec<String>) -> Self { Self::new(Some(allow), vec![]) }

    pub fn new(allow: Option<Vec<String>>, deny: Vec<String>) -> Self {
        Self { rules: Some(Rules { allow, deny, ask: AskRules::default(), caps: CapRules::default() }) }
    }

    /// The same policy with this capability matrix (a broken policy stays broken: it denies every capability).
    pub fn with_capabilities(mut self, caps: CapRules) -> Self {
        if let Some(r) = &mut self.rules { r.caps = caps; }
        self
    }

    /// Whether any per-app capability entry exists (a request whose app is not known cannot be judged against one).
    pub fn has_app_capabilities(&self) -> bool { self.rules.as_ref().is_some_and(|r| r.caps.apps.iter().any(|(_, s)| !s.is_empty())) }

    /// Whether a per-app entry sets one of `caps` (then a request whose app is not known yet cannot be judged on the global value).
    pub fn has_app_entry_for(&self, caps: &[Cap]) -> bool { self.rules.as_ref().is_some_and(|r| r.caps.apps.iter().any(|(_, s)| caps.iter().any(|c| s.get(*c).is_some()))) }

    /// Whether this policy is broken (it blocks everything).
    pub fn is_broken(&self) -> bool { self.rules.is_none() }

    /// The capability rules (none for a broken policy: it denies every capability).
    pub fn capability_rules(&self) -> Option<&CapRules> { self.rules.as_ref().map(|r| &r.caps) }

    /// Whether any capability rule exists (none: every capability is allowed, as in v1, and nothing needs looking up).
    pub fn has_capabilities(&self) -> bool { self.rules.as_ref().is_none_or(|r| !r.caps.is_empty()) }

    /// One capability of an app known by these names (see `caps` for how names are matched). Only the capability rules: the
    /// app rules are `allows_names`, and the caller asks both.
    pub fn capability(&self, cap: Cap, deny_names: &[&str], allow_names: &[&str]) -> CapVerdict {
        match &self.rules {
            None => CapVerdict { cap, decision: Decision::Deny, source: CapSource::Broken },
            Some(r) => r.caps.decide(cap, deny_names, allow_names),
        }
    }

    /// What the app rules and the capability rules say about one capability of an app known by these names, in words (`names`
    /// and `allow_names` as for `allows_names`). Only the words: the decision is `Engine::explain`'s, made with the same functions
    /// the engine judges every call with, so the two cannot drift apart.
    pub fn describe(&self, cap: Cap, names: &[&str], allow_names: &[&str]) -> Vec<String> {
        let mut steps = vec![];
        let Some(r) = &self.rules else {
            steps.push("the policy is broken (not loaded, or not valid): everything is denied".to_string());
            return steps;
        };
        if names.is_empty() {
            steps.push("app rules: this capability belongs to no app (only the global capability value applies)".into());
        } else if let Some(e) = r.deny.iter().find(|a| names.iter().any(|n| folded(a) == folded(n))) {
            steps.push(format!("app rules: deny entry {} matches: deny", shown(e)));
        } else if let Some(e) = self.deny_for_an_instance_of(names).filter(|_| crate::split_instance(names[0]).1.is_none()) {
            steps.push(format!("app rules: deny entry {} is for one instance and the bare name could reach it: deny", shown(e)));
        } else if let Some(list) = &r.allow {
            match allow_names.iter().find(|n| list.iter().any(|a| a == *n)) {
                Some(n) => steps.push(format!("app rules: on the allow-list (as {})", shown(n))),
                None => steps.push("app rules: an allow-list is set and the app is not on it (allowing is exact): deny".into()),
            }
        } else {
            steps.push("app rules: no allow-list, no deny entry matches".into());
        }
        steps.push(format!("capability: {}", r.caps.decide(cap, names, allow_names).rule()));
        steps
    }

    /// The same policy with these `ask` rules (a broken policy stays broken: it blocks everything).
    pub fn with_ask(mut self, mut ask: AskRules) -> Self {
        // however it was built, sites are compared lower-case, bare and in their ASCII form (the command line and the policy
        // file go through `validated` first, which refuses what cannot match; an entry that is not valid is kept as it was
        // written here, and matches nothing)
        ask.sites = ask.sites.into_iter().map(|e| crate::sites::normalize_site_entry(&e).unwrap_or(e)).collect();
        if let Some(r) = &mut self.rules { r.ask = ask; }
        self
    }

    /// The `ask` rules (none for a broken policy: it denies everything, there is nothing to ask).
    pub fn ask_rules(&self) -> Option<&AskRules> { self.rules.as_ref().map(|r| &r.ask) }

    /// Whether any `ask` rule exists (an `ask` in the capability matrix counts).
    pub fn has_ask(&self) -> bool { self.rules.as_ref().is_some_and(|r| !r.ask.is_empty() || r.caps.has_ask()) }

    /// The `ask` entry for an app that goes by these names, if one matches. Generous like a deny: the entry is
    /// compared, folded, with every name given. Only meaningful for an app `allows_names` lets through (deny
    /// beats ask, and an ask never grants).
    pub fn asks_app(&self, names: &[&str]) -> Option<&str> {
        let r = self.rules.as_ref()?;
        r.ask.apps.iter().find(|a| names.iter().any(|n| folded(a) == folded(n))).map(String::as_str)
    }

    /// A bare name reaches whichever instance is running, and a rule written for one instance (`Name#412`) cannot be judged against a
    /// process nobody has looked up. The `deny` entry that would hold the app if it were that instance, for a bare `names`: the caller
    /// refuses the bare name while one exists.
    pub fn deny_for_an_instance_of(&self, names: &[&str]) -> Option<&str> {
        let r = self.rules.as_ref()?;
        r.deny.iter().find(|a| names.iter().any(|n| instance_rule_for_bare(a, n))).map(String::as_str)
    }

    /// The same for an `ask` entry: the bare name is asked about too.
    pub fn ask_for_an_instance_of(&self, names: &[&str]) -> Option<&str> {
        let r = self.rules.as_ref()?;
        r.ask.apps.iter().find(|a| names.iter().any(|n| instance_rule_for_bare(a, n))).map(String::as_str)
    }

    /// Whether this kind of action (see `ASK_KINDS`) is asked about in every app.
    pub fn asks_kind(&self, kind: &str) -> bool {
        self.rules.as_ref().is_some_and(|r| r.ask.actions.iter().any(|a| a == kind))
    }

    /// Whether a web address falls under an `ask` rule for sites: the entry it matches, or, when there are such rules
    /// and the address cannot be read as a plain http(s) address, that it cannot be shown not to match (asked about).
    pub fn asks_site(&self, url: &str) -> SiteAsk<'_> {
        let Some(r) = self.rules.as_ref().filter(|r| !r.ask.sites.is_empty()) else { return SiteAsk::No };
        let Some(host) = crate::sites::host_of(url) else { return SiteAsk::Unreadable };
        match r.ask.sites.iter().find(|e| crate::sites::host_matches(&host, e)) { Some(e) => SiteAsk::Entry(e), None => SiteAsk::No }
    }

    /// Whether there are `ask` rules for sites.
    pub fn has_site_asks(&self) -> bool { self.rules.as_ref().is_some_and(|r| !r.ask.sites.is_empty()) }

    /// Whether this policy limits anything: a broken one, an allow-list, or a deny entry. With none of those
    /// there is nothing to judge a launch against.
    pub fn restricts(&self) -> bool {
        match &self.rules { None => true, Some(r) => r.allow.is_some() || !r.deny.is_empty() }
    }

    /// Whether this policy has an allow-list (so an explicit permission is possible).
    pub fn has_allow_list(&self) -> bool { self.rules.as_ref().is_some_and(|r| r.allow.is_some()) }

    pub fn allows(&self, app: &str) -> bool { self.allows_names(&[app], &[app]) }

    /// Policy for one app known by several names. A deny is checked against ALL of `deny_against`
    /// (every name the app goes by, so a deny written with its display name also stops access by its
    /// process name). An allow-list is checked against `allow_against` only: the name asked for and the
    /// app's own name, never an outer app's or a helper's, so an allow does not reach further than the
    /// user wrote. Denying is generous and allowing is strict: both fail closed.
    pub fn allows_names(&self, deny_against: &[&str], allow_against: &[&str]) -> bool {
        let Some(r) = &self.rules else { return false };
        // no app is called by a name with a NUL or a line break in it, and C code reads such a name only up to
        // the NUL: it is never a name to let through, whatever the lists say
        if deny_against.iter().chain(allow_against).any(|n| n.chars().any(char::is_control)) { return false; }
        // A deny also catches the spellings the system itself accepts for the same app: `open -a textedit`
        // and `TextEdit.app` both start TextEdit. An allow stays exact (allowing is strict).
        if deny_against.iter().any(|n| r.deny.iter().any(|a| folded(a) == folded(n))) {
            return false;
        }
        match &r.allow {
            None => true,
            Some(list) => allow_against.iter().any(|n| list.iter().any(|a| a == n)),
        }
    }
}

/// Every step of one decision (see `Engine::explain`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Explanation { pub cap: Cap, pub decision: Decision, pub steps: Vec<String> }

/// Whether `rule` is written for one instance (`Name#pid`) of the app `name` goes by, and `name` is bare (no `#pid` of its own).
pub(crate) fn instance_rule_for_bare(rule: &str, name: &str) -> bool {
    let (base, pid) = crate::split_instance(rule);
    pid.is_some() && crate::split_instance(name).1.is_none() && folded(base) == folded(name)
}

/// A name as the system might compare app names when it launches or looks one up, and then some:
/// the directory and a trailing `.app` or `.exe` dropped, case ignored, accents and combining marks
/// ignored (a decomposed `Cafe` + accent and a precomposed `Café` are one file name to the file
/// system), full-width letters made plain, and characters that print as nothing removed. Folding is
/// deliberately generous: it is used to catch a name on the deny list, where matching too much only
/// blocks too much. The backends compare names exactly, so a spelling that folds to a denied name but
/// is not that exact name reaches no app; the folding is what keeps a looser launcher from being a way
/// round the list.
pub(crate) fn folded(name: &str) -> String {
    let n = name.trim().trim_end_matches(['/', '\\']);
    let n = n.rsplit(['/', '\\']).next().unwrap_or(n).trim();
    let n = ["app", "exe"].iter().find_map(|ext| {
        let cut = n.len().checked_sub(ext.len() + 1)?;
        (cut > 0 && n.is_char_boundary(cut) && n[cut..].starts_with('.') && n[cut + 1..].eq_ignore_ascii_case(ext)).then(|| &n[..cut])
    }).unwrap_or(n);
    let mut out = String::with_capacity(n.len());
    for c in n.chars() {
        let c = match c {
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c), // full-width ASCII
            c => c,
        };
        let c = ACCENTED.chars().position(|a| a == c).and_then(|i| PLAIN.chars().nth(i)).unwrap_or(c);
        if disappears(c) { continue; }
        out.extend(c.to_lowercase().filter(|l| !disappears(*l)));
    }
    out
}

/// Combining marks, controls and format characters (zero-width, bidi, joiners, tags, variation selectors).
fn disappears(c: char) -> bool {
    c.is_control() || matches!(c as u32,
        0x300..=0x36f | 0xad | 0x61c | 0x115f | 0x1160 | 0x180b..=0x180e | 0x200b..=0x200f | 0x202a..=0x202e
        | 0x2060..=0x2064 | 0x2066..=0x206f | 0x3164 | 0xfe00..=0xfe0f | 0xfeff | 0xffa0 | 0xe0000..=0xe0fff)
}

/// Latin letters with an accent (Latin-1, Latin Extended-A and -B, Latin Extended Additional) and the
/// plain letter each is made of: the two strings line up by position.
const ACCENTED: &str = "ÀÁÂÃÄÅÇÈÉÊËÌÍÎÏÑÒÓÔÕÖÙÚÛÜÝàáâãäåçèéêëìíîïñòóôõöùúûüýÿĀāĂăĄąĆćĈĉĊċČčĎďĒēĔĕĖėĘęĚěĜĝĞğĠġĢģĤĥĨĩĪīĬĭĮįİĴĵĶķĹĺĻļĽľŃńŅņŇňŌōŎŏŐőŔŕŖŗŘřŚśŜŝŞşŠšŢţŤťŨũŪūŬŭŮůŰűŲųŴŵŶŷŸŹźŻżŽžƠơƯưǍǎǏǐǑǒǓǔǕǖǗǘǙǚǛǜǞǟǠǡǦǧǨǩǪǫǬǭǰǴǵǸǹǺǻȀȁȂȃȄȅȆȇȈȉȊȋȌȍȎȏȐȑȒȓȔȕȖȗȘșȚțȞȟȦȧȨȩȪȫȬȭȮȯȰȱȲȳḀḁḂḃḄḅḆḇḈḉḊḋḌḍḎḏḐḑḒḓḔḕḖḗḘḙḚḛḜḝḞḟḠḡḢḣḤḥḦḧḨḩḪḫḬḭḮḯḰḱḲḳḴḵḶḷḸḹḺḻḼḽḾḿṀṁṂṃṄṅṆṇṈṉṊṋṌṍṎṏṐṑṒṓṔṕṖṗṘṙṚṛṜṝṞṟṠṡṢṣṤṥṦṧṨṩṪṫṬṭṮṯṰṱṲṳṴṵṶṷṸṹṺṻṼṽṾṿẀẁẂẃẄẅẆẇẈẉẊẋẌẍẎẏẐẑẒẓẔẕẖẗẘẙẠạẢảẤấẦầẨẩẪẫẬậẮắẰằẲẳẴẵẶặẸẹẺẻẼẽẾếỀềỂểỄễỆệỈỉỊịỌọỎỏỐốỒồỔổỖỗỘộỚớỜờỞởỠỡỢợỤụỦủỨứỪừỬửỮữỰựỲỳỴỵỶỷỸỹ";
const PLAIN: &str = "AAAAAACEEEEIIIINOOOOOUUUUYaaaaaaceeeeiiiinooooouuuuyyAaAaAaCcCcCcCcDdEeEeEeEeEeGgGgGgGgHhIiIiIiIiIJjKkLlLlLlNnNnNnOoOoOoRrRrRrSsSsSsSsTtTtUuUuUuUuUuUuWwYyYZzZzZzOoUuAaIiOoUuUuUuUuUuAaAaGgKkOoOojGgNnAaAaAaEeEeIiIiOoOoRrRrUuUuSsTtHhAaEeOoOoOoOoYyAaBbBbBbCcDdDdDdDdDdEeEeEeEeEeFfGgHhHhHhHhHhIiIiKkKkKkLlLlLlLlMmMmMmNnNnNnNnOoOoOoOoPpPpRrRrRrRrSsSsSsSsSsTtTtTtTtUuUuUuUuUuVvVvWwWwWwWwWwXxXxYyZzZzZzhtwyAaAaAaAaAaAaAaAaAaAaAaAaEeEeEeEeEeEeEeEeIiIiOoOoOoOoOoOoOoOoOoOoOoOoUuUuUuUuUuUuUuYyYyYyYy";

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> { v.iter().map(|x| x.to_string()).collect() }

    #[test]
    fn only_a_policy_with_something_in_it_restricts() {
        assert!(Policy::allow_only(vec![]).has_allow_list() && !Policy::deny(vec!["M".into()]).has_allow_list() && !Policy::broken().has_allow_list());
        assert!(!Policy::deny(vec![]).restricts());
        assert!(Policy::deny(vec!["Mail".into()]).restricts());
        assert!(Policy::allow_only(vec![]).restricts(), "an empty allow-list allows nothing");
        assert!(Policy::allow_only(vec!["A".into()]).restricts());
        assert!(Policy::broken().restricts());
    }

    #[test]
    fn broken_policy_blocks_all() {
        assert!(!Policy::broken().allows("Notes"));
    }

    #[test]
    fn deny_list_blocks_only_listed() {
        let p = Policy::deny(s(&["Mail"]));
        assert!(!p.allows("Mail") && p.allows("Notes"));
    }

    #[test]
    fn allow_list_blocks_everything_else() {
        let p = Policy::allow_only(s(&["TextEdit"]));
        assert!(p.allows("TextEdit") && !p.allows("Mail"));
    }

    #[test]
    fn a_rule_for_one_instance_is_found_for_the_bare_name_only() {
        let d = Policy::deny(s(&["TextEdit#412"]));
        assert_eq!(d.deny_for_an_instance_of(&["TextEdit"]), Some("TextEdit#412"));
        assert_eq!(d.deny_for_an_instance_of(&["textedit.app"]), Some("TextEdit#412"), "folded like a deny");
        assert_eq!(d.deny_for_an_instance_of(&["TextEdit#413"]), None, "an instance is judged by its own rule");
        assert_eq!(d.deny_for_an_instance_of(&["Notes"]), None);
        let a = Policy::new(None, vec![]).with_ask(AskRules { apps: s(&["TextEdit#412"]), ..Default::default() });
        assert_eq!(a.ask_for_an_instance_of(&["TextEdit"]), Some("TextEdit#412"));
        assert_eq!(a.ask_for_an_instance_of(&["TextEdit#413"]), None);
    }

    #[test]
    fn a_deny_catches_other_spellings_of_the_same_app_but_an_allow_stays_exact() {
        let d = Policy::deny(s(&["TextEdit"]));
        for name in ["textedit", "TEXTEDIT", "TextEdit.app", "textedit.APP", " TextEdit "] {
            assert!(!d.allows(name), "{name:?}");
        }
        assert!(d.allows("TextEdit2") && d.allows("Edit") && d.allows(".app"));
        let a = Policy::allow_only(s(&["TextEdit"]));
        assert!(a.allows("TextEdit") && !a.allows("textedit") && !a.allows("TextEdit.app"), "allowing is strict");
        assert!(!Policy::deny(s(&["Mail.app"])).allows("mail"), "a deny written with .app also covers the plain name");
    }

    #[test]
    fn deny_beats_allow() {
        let p = Policy::new(Some(s(&["Mail", "Notes"])), s(&["Mail"]));
        assert!(!p.allows("Mail") && p.allows("Notes"));
    }

    #[test]
    fn a_deny_on_any_name_wins_and_an_allow_only_reaches_the_name_asked_and_the_apps_own() {
        let p = Policy::deny(s(&["Microsoft Teams"]));
        assert!(!p.allows_names(&["MSTeams", "Microsoft Teams"], &["MSTeams", "Microsoft Teams"]), "denied by display name, reached by process name");
        assert!(p.allows_names(&["Notes"], &["Notes"]));
        let a = Policy::allow_only(s(&["Zen"]));
        assert!(a.allows_names(&["zen", "Zen"], &["zen", "Zen"]), "allowed by its own bundle name");
        assert!(!a.allows_names(&["zen"], &["zen"]));
        // an outer app's name is a deny alias but not an allow: a helper inside Zen.app is not Zen
        assert!(!a.allows_names(&["Zen Helper", "Zen", "Zen Helper"], &["Zen Helper", "Zen Helper"]));
        assert!(!Policy::broken().allows_names(&["x"], &["x"]));
        let both = Policy::new(Some(s(&["Zen"])), s(&["zen"]));
        assert!(!both.allows_names(&["zen", "Zen"], &["zen", "Zen"]), "deny beats allow across names");
    }

    fn ask(apps: &[&str], sites: &[&str], actions: &[&str]) -> AskRules { AskRules { apps: s(apps), sites: s(sites), actions: s(actions) } }

    #[test]
    fn ask_rules_change_nothing_about_who_is_allowed() {
        let p = Policy::deny(s(&["Mail"])).with_ask(ask(&["Notes", "Mail"], &[], &[]));
        assert!(!p.allows("Mail") && p.allows("Notes"), "deny still wins and an ask grants nothing");
        let q = Policy::allow_only(s(&["TextEdit"])).with_ask(ask(&["Notes"], &[], &[]));
        assert!(!q.allows("Notes") && q.allows("TextEdit"));
        assert!(!Policy::broken().with_ask(ask(&["Notes"], &[], &[])).has_ask(), "a broken policy stays broken: it has nothing to ask about, it denies");
        assert!(!Policy::deny(vec![]).restricts() && !Policy::deny(vec![]).with_ask(ask(&["Notes"], &[], &[])).restricts(), "an ask is not a restriction (a launch is not held back by it)");
    }

    #[test]
    fn an_ask_on_an_app_is_generous_like_a_deny() {
        let p = Policy::deny(vec![]).with_ask(ask(&["TextEdit"], &[], &[]));
        for name in ["textedit", "TEXTEDIT", "TextEdit.app", " TextEdit ", "T\u{200b}extEdit"] { assert_eq!(p.asks_app(&[name]), Some("TextEdit"), "{name:?}"); }
        assert_eq!(p.asks_app(&["TextEdit2"]), None);
        assert_eq!(p.asks_app(&["Pages", "textedit"]), Some("TextEdit"), "any of the app's names");
    }

    #[test]
    fn sites_match_the_site_and_its_subdomains_and_an_unreadable_address_is_asked_about() {
        let p = Policy::deny(vec![]).with_ask(ask(&[], &["Bank.Example"], &[]));
        assert_eq!(p.asks_site("https://bank.example/x"), SiteAsk::Entry("bank.example"));
        assert_eq!(p.asks_site("https://login.bank.example./"), SiteAsk::Entry("bank.example"));
        assert_eq!(p.asks_site("https://bank.example.evil.net/"), SiteAsk::No);
        assert_eq!(p.asks_site("https://notbank.example/"), SiteAsk::No);
        assert_eq!(p.asks_site("javascript:alert(1)"), SiteAsk::Unreadable);
        assert_eq!(p.asks_site("http://2130706433/"), SiteAsk::Unreadable);
        assert_eq!(Policy::deny(vec![]).asks_site("javascript:alert(1)"), SiteAsk::No, "no site rules, nothing to ask");
    }

    #[test]
    fn the_policy_file_reads_allow_deny_and_ask_and_rejects_anything_it_does_not_know() {
        let f = PolicyFile::parse(r#"{"version":1,"allow":["Mail","TextEdit"],"deny":["Terminal"],"ask":{"apps":["Mail"],"sites":["*.Bank.example"],"actions":["type_text","press_key"],"risky":true}}"#).unwrap();
        assert_eq!(f.allow, Some(s(&["Mail", "TextEdit"])));
        assert_eq!(f.deny, s(&["Terminal"]));
        assert_eq!((f.ask.apps, f.ask.sites, f.ask.actions, f.risky_ask), (s(&["Mail"]), s(&["bank.example"]), s(&["type_text", "press_key"]), true));
        // a file with only what exists today
        let old = PolicyFile::parse(r#"{"deny":["Mail"]}"#).unwrap();
        assert_eq!((old.allow, old.deny, old.ask.is_empty(), old.risky_ask), (None, s(&["Mail"]), true, false));
        assert_eq!(PolicyFile::parse("{}").unwrap(), PolicyFile::default());
        // everything else fails closed: the caller must refuse to start
        for bad in [
            "", "[]", "null", "not json", r#"{"deny":"Mail"}"#, r#"{"allow":[1]}"#, r#"{"alow":["Mail"]}"#, r#"{"ask":["Mail"]}"#,
            r#"{"ask":{"app":["Mail"]}}"#, r#"{"ask":{"apps":"Mail"}}"#, r#"{"ask":{"actions":["type_txt"]}}"#, r#"{"ask":{"risky":"yes"}}"#,
            r#"{"version":3}"#, r#"{"version":0}"#, r#"{"deny":[""]}"#, r#"{"allow":["Mail\n"]}"#, r#"{"ask":{"apps":["  "]}}"#, r#"{"ask":{"sites":[""]}}"#,
            r#"{"deny":["Mail"],"deny":["x"],"extra":1}"#,
        ] {
            assert!(PolicyFile::parse(bad).is_err(), "{bad:?} must not load");
        }
    }

    #[test]
    fn site_entries_that_could_never_match_are_an_error_not_a_rule_about_nothing() {
        // mutation check: stop validating and these load, asking about nothing
        for bad in ["https://bank.example", "bank.example:8443", ".bank.example", "bank.example/login", "bank.example.", "a b"] {
            let r = AskRules { sites: vec![bad.into()], ..Default::default() }.validated();
            assert!(r.is_err(), "{bad:?}");
            assert!(r.unwrap_err().contains(bad.trim()) || bad == "a b", "the error names the entry");
            assert!(PolicyFile::parse(&format!(r#"{{"ask":{{"sites":["{bad}"]}}}}"#)).is_err(), "{bad:?} in a policy file");
        }
        let ok = AskRules { sites: vec!["Bücher.Example".into(), "*.bank.example".into()], ..Default::default() }.validated().unwrap();
        assert_eq!(ok.sites, ["xn--bcher-kva.example", "bank.example"]);
        let p = Policy::deny(vec![]).with_ask(ok);
        assert_eq!(p.asks_site("https://xn--bcher-kva.example/x"), SiteAsk::Entry("xn--bcher-kva.example"));
        assert_eq!(p.asks_site("https://login.bank.example/"), SiteAsk::Entry("bank.example"));
    }

    #[test]
    fn the_policy_file_sets_the_foreground_rule_and_refuses_a_value_it_does_not_know() {
        assert_eq!(PolicyFile::parse(r#"{"foreground":"allow"}"#).unwrap().foreground, Some(ForegroundRule::Allow));
        assert_eq!(PolicyFile::parse(r#"{"foreground":"ask","deny":["Mail"]}"#).unwrap().foreground, Some(ForegroundRule::Ask));
        assert_eq!(PolicyFile::parse(r#"{"foreground":"block"}"#).unwrap().foreground, Some(ForegroundRule::Block));
        assert_eq!(PolicyFile::parse("{}").unwrap().foreground, None, "not set by the file");
        for bad in [r#"{"foreground":"yes"}"#, r#"{"foreground":"Allow"}"#, r#"{"foreground":true}"#, r#"{"foreground":["allow"]}"#, r#"{"foreground":"allow","foreground":"block"}"#] {
            assert!(PolicyFile::parse(bad).is_err(), "{bad:?} must not load");
        }
        assert_eq!(ForegroundRule::default(), ForegroundRule::Block);
        assert_eq!(ForegroundRule::Allow.stricter(ForegroundRule::Ask), ForegroundRule::Ask);
        assert_eq!(ForegroundRule::Block.stricter(ForegroundRule::Allow), ForegroundRule::Block);
        for r in [ForegroundRule::Block, ForegroundRule::Ask, ForegroundRule::Allow] { assert_eq!(ForegroundRule::parse(r.as_str()), Some(r)); }
        assert_eq!(ForegroundRule::parse("on"), None);
        assert!(ForegroundRule::is_bring_forward_detail("TextEdit could not be brought forward (--foreground allow): verify_failed"));
        assert!(!ForegroundRule::is_bring_forward_detail("pointer actions require TextEdit in front"));
    }

    #[test]
    fn a_policy_file_with_a_repeated_key_is_refused_at_any_level() {
        for bad in [
            r#"{"deny":["Mail"],"deny":["Notes"]}"#, r#"{"allow":["A"],"allow":["B"]}"#, r#"{"ask":{"apps":["A"]},"ask":{"apps":["B"]}}"#,
            r#"{"ask":{"apps":["A"],"apps":["B"]}}"#, r#"{"ask":{"risky":true,"risky":false}}"#, r#"{"version":1,"version":1}"#,
            r#"{"extra":1,"extra":2}"#, r#"{"ask":{"sites":[],"sites":["bank.example"]}}"#,
        ] {
            let e = PolicyFile::parse(bad).unwrap_err();
            assert!(e.contains("duplicate") || e.contains("unknown field"), "{bad}: {e}");
        }
        assert!(PolicyFile::parse(r#"{"deny":["Mail"]}"#).is_ok());
    }

    #[test]
    fn every_action_kind_a_person_can_name_is_one_the_engine_can_produce() {
        for k in ASK_KINDS { assert!(AskRules { actions: vec![k.to_string()], ..Default::default() }.validated().is_ok(), "{k}"); }
        assert!(AskRules { actions: vec!["click".into()], ..Default::default() }.validated().unwrap_err().contains("press"), "the error lists what to use");
    }

    #[test]
    fn a_version_2_file_reads_the_capability_matrix_and_a_version_1_file_means_what_it_did() {
        let f = PolicyFile::parse(r#"{"version":2,"deny":["Terminal"],"capabilities":{"screenshot":"ask","clipboard":"deny","read":"allow",
            "apps":{"Mail":{"input":"deny","screenshot":"deny"},"TextEdit":{"files":"allow"}}}}"#).unwrap();
        assert_eq!(f.version, 2);
        assert_eq!((f.caps.global.get(Cap::Screenshot), f.caps.global.get(Cap::Clipboard), f.caps.global.get(Cap::Read), f.caps.global.get(Cap::Act)), (Some(Decision::Ask), Some(Decision::Deny), Some(Decision::Allow), None));
        assert_eq!(f.caps.apps.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["Mail", "TextEdit"], "in the file's order");
        assert_eq!(f.caps.apps[0].1.get(Cap::Input), Some(Decision::Deny));
        // v1, with and without the field: no capabilities, and the same rules as before
        for v1 in [r#"{"deny":["Mail"]}"#, r#"{"version":1,"deny":["Mail"]}"#] {
            let f = PolicyFile::parse(v1).unwrap();
            assert_eq!((f.version, f.caps.is_empty(), f.deny.clone()), (1, true, s(&["Mail"])));
        }
        assert!(PolicyFile::parse(r#"{"version":2}"#).unwrap().caps.is_empty(), "a v2 file without capabilities is a v1 policy");
        for bad in [
            r#"{"capabilities":{"screenshot":"deny"}}"#, r#"{"version":1,"capabilities":{}}"#, // capabilities needs version 2
            r#"{"version":2,"capabilities":{"screenshots":"deny"}}"#, r#"{"version":2,"capabilities":{"screenshot":"no"}}"#,
            r#"{"version":2,"capabilities":{"screenshot":"Deny"}}"#, r#"{"version":2,"capabilities":{"read":"ask"}}"#,
            r#"{"version":2,"capabilities":{"apps":{"Mail":{"read":"ask"}}}}"#, r#"{"version":2,"capabilities":{"apps":{"Mail":{"typing":"deny"}}}}"#,
            r#"{"version":2,"capabilities":{"apps":{"Mail":{"input":"deny"},"Mail":{"input":"allow"}}}}"#,
            r#"{"version":2,"capabilities":{"apps":{"":{"input":"deny"}}}}"#, r#"{"version":2,"capabilities":{"apps":["Mail"]}}"#,
            r#"{"version":2,"capabilities":{"input":"deny","input":"allow"}}"#, r#"{"version":2,"capabilities":{"apps":{"Mail":{"act":"deny","act":"allow"}}}}"#,
            r#"{"version":2,"capabilities":{"apps":{"TextEdit":{"clipboard":"allow"}}}}"#, // the clipboard belongs to no app
            r#"{"version":2,"capabilities":[]}"#, r#"{"version":2,"capabilities":{"apps":{"Mail":[]}}}"#,
        ] {
            assert!(PolicyFile::parse(bad).is_err(), "{bad} must not load");
        }
    }

    fn caps_policy(file: &str) -> Policy {
        let f = PolicyFile::parse(file).unwrap();
        Policy::new(f.allow, f.deny).with_ask(f.ask).with_capabilities(f.caps)
    }

    #[test]
    fn a_capability_ask_counts_as_an_ask_and_a_broken_policy_denies_every_capability() {
        let p = caps_policy(r#"{"version":2,"capabilities":{"screenshot":"ask"}}"#);
        assert!(p.has_ask() && p.has_capabilities());
        assert!(!caps_policy(r#"{"version":2,"capabilities":{"screenshot":"deny"}}"#).has_ask());
        assert!(!Policy::deny(vec![]).has_capabilities(), "no rules: nothing to look up");
        assert!(Policy::broken().has_capabilities());
        for c in crate::caps::CAPS { assert_eq!(Policy::broken().capability(c, &["A"], &["A"]).decision, Decision::Deny, "{c}"); }
        assert!(!Policy::broken().with_capabilities(CapRules { global: CapSet::default().with(Cap::Read, Decision::Allow), apps: vec![] }).allows("A"), "a broken policy stays broken");
    }

    #[test]
    fn empty_allow_list_blocks_all() {
        assert!(!Policy::allow_only(vec![]).allows("Notes"));
    }

    #[test]
    fn an_instance_with_a_leading_zero_in_its_pid_is_refused_not_a_rule_about_nothing() {
        // mutation check: drop `unmatchable_instance` from the file's lists, ask.apps or capabilities.apps and that case loads
        for body in [r#"{"deny":["App#0412"]}"#, r#"{"allow":["App#0412"]}"#, r#"{"ask":{"apps":["App#0412"]}}"#,
                     r#"{"version":2,"capabilities":{"apps":{"App#0412":{"input":"deny"}}}}"#, r#"{"deny":["App#0"]}"#] {
            let e = PolicyFile::parse(body).unwrap_err();
            assert!(e.contains("leading zero"), "{body}: {e}");
        }
        for body in [r#"{"deny":["App#4294967296"]}"#, r#"{"allow":["App#４１２"]}"#, r#"{"deny":["App#4１2"]}"#, r#"{"deny":["App#๔๑๒"]}"#, r#"{"ask":{"apps":["App#99999999999"]}}"#] {
            let e = PolicyFile::parse(body).unwrap_err();
            assert!(e.contains("matches no app"), "{body}: {e}");
        }
        // the flags are held to the same (mutation check: drop the check from `PolicyFlags::with_file`)
        for flags in [crate::PolicyFlags { deny: vec!["App#0412".into()], ..Default::default() }, crate::PolicyFlags { allow: Some(vec!["App#４１２".into()]), ..Default::default() }] {
            assert!(flags.with_file(None).unwrap_err().contains("matches no app"), "{flags:?}");
        }
        assert!(PolicyFile::parse(r#"{"deny":["App#0412"]}"#).unwrap_err().contains("App#412"), "says how to write it");
        for body in [r#"{"deny":["Album #Ⅱ"]}"#, r#"{"allow":["Mix #½"]}"#, r#"{"ask":{"apps":["Level #²"]}}"#, r#"{"deny":["App#412"]}"#, r#"{"deny":["App#4294967295"]}"#, r#"{"allow":["C#"]}"#, r#"{"ask":{"apps":["Notes#7"]}}"#, r#"{"deny":["Build #0 tool"]}"#] {
            assert!(PolicyFile::parse(body).is_ok(), "{body}");
        }
    }
}
