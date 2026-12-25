//! Record-by-watching (R7.9): turn accessibility change events into an unreviewed draft recipe.
//!
//! Rules kept here (every one with tests):
//! - **No secrets or recorded values in the draft:** password and secure fields (`AXSecureTextField` or
//!   text fields labelled password/passcode) are dropped completely, and text field value changes replace
//!   the value with a `{{param}}` placeholder and a `[params.<name>]` declaration with no `default`.
//! - **Never by recorded `id`:** every step targets its element by `role` (and `title`), and only when
//!   that target resolves uniquely by role, title and ancestors in the UI tree. Anything ambiguous or
//!   unresolvable is dropped and explained in the header comment.
//! - **Secure by the backend's word too:** an event the backend marks [`Event::secure`] (a macOS field with the
//!   `AXSecureTextField` subrole, AT-SPI `password text` or an entry showing only bullets, UI Automation `IsPassword`)
//!   is dropped whatever its role and title say: on every real backend a password field is an `AXTextField`.
//! - **Uniqueness only on a whole read:** a read that was only part of the app (nodes cut by a depth or size limit, a
//!   dialog scope, a visible-rows note) never makes a target unique; the step is dropped and the header says why.
//!   `deskhand record` reads with menus, which on every backend means no off-screen pruning and no dialog scope.
//! - **A short, bounded header:** a real event stream is noisy (every scroll is a `value_changed`), so drops of the same
//!   kind on the same element are counted on one line, and at most [`MAX_DROP_LINES`] distinct lines are listed.
//! - **Validates before returning:** the output TOML is parsed with [`Recipe::parse`] so it always passes
//!   `deskhand recipe validate`. Nothing is ever run.
use crate::from_trace::{esc, partial};
use crate::recipe::valid_recipe_name;
use crate::template::valid_param_name;
use crate::{safe_inline, Recipe, MAX_PARAMS, MAX_STEPS};
use deskhand_core::{long_role, Event, EventKind, Node, INTERACTIVE_ROLES};
use std::collections::BTreeSet;
use std::path::Path;

/// Result of converting observed events into a draft recipe.
#[derive(Debug, Clone)]
pub struct RecordedDraft {
    pub toml: String,
    pub recipe: Recipe,
    pub dropped: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DraftStep {
    Focus {
        role: String,
        title: Option<String>,
    },
    SetValue {
        role: String,
        title: Option<String>,
        param: String,
    },
    Press {
        role: String,
        title: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DraftParam {
    name: String,
    description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    role: String,
    title: Option<String>,
}

enum DropWhy {
    Secure,
    NoTree,
    NotInTree,
    Ambiguous(usize),
    BadLabel,
    Partial,
}

/// At most this many distinct dropped-event lines are kept for the header; the rest are only counted.
pub const MAX_DROP_LINES: usize = 50;

/// One line of the dropped-events list: the first event it happened to, and how many more were like it.
#[derive(Debug, Clone)]
struct DropLine {
    first: usize,
    /// `kind role "title"` (never a value).
    what: String,
    reason: String,
    count: usize,
    /// Overflow notices only: how many events the stream said it lost, summed.
    lost: u64,
}

impl DropLine {
    fn line(&self) -> String {
        if self.what == "overflow" {
            let mut s = format!("event {} (overflow): {} event(s) dropped by the event stream", self.first, self.lost);
            if self.count > 1 {
                s.push_str(&format!(" (over {} overflow notices)", self.count));
            }
            return s;
        }
        let mut s = format!("event {} ({}): {}", self.first, self.what, self.reason);
        if self.count > 1 {
            s.push_str(&format!(" (and {} more like it)", self.count - 1));
        }
        s
    }
}

/// Derive a valid recipe name (`a-z 0-9 - _`, 1..=64 chars) from an output file path stem.
pub fn derive_recipe_name(path: &Path) -> String {
    let raw = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut out = String::new();
    for c in raw.chars() {
        let lc = c.to_ascii_lowercase();
        if matches!(lc, 'a'..='z' | '0'..='9' | '-' | '_') {
            if out.is_empty() && matches!(lc, '-' | '_') {
                continue;
            }
            out.push(lc);
            if out.len() >= 64 {
                break;
            }
        } else if !out.is_empty() && !out.ends_with('-') && out.len() < 63 {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if valid_recipe_name(&out) {
        out
    } else {
        "draft".to_string()
    }
}

/// Stateful converter from a live or scripted accessibility event stream into a draft recipe.
pub struct DraftRecorder {
    name: String,
    app: String,
    tree: Option<Node>,
    events_seen: usize,
    steps: Vec<DraftStep>,
    params: Vec<DraftParam>,
    used_params: BTreeSet<String>,
    drops: Vec<DropLine>,
    /// Drops past [`MAX_DROP_LINES`] distinct lines: counted, not listed.
    unlisted: usize,
}

impl DraftRecorder {
    pub fn new(name: &str, app: &str, tree: Option<Node>) -> Result<Self, String> {
        if !valid_recipe_name(name) {
            return Err(format!(
                "recipe name {name:?} is not valid: use 1 to 64 lowercase letters, digits, `-` or `_`, starting with a letter or digit"
            ));
        }
        crate::check_app(app).map_err(|e| e.to_string())?;
        Ok(Self {
            name: name.to_string(),
            app: app.to_string(),
            tree,
            events_seen: 0,
            steps: vec![],
            params: vec![],
            used_params: BTreeSet::new(),
            drops: vec![],
            unlisted: 0,
        })
    }

    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// The dropped-events list as the header will show it.
    pub fn dropped(&self) -> Vec<String> {
        let mut v: Vec<String> = self.drops.iter().map(DropLine::line).collect();
        if self.unlisted > 0 {
            v.push(format!(
                "{} more dropped event(s) not listed (only {MAX_DROP_LINES} distinct lines are kept)",
                self.unlisted
            ));
        }
        v
    }

    /// Observe one event, refreshing the UI tree on demand when an element is missing or stale.
    pub fn observe(&mut self, ev: &Event, refresh: &mut dyn FnMut() -> Option<Node>) {
        self.events_seen += 1;
        let idx = self.events_seen;

        if ev.kind == EventKind::Overflow {
            self.drop_lost(idx, ev.dropped.unwrap_or(0));
            return;
        }
        if !ev.app.is_empty() && ev.app != self.app {
            self.drop_as(
                idx,
                format!("{} on {}", kind_name(ev.kind), safe_inline(&ev.app)),
                "event belongs to another app",
            );
            return;
        }
        if matches!(
            ev.kind,
            EventKind::WindowCreated | EventKind::TitleChanged | EventKind::ElementDestroyed
        ) {
            self.drop_note(idx, ev, "informational event, not mapped to a step");
            return;
        }
        // Check password/secure fields on the raw event first so nothing about them is ever kept: the backend's own
        // word (`secure`) first, since on every real backend a password field is an `AXTextField`, then role and title.
        if ev.secure
            || is_password_or_secure(
                ev.role.as_deref().unwrap_or(""),
                ev.title.as_deref().unwrap_or(""),
            )
        {
            self.drop_note(idx, ev, "password or secure field dropped");
            return;
        }

        let target = match resolve_target(ev, &mut self.tree, refresh) {
            Ok(t) => t,
            Err(why) => {
                let reason = match why {
                    DropWhy::Secure => "password or secure field dropped".to_string(),
                    DropWhy::NoTree => {
                        "cannot re-resolve element without a readable UI tree".to_string()
                    }
                    DropWhy::NotInTree => {
                        "element is not uniquely present in the UI tree".to_string()
                    }
                    DropWhy::Ambiguous(n) => {
                        format!("cannot be uniquely re-resolved by role, title and ancestors ({n} matches)")
                    }
                    DropWhy::BadLabel => {
                        "element role or title contains control or invisible characters".to_string()
                    }
                    DropWhy::Partial => "the read of the app was only part of it (nodes cut by a depth or size limit, or a dialog scope), so a unique match cannot be trusted".to_string(),
                };
                self.drop_note(idx, ev, &reason);
                return;
            }
        };

        match ev.kind {
            EventKind::FocusChanged => {
                if !is_focusable_control(&target.role) {
                    self.drop_note(idx, ev, "container or non-control focus change not mapped");
                    return;
                }
                let step = DraftStep::Focus {
                    role: target.role,
                    title: target.title,
                };
                if self.steps.last() == Some(&step) {
                    return;
                }
                if self.steps.len() >= MAX_STEPS {
                    self.drop_note(idx, ev, &format!("exceeds {MAX_STEPS}-step recipe limit"));
                    return;
                }
                self.steps.push(step);
            }
            EventKind::ValueChanged => {
                if is_text_role(&target.role) {
                    if let Some(DraftStep::SetValue { role, title, .. }) = self.steps.last() {
                        if role == &target.role && title == &target.title {
                            // Consecutive edits in the same field collapse into one `set_value` step.
                            return;
                        }
                    }
                    self.drop_focus_on(&target);
                    if self.steps.len() >= MAX_STEPS {
                        self.drop_note(idx, ev, &format!("exceeds {MAX_STEPS}-step recipe limit"));
                        return;
                    }
                    // A field edited again later (after another field) asks for the same value: one parameter per field.
                    let param = match self.param_of(&target) {
                        Some(p) => p,
                        None => {
                            if self.params.len() >= MAX_PARAMS {
                                self.drop_note(idx, ev, &format!("exceeds {MAX_PARAMS}-parameter recipe limit"));
                                return;
                            }
                            let param = self.alloc_param(target.title.as_deref(), &target.role);
                            let desc = param_description(&target.role, target.title.as_deref());
                            self.params.push(DraftParam {
                                name: param.clone(),
                                description: desc,
                            });
                            param
                        }
                    };
                    self.steps.push(DraftStep::SetValue {
                        role: target.role,
                        title: target.title,
                        param,
                    });
                } else if is_pressable_role(&target.role) {
                    self.drop_focus_on(&target);
                    if self.steps.len() >= MAX_STEPS {
                        self.drop_note(idx, ev, &format!("exceeds {MAX_STEPS}-step recipe limit"));
                        return;
                    }
                    self.steps.push(DraftStep::Press {
                        role: target.role,
                        title: target.title,
                    });
                } else {
                    self.drop_note(idx, ev, "value change on non-input role not mapped");
                }
            }
            _ => {}
        }
    }

    fn drop_note(&mut self, idx: usize, ev: &Event, reason: &str) {
        self.drop_as(idx, describe_event(ev), reason);
    }

    /// Record a dropped event: counted on the line of an earlier drop of the same kind, element and reason.
    fn drop_as(&mut self, idx: usize, what: String, reason: &str) {
        let (what, reason) = (safe_inline(&what), safe_inline(reason));
        if let Some(d) = self.drops.iter_mut().find(|d| d.what == what && d.reason == reason) {
            d.count += 1;
        } else if self.drops.len() < MAX_DROP_LINES {
            self.drops.push(DropLine { first: idx, what, reason, count: 1, lost: 0 });
        } else {
            self.unlisted += 1;
        }
    }

    fn drop_lost(&mut self, idx: usize, lost: u64) {
        if let Some(d) = self.drops.iter_mut().find(|d| d.what == "overflow") {
            d.count += 1;
            d.lost = d.lost.saturating_add(lost);
        } else if self.drops.len() < MAX_DROP_LINES {
            self.drops.push(DropLine { first: idx, what: "overflow".into(), reason: String::new(), count: 1, lost });
        } else {
            self.unlisted += 1;
        }
    }

    /// A focus step right before an edit or press of the same element is what the edit or press itself does: drop it.
    fn drop_focus_on(&mut self, target: &Target) {
        if let Some(DraftStep::Focus { role, title }) = self.steps.last() {
            if role == &target.role && title == &target.title {
                self.steps.pop();
            }
        }
    }

    /// The parameter an earlier `set_value` of this element already asked for.
    fn param_of(&self, target: &Target) -> Option<String> {
        self.steps.iter().find_map(|s| match s {
            DraftStep::SetValue { role, title, param } if role == &target.role && title == &target.title => {
                Some(param.clone())
            }
            _ => None,
        })
    }

    fn alloc_param(&mut self, title: Option<&str>, role: &str) -> String {
        let base = param_base(title, role);
        let mut candidate = base.clone();
        let mut suffix = 2usize;
        while !self.used_params.insert(candidate.clone()) {
            let tag = format!("_{suffix}");
            let max_prefix = 32usize.saturating_sub(tag.len());
            let prefix: String = base.chars().take(max_prefix).collect();
            candidate = format!("{prefix}{tag}");
            suffix += 1;
        }
        candidate
    }

    /// Build and validate the final draft recipe TOML. Fails if zero steps could be mapped.
    pub fn finish(self) -> Result<RecordedDraft, String> {
        let dropped = self.dropped();
        if self.steps.is_empty() {
            let detail = if dropped.is_empty() {
                "no events were observed".to_string()
            } else {
                format!("dropped: {}", dropped.join("; "))
            };
            return Err(format!(
                "no recordable recipe steps were observed ({detail})"
            ));
        }

        let mut toml = String::new();
        toml.push_str("# UNREVIEWED DRAFT RECIPE — generated by `deskhand record` from accessibility events.\n");
        toml.push_str("# Review every step and parameter carefully before running (`deskhand recipe validate` and `--dry-run`).\n");
        toml.push_str("#\n");
        if dropped.is_empty() {
            toml.push_str("# Dropped events: none\n");
        } else {
            toml.push_str("# Dropped events:\n");
            for d in &dropped {
                toml.push_str(&format!("# - {}\n", safe_inline(d)));
            }
        }
        toml.push('\n');

        let desc_raw = format!(
            "Unreviewed draft recipe recorded from {} ({} step{}). Review before running.",
            safe_inline(&self.app),
            self.steps.len(),
            if self.steps.len() == 1 { "" } else { "s" }
        );
        let desc: String = desc_raw.chars().take(500).collect();

        toml.push_str(&format!("name = {}\n", esc(&self.name)));
        toml.push_str(&format!("description = {}\n", esc(&desc)));
        toml.push_str(&format!("app = {}\n", esc(&self.app)));

        for p in &self.params {
            toml.push_str(&format!(
                "\n[params.{}]\ntype = \"string\"\ndescription = {}\nmax_len = 2000\n",
                p.name,
                esc(&p.description)
            ));
        }

        for step in &self.steps {
            match step {
                DraftStep::Focus { role, title } => {
                    toml.push_str("\n[[steps]]\ntool = \"perform\"\n");
                    toml.push_str(&format!("role = {}\n", esc(role)));
                    if let Some(t) = title {
                        toml.push_str(&format!("title = {}\n", esc(t)));
                    }
                    toml.push_str("verb = \"focus\"\n");
                }
                DraftStep::SetValue { role, title, param } => {
                    toml.push_str("\n[[steps]]\ntool = \"set_value\"\n");
                    toml.push_str(&format!("role = {}\n", esc(role)));
                    if let Some(t) = title {
                        toml.push_str(&format!("title = {}\n", esc(t)));
                    }
                    toml.push_str(&format!("text = {}\n", esc(&format!("{{{{{param}}}}}"))));
                }
                DraftStep::Press { role, title } => {
                    toml.push_str("\n[[steps]]\ntool = \"press\"\n");
                    toml.push_str(&format!("role = {}\n", esc(role)));
                    if let Some(t) = title {
                        toml.push_str(&format!("title = {}\n", esc(t)));
                    }
                }
            }
        }

        let recipe = Recipe::parse(&toml)
            .map_err(|e| format!("generated draft failed recipe validation: {e}"))?;
        Ok(RecordedDraft {
            toml,
            recipe,
            dropped,
        })
    }
}

/// Convenience helper for turning a scripted slice of events against a UI tree into a validated draft recipe.
pub fn draft_from_events(
    name: &str,
    app: &str,
    tree: Option<&Node>,
    events: &[Event],
) -> Result<RecordedDraft, String> {
    let mut rec = DraftRecorder::new(name, app, tree.cloned())?;
    let mut no_refresh = || None;
    for ev in events {
        rec.observe(ev, &mut no_refresh);
    }
    rec.finish()
}

fn kind_name(k: EventKind) -> &'static str {
    match k {
        EventKind::WindowCreated => "window_created",
        EventKind::FocusChanged => "focus_changed",
        EventKind::ValueChanged => "value_changed",
        EventKind::TitleChanged => "title_changed",
        EventKind::ElementDestroyed => "element_destroyed",
        EventKind::Overflow => "overflow",
    }
}

/// Describe an event without ever including its `value`.
fn describe_event(ev: &Event) -> String {
    let mut s = kind_name(ev.kind).to_string();
    if let Some(r) = &ev.role {
        s.push(' ');
        s.push_str(&safe_inline(r));
    }
    if let Some(t) = &ev.title {
        if !t.is_empty() {
            s.push_str(&format!(" \"{}\"", safe_inline(t)));
        }
    }
    s
}

/// Same password/secure classification as `deskhand_core::tree::hides_value`:
/// any role naming `secure` or `password`, or any text control titled `password` or `passcode`.
fn is_password_or_secure(role: &str, title: &str) -> bool {
    let r = role.to_ascii_lowercase();
    if r.contains("secure") || r.contains("password") {
        return true;
    }
    let takes_text = r.contains("textfield")
        || r.contains("textarea")
        || r.contains("searchfield")
        || r.contains("combobox");
    takes_text && {
        let t = title.to_ascii_lowercase();
        t.contains("password") || t.contains("passcode")
    }
}

fn is_text_role(role: &str) -> bool {
    matches!(
        role,
        "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField"
    )
}

fn is_pressable_role(role: &str) -> bool {
    matches!(
        role,
        "AXButton"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXSwitch"
            | "AXMenuItem"
            | "AXTab"
            | "AXDisclosureTriangle"
    )
}

fn is_focusable_control(role: &str) -> bool {
    INTERACTIVE_ROLES.contains(&role)
        || matches!(
            role,
            "AXSwitch" | "AXTab" | "AXDisclosureTriangle" | "AXRow" | "AXCell"
        )
}

type Above = Vec<(String, String)>;

fn at_id<'a>(tree: &'a Node, id: &str) -> Option<(&'a Node, Above)> {
    fn go<'a>(n: &'a Node, id: &str, path: &mut Above) -> Option<(&'a Node, Above)> {
        if n.id == id {
            return Some((n, path.clone()));
        }
        path.push((n.role.clone(), n.title.clone()));
        let found = n.children.iter().find_map(|c| go(c, id, path));
        path.pop();
        found
    }
    go(tree, id, &mut vec![])
}

fn look_alikes<'a>(
    tree: &'a Node,
    role: &str,
    title: &str,
    above: Option<&Above>,
) -> Vec<&'a Node> {
    fn go<'a>(
        n: &'a Node,
        role: &str,
        title: &str,
        want: Option<&Above>,
        path: &mut Above,
        out: &mut Vec<&'a Node>,
    ) {
        if n.role == role && n.title == title && want.is_none_or(|w| w == path) {
            out.push(n);
        }
        path.push((n.role.clone(), n.title.clone()));
        for c in &n.children {
            go(c, role, title, want, path, out);
        }
        path.pop();
    }
    let mut out = vec![];
    go(tree, role, title, above, &mut vec![], &mut out);
    out
}

fn all_by_role<'a>(tree: &'a Node, role: &str) -> Vec<&'a Node> {
    fn go<'a>(n: &'a Node, role: &str, out: &mut Vec<&'a Node>) {
        if n.role == role {
            out.push(n);
        }
        for c in &n.children {
            go(c, role, out);
        }
    }
    let mut out = vec![];
    go(tree, role, &mut out);
    out
}

fn resolve_target(
    ev: &Event,
    cached_tree: &mut Option<Node>,
    refresh: &mut dyn FnMut() -> Option<Node>,
) -> Result<Target, DropWhy> {
    if cached_tree.is_none() {
        *cached_tree = refresh();
    }
    if cached_tree.is_none() {
        return Err(DropWhy::NoTree);
    }

    if let Some(id) = ev.id.as_deref() {
        let needs_refresh = match cached_tree.as_ref().and_then(|t| at_id(t, id)) {
            None => true,
            Some((n, _)) => ev
                .role
                .as_deref()
                .is_some_and(|r| long_role(r) != n.role),
        };
        if needs_refresh {
            if let Some(fresh) = refresh() {
                *cached_tree = Some(fresh);
            }
        }
        let tree = cached_tree.as_ref().ok_or(DropWhy::NoTree)?;
        let (node, above) = at_id(tree, id).ok_or(DropWhy::NotInTree)?;
        if is_password_or_secure(&node.role, &node.title) {
            return Err(DropWhy::Secure);
        }
        if partial(tree) {
            return Err(DropWhy::Partial);
        }
        // Verify uniqueness both with ancestors (exact match in tree) and by role(+title),
        // because recipe steps carry role and title rather than ancestor chains.
        let by_ancestors = look_alikes(tree, &node.role, &node.title, Some(&above)).len();
        if by_ancestors != 1 {
            return Err(DropWhy::Ambiguous(by_ancestors));
        }
        return check_unique_node(tree, node);
    }

    // No recorded id: require a role and resolve uniquely by role (+ title) in the tree.
    let role = long_role(ev.role.as_deref().ok_or(DropWhy::NotInTree)?);
    let tree = cached_tree.as_ref().ok_or(DropWhy::NoTree)?;
    let matches = match ev.title.as_deref().filter(|t| !t.is_empty()) {
        Some(t) => tree.all_matching(&role, t),
        None => all_by_role(tree, &role),
    };
    if matches.len() != 1 {
        return Err(if matches.is_empty() {
            DropWhy::NotInTree
        } else {
            DropWhy::Ambiguous(matches.len())
        });
    }
    let node = matches[0];
    if is_password_or_secure(&node.role, &node.title) {
        return Err(DropWhy::Secure);
    }
    if partial(tree) {
        return Err(DropWhy::Partial);
    }
    check_unique_node(tree, node)
}

fn check_unique_node(tree: &Node, node: &Node) -> Result<Target, DropWhy> {
    if !crate::is_plain(&node.role) || !crate::is_plain(&node.title) {
        return Err(DropWhy::BadLabel);
    }
    if node.title.is_empty() {
        let count = all_by_role(tree, &node.role).len();
        if count != 1 {
            return Err(DropWhy::Ambiguous(count));
        }
        Ok(Target {
            role: node.role.clone(),
            title: None,
        })
    } else {
        let count = tree.all_matching(&node.role, &node.title).len();
        if count != 1 {
            return Err(DropWhy::Ambiguous(count));
        }
        Ok(Target {
            role: node.role.clone(),
            title: Some(node.title.clone()),
        })
    }
}

fn param_base(title: Option<&str>, role: &str) -> String {
    let raw = title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| role.strip_prefix("AX").unwrap_or(role));
    let mut out = String::new();
    for c in raw.chars() {
        let lc = c.to_ascii_lowercase();
        if matches!(lc, 'a'..='z' | '0'..='9' | '_') {
            if out.is_empty() && lc.is_ascii_digit() {
                out.push('p');
                out.push('_');
            }
            out.push(lc);
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
        if out.len() >= 28 {
            break;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if valid_param_name(&out) {
        out
    } else {
        "value".to_string()
    }
}

fn param_description(role: &str, title: Option<&str>) -> String {
    let s = match title {
        Some(t) => format!("Value for {} \"{}\"", safe_inline(role), safe_inline(t)),
        None => format!("Value for {}", safe_inline(role)),
    };
    s.chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form_tree() -> Node {
        Node::new("", "AXApplication")
            .with_title("DemoApp")
            .with_children(vec![Node::new("0", "AXWindow").with_title("Sign In").with_children(vec![
                Node::new("0.0", "AXTextField").with_title("Email"),
                Node::new("0.1", "AXSecureTextField").with_title("Password"),
                Node::new("0.2", "AXTextField").with_title("Passcode"),
                Node::new("0.3", "AXTextField").with_title("Notes"),
                Node::new("0.4", "AXButton").with_title("Submit"),
                Node::new("0.5", "AXButton").with_title("Help"),
                Node::new("0.6", "AXButton").with_title("Help"),
            ])])
    }

    #[test]
    fn scripted_events_produce_exact_draft_drop_passwords_and_ambiguous_targets_and_omit_secrets() {
        let secret_str = "sk-live-super-secret-987654321";
        let pw_secret = "hunter2-never-saved";
        let events = vec![
            Event::new("DemoApp", EventKind::WindowCreated)
                .with_id("0")
                .with_role("AXWindow")
                .with_title("Sign In"),
            Event::new("DemoApp", EventKind::FocusChanged)
                .with_id("0.0")
                .with_role("AXTextField")
                .with_title("Email"),
            Event::new("DemoApp", EventKind::ValueChanged)
                .with_id("0.0")
                .with_role("AXTextField")
                .with_title("Email")
                .with_value("a"),
            Event::new("DemoApp", EventKind::ValueChanged)
                .with_id("0.0")
                .with_role("AXTextField")
                .with_title("Email")
                .with_value("alice@example.com"),
            Event::new("DemoApp", EventKind::FocusChanged)
                .with_id("0.1")
                .with_role("AXSecureTextField")
                .with_title("Password"),
            Event::new("DemoApp", EventKind::ValueChanged)
                .with_id("0.1")
                .with_role("AXSecureTextField")
                .with_title("Password")
                .with_value(pw_secret),
            Event::new("DemoApp", EventKind::ValueChanged)
                .with_id("0.2")
                .with_role("AXTextField")
                .with_title("Passcode")
                .with_value("123456"),
            Event::new("DemoApp", EventKind::ValueChanged)
                .with_id("0.3")
                .with_role("AXTextField")
                .with_title("Notes")
                .with_value(secret_str),
            Event::new("DemoApp", EventKind::ValueChanged)
                .with_id("0.5")
                .with_role("AXButton")
                .with_title("Help"),
            Event::new("DemoApp", EventKind::ValueChanged)
                .with_id("0.4")
                .with_role("AXButton")
                .with_title("Submit"),
        ];

        let draft = draft_from_events("demo-draft", "DemoApp", Some(&form_tree()), &events).unwrap();

        let expected = "\
# UNREVIEWED DRAFT RECIPE — generated by `deskhand record` from accessibility events.
# Review every step and parameter carefully before running (`deskhand recipe validate` and `--dry-run`).
#
# Dropped events:
# - event 1 (window_created AXWindow \"Sign In\"): informational event, not mapped to a step
# - event 5 (focus_changed AXSecureTextField \"Password\"): password or secure field dropped
# - event 6 (value_changed AXSecureTextField \"Password\"): password or secure field dropped
# - event 7 (value_changed AXTextField \"Passcode\"): password or secure field dropped
# - event 9 (value_changed AXButton \"Help\"): cannot be uniquely re-resolved by role, title and ancestors (2 matches)

name = \"demo-draft\"
description = \"Unreviewed draft recipe recorded from DemoApp (3 steps). Review before running.\"
app = \"DemoApp\"

[params.email]
type = \"string\"
description = \"Value for AXTextField \\\"Email\\\"\"
max_len = 2000

[params.notes]
type = \"string\"
description = \"Value for AXTextField \\\"Notes\\\"\"
max_len = 2000

[[steps]]
tool = \"set_value\"
role = \"AXTextField\"
title = \"Email\"
text = \"{{email}}\"

[[steps]]
tool = \"set_value\"
role = \"AXTextField\"
title = \"Notes\"
text = \"{{notes}}\"

[[steps]]
tool = \"press\"
role = \"AXButton\"
title = \"Submit\"
";
        assert_eq!(draft.toml, expected);
        assert!(!draft.toml.contains(secret_str));
        assert!(!draft.toml.contains(pw_secret));
        assert!(!draft.toml.contains("alice@example.com"));
        assert!(!draft.toml.contains("123456"));
        assert!(!draft.toml.contains("id ="));
        assert!(!draft.toml.contains("default ="));
        // Validates cleanly as a real recipe.
        let reparsed = Recipe::parse(&draft.toml).unwrap();
        // the focus on Email right before its edit is what the edit does: no step of its own
        assert_eq!(reparsed.steps.len(), 3);
        assert_eq!(reparsed.params.len(), 2);
    }

    #[test]
    fn duplicate_titles_in_different_containers_are_dropped_even_when_ancestors_differ() {
        let tree = Node::new("", "AXApplication").with_title("App").with_children(vec![
            Node::new("0", "AXWindow").with_title("Checkout").with_children(vec![
                Node::new("0.0", "AXGroup").with_title("Billing").with_children(vec![
                    Node::new("0.0.0", "AXTextField").with_title("Street"),
                ]),
                Node::new("0.1", "AXGroup").with_title("Shipping").with_children(vec![
                    Node::new("0.1.0", "AXTextField").with_title("Street"),
                ]),
                Node::new("0.2", "AXButton").with_title("Continue"),
            ]),
        ]);
        let events = vec![
            Event::new("App", EventKind::ValueChanged)
                .with_id("0.1.0")
                .with_role("AXTextField")
                .with_title("Street")
                .with_value("123 Main"),
            Event::new("App", EventKind::ValueChanged)
                .with_id("0.2")
                .with_role("AXButton")
                .with_title("Continue"),
        ];
        let draft = draft_from_events("checkout", "App", Some(&tree), &events).unwrap();
        assert_eq!(draft.recipe.steps.len(), 1);
        assert_eq!(draft.recipe.steps[0].tool, "press");
        assert!(draft.dropped.iter().any(|d| d.contains("Street") && d.contains("2 matches")));
    }

    #[test]
    fn untitled_unique_role_resolves_without_title_and_hostile_title_cannot_break_comments() {
        let tree = Node::new("", "AXApplication").with_title("App").with_children(vec![
            Node::new("0", "AXWindow").with_title("Doc").with_children(vec![
                Node::new("0.0", "AXTextArea"),
                Node::new("0.1", "AXButton").with_title("Evil\n[[steps]]\ntool = \"quit_app\""),
                Node::new("0.2", "AXButton").with_title("Evil\n[[steps]]\ntool = \"quit_app\""),
            ]),
        ]);
        let events = vec![
            Event::new("App", EventKind::ValueChanged)
                .with_id("0.1")
                .with_role("AXButton"),
            Event::new("App", EventKind::ValueChanged)
                .with_id("0.0")
                .with_role("AXTextArea")
                .with_value("hello"),
        ];
        let draft = draft_from_events("doc", "App", Some(&tree), &events).unwrap();
        assert_eq!(draft.recipe.steps.len(), 1);
        assert!(!draft.toml.contains("quit_app"));
        assert!(!draft.toml.contains("id ="));
        Recipe::parse(&draft.toml).unwrap();
    }

    #[test]
    fn overflow_wrong_app_and_all_dropped_behave_conservatively() {
        let tree = form_tree();
        let mut overflow = Event::new("", EventKind::Overflow);
        overflow.dropped = Some(3);
        let events = vec![
            overflow,
            Event::new("OtherApp", EventKind::ValueChanged).with_id("0.0").with_value("x"),
            Event::new("DemoApp", EventKind::ValueChanged).with_id("0.1").with_role("AXSecureTextField").with_value("pw"),
        ];
        let err = draft_from_events("draft", "DemoApp", Some(&tree), &events).unwrap_err();
        assert!(err.contains("no recordable recipe steps"), "{err}");
    }

    /// On every real backend a password field is an `AXTextField` (macOS keeps the secure part in the subrole, AT-SPI
    /// says `password text`, UI Automation `IsPassword`), and its label is often "PIN" or nothing at all. Before the
    /// backends said `secure`, such a field became a `set_value` step with a parameter.
    #[test]
    fn a_field_the_backend_marks_secure_is_dropped_whatever_its_role_and_title_say() {
        let tree = Node::new("", "AXApplication").with_title("Bank").with_children(vec![
            Node::new("0", "AXWindow").with_title("Unlock").with_children(vec![
                Node::new("0.0", "AXTextField").with_title("Account"),
                Node::new("0.1", "AXTextField").with_title("PIN"),
                Node::new("0.2", "AXButton").with_title("Unlock"),
            ]),
        ]);
        let events = vec![
            Event::new("Bank", EventKind::ValueChanged).with_id("0.0").with_role("AXTextField").with_title("Account").with_value("12345678"),
            Event::new("Bank", EventKind::FocusChanged).with_id("0.1").with_role("AXTextField").with_title("PIN").with_secure(true),
            Event::new("Bank", EventKind::ValueChanged).with_id("0.1").with_role("AXTextField").with_title("PIN").with_secure(true),
            Event::new("Bank", EventKind::ValueChanged).with_id("0.2").with_role("AXButton").with_title("Unlock"),
        ];
        let draft = draft_from_events("unlock", "Bank", Some(&tree), &events).unwrap();
        assert!(!draft.toml.contains("PIN\"\ntext") && !draft.toml.contains("[params.pin]"), "{}", draft.toml);
        assert_eq!(draft.recipe.params.len(), 1, "{}", draft.toml);
        assert_eq!(draft.recipe.steps.iter().map(|s| s.tool.as_str()).collect::<Vec<_>>(), ["set_value", "press"]);
        assert_eq!(
            draft.dropped,
            [
                "event 2 (focus_changed AXTextField \"PIN\"): password or secure field dropped",
                "event 3 (value_changed AXTextField \"PIN\"): password or secure field dropped",
            ]
        );
        assert!(!draft.toml.contains("12345678"));
    }

    /// A read with nodes cut (a depth or size limit, rows out of view) may hide a second element with the same role and
    /// title, so what looks unique in it is not trusted. A closed menu is folded in every read and does not count.
    #[test]
    fn a_partial_read_never_makes_a_target_unique_and_a_closed_menu_does_not_make_it_partial() {
        let mut list = Node::new("0.1", "AXList").with_children(vec![Node::new("0.1.0", "AXCheckBox").with_title("Done")]);
        list.collapsed = 40;
        let mut menu = Node::new("1.0", "AXMenu");
        menu.collapsed = 12;
        let tree = |list: Node| {
            Node::new("", "AXApplication").with_title("Todo").with_children(vec![
                Node::new("0", "AXWindow").with_title("Today").with_children(vec![
                    Node::new("0.0", "AXButton").with_title("Add"),
                    list,
                ]),
                Node::new("1", "AXMenuBar").with_children(vec![menu.clone()]),
            ])
        };
        let events = vec![
            Event::new("Todo", EventKind::ValueChanged).with_id("0.1.0").with_role("AXCheckBox").with_title("Done").with_value("1"),
            Event::new("Todo", EventKind::ValueChanged).with_id("0.0").with_role("AXButton").with_title("Add"),
        ];
        let err = draft_from_events("todo", "Todo", Some(&tree(list.clone())), &events).unwrap_err();
        assert!(err.contains("only part of it") && err.contains("AXCheckBox \"Done\"") && err.contains("AXButton \"Add\""), "{err}");

        list.collapsed = 0;
        let draft = draft_from_events("todo", "Todo", Some(&tree(list)), &events).unwrap();
        assert_eq!(draft.recipe.steps.len(), 2, "the closed menu alone does not make the read partial: {:?}", draft.dropped);
    }

    /// A real stream is mostly noise: scrolling sends a `value_changed` per tick, the stream can overflow again and again.
    /// The header counts what is alike on one line and never grows past `MAX_DROP_LINES` lines plus one.
    #[test]
    fn a_noisy_stream_is_counted_on_one_line_per_kind_and_the_header_is_bounded() {
        let mut kids = vec![
            Node::new("0.0", "AXScrollBar"),
            Node::new("0.1", "AXButton").with_title("Save"),
        ];
        for i in 0..80 {
            kids.push(Node::new(format!("0.{}", i + 2), "AXStaticText").with_title(format!("Label {i}")));
        }
        let tree = Node::new("", "AXApplication").with_title("Notes").with_children(vec![
            Node::new("0", "AXWindow").with_title("Doc").with_children(kids),
        ]);
        let mut events = vec![];
        for _ in 0..500 {
            events.push(Event::new("Notes", EventKind::ValueChanged).with_id("0.0").with_role("AXScrollBar").with_value("0.5"));
        }
        for n in [3, 4] {
            let mut o = Event::new("", EventKind::Overflow);
            o.dropped = Some(n);
            events.push(o);
        }
        for i in 0..80 {
            events.push(
                Event::new("Notes", EventKind::ValueChanged)
                    .with_id(format!("0.{}", i + 2))
                    .with_role("AXStaticText")
                    .with_title(format!("Label {i}")),
            );
        }
        events.push(Event::new("Notes", EventKind::ValueChanged).with_id("0.1").with_role("AXButton").with_title("Save"));
        let draft = draft_from_events("notes", "Notes", Some(&tree), &events).unwrap();
        assert_eq!(draft.recipe.steps.len(), 1);
        assert_eq!(draft.dropped.len(), MAX_DROP_LINES + 1, "{:#?}", draft.dropped);
        assert_eq!(
            draft.dropped[0],
            "event 1 (value_changed AXScrollBar): value change on non-input role not mapped (and 499 more like it)"
        );
        assert_eq!(draft.dropped[1], "event 501 (overflow): 7 event(s) dropped by the event stream (over 2 overflow notices)");
        assert_eq!(draft.dropped[MAX_DROP_LINES], "32 more dropped event(s) not listed (only 50 distinct lines are kept)");
        let comment_lines = draft.toml.lines().filter(|l| l.starts_with("# - ")).count();
        assert_eq!(comment_lines, MAX_DROP_LINES + 1);
        Recipe::parse(&draft.toml).unwrap();
    }

    /// Going back to a field asks for the same value again: one parameter per field, not `email_2`. A focus that is not
    /// followed by an edit or press of the same element stays a step.
    #[test]
    fn a_field_edited_again_reuses_its_parameter_and_a_lone_focus_stays() {
        let events = vec![
            Event::new("DemoApp", EventKind::FocusChanged).with_id("0.0").with_role("AXTextField").with_title("Email"),
            Event::new("DemoApp", EventKind::ValueChanged).with_id("0.0").with_role("AXTextField").with_title("Email").with_value("a@b"),
            Event::new("DemoApp", EventKind::ValueChanged).with_id("0.3").with_role("AXTextField").with_title("Notes").with_value("n"),
            Event::new("DemoApp", EventKind::ValueChanged).with_id("0.0").with_role("AXTextField").with_title("Email").with_value("c@d"),
            Event::new("DemoApp", EventKind::FocusChanged).with_id("0.4").with_role("AXButton").with_title("Submit"),
            Event::new("DemoApp", EventKind::FocusChanged).with_id("0.3").with_role("AXTextField").with_title("Notes"),
        ];
        let draft = draft_from_events("again", "DemoApp", Some(&form_tree()), &events).unwrap();
        let names: Vec<_> = draft.recipe.params.iter().map(|p| p.name.clone()).collect();
        assert_eq!(names, ["email", "notes"], "{}", draft.toml);
        let shape: Vec<_> = draft.recipe.steps.iter().map(|s| (s.tool.as_str(), s.fields.get("title").and_then(|t| t.as_str()).unwrap_or(""))).collect();
        assert_eq!(
            shape,
            [("set_value", "Email"), ("set_value", "Notes"), ("set_value", "Email"), ("perform", "Submit"), ("perform", "Notes")]
        );
        assert_eq!(draft.toml.matches("text = \"{{email}}\"").count(), 2);
        assert!(!draft.toml.contains("a@b") && !draft.toml.contains("c@d"));
    }

    #[test]
    fn derives_clean_recipe_names_from_paths() {
        assert_eq!(derive_recipe_name(Path::new("draft.yaml")), "draft");
        assert_eq!(derive_recipe_name(Path::new("/tmp/My Draft 01.toml")), "my-draft-01");
        assert_eq!(derive_recipe_name(Path::new("---.yaml")), "draft");
    }
}
