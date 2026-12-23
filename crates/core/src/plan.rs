//! Dry run: what an action would do if it were run now, worked out from the current tree and a few
//! facts, changing nothing. `plan` is pure; the engine gathers the facts (a fresh read, whether the id
//! has moved, whether the app is in front) and the hub adds the session's own checks (policy, lease).
//!
//! A plan is a forecast, not a promise: the verdict `Would` means every check that can be made without
//! acting passed. Things only the act can show (a password field behind a plain text role, what the focus
//! is when text is typed, whether a press does anything) are in the notes, and the verdict is `Doubtful`
//! when a check suggests the act will probably be refused.
use crate::menu::{self, Found, MenuError};
use crate::{quote_title, shown, snippet, token, Action, ElementId, ErrorCode, Node, Verb, INTERACTIVE_ROLES};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Every check passed.
    Would,
    /// Nothing stops it, but something says it will probably not work (the role does not fit).
    Doubtful,
    /// It would fail; `Plan::code` says how.
    Refused,
    /// An `ask` rule holds it: it would be parked for a person to approve (R4.2). Nothing was parked for the dry run.
    WouldAsk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub app: String,
    /// The action as the audit log writes it (never the text itself).
    pub action: String,
    pub verdict: Verdict,
    /// What would happen, or why not.
    pub summary: String,
    /// The element it would act on, as `[id] role "title"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The id self-heal would use instead of the one given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub healed_to: Option<String>,
    /// For a refusal, the error code the action would fail with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

impl Plan {
    fn new(app: &str, action: &Action, verdict: Verdict, summary: String) -> Self {
        Self { app: app.into(), action: crate::hub::describe(action), verdict, summary, target: None, healed_to: None, code: None, notes: vec![] }
    }

    pub fn would(app: &str, action: &Action, summary: impl Into<String>) -> Self { Self::new(app, action, Verdict::Would, summary.into()) }

    pub fn refused(app: &str, action: &Action, code: ErrorCode, why: impl Into<String>) -> Self {
        let mut p = Self::new(app, action, Verdict::Refused, why.into());
        p.code = Some(code.as_str().into());
        p
    }

    fn with_note(mut self, n: impl Into<String>) -> Self { self.notes.push(n.into()); self }
    /// `with_note` for the engine, which builds refusals of its own.
    pub(crate) fn with_note_pub(self, n: impl Into<String>) -> Self { self.with_note(n) }
    fn doubtful(mut self, why: impl Into<String>) -> Self { if self.verdict == Verdict::Would { self.verdict = Verdict::Doubtful; } self.notes.push(why.into()); self }

    /// For a model: the verdict first, then one line per note. Nothing here ran anything.
    pub fn render(&self) -> String {
        let head = match self.verdict {
            Verdict::Would => format!("would {}", self.summary),
            Verdict::Doubtful => format!("would probably be refused or do nothing: {}", self.summary),
            Verdict::Refused => format!("would be REFUSED ({}): {}", self.code.as_deref().unwrap_or("refused"), self.summary),
            Verdict::WouldAsk => format!("would ask the person for approval and wait: {}", self.summary),
        };
        let mut out = format!("{head}\n");
        for n in &self.notes { out.push_str(&format!("  - {n}\n")); }
        out
    }
}

/// Whether the id an action names still means what it did when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heal {
    /// Not known: the id was not read through this session (or self-heal is off, which keeps no record).
    Unchecked,
    /// The element is where it was.
    Same,
    /// The element is now at this id.
    Moved(String),
    /// The element is gone, or cannot be told from its look-alikes.
    Gone,
}

/// What the engine knows that the tree does not say.
#[derive(Debug, Clone)]
pub struct Facts {
    pub self_heal: bool,
    pub heal: Heal,
    /// The backend's answer to `Platform::foreground` for this action.
    pub foreground: Foreground,
    /// What `--foreground` says to do when the app is not in front (`Block`: refuse, as before the rule existed).
    pub rule: crate::ForegroundRule,
}

/// Whether an action needs its app in front, and if so whether it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Foreground {
    NotNeeded,
    InFront,
    NotInFront,
    /// Needed, and the backend cannot tell whether it is.
    Unknown,
}

/// Roles whose value can be written as text.
const TEXT_ROLES: [&str; 3] = ["AXTextArea", "AXTextField", "AXComboBox"];
/// Roles `increment` and `decrement` do something to.
const STEPPED_ROLES: [&str; 6] = ["AXSlider", "AXIncrementor", "AXStepper", "AXScrollBar", "AXLevelIndicator", "AXValueIndicator"];

fn label(n: &Node) -> String {
    if n.title.is_empty() { format!("[{}] {}", token(&n.id), token(&n.role)) } else { format!("[{}] {} {}", token(&n.id), token(&n.role), quote_title(&n.title)) }
}

fn chars(n: &Node) -> usize { n.value.as_deref().map_or(0, |v| v.chars().count()) }

/// The id an action is aimed at, if it is aimed at an element.
pub fn target_of(a: &Action) -> Option<&str> {
    match a {
        Action::Click(ElementId(i)) | Action::AppendText(ElementId(i), _) | Action::SetValue(ElementId(i), _) | Action::Perform(ElementId(i), _) => Some(i),
        _ => None,
    }
}

/// The plan for an action that is not a menu choice or an undo (those need the menu and the undo stack:
/// see `menu_plan` and `undo_plan`).
pub fn plan(app: &str, tree: &Node, action: &Action, f: &Facts) -> Plan {
    if let Action::Pointer(p) = action {
        return plan_pointer(app, tree, action, p, f);
    }
    let Some(raw_id) = target_of(action) else { return plan_untargeted(app, action, f) };
    // ids and roles come from the app: shown as words, never as structure
    let id = token(raw_id).to_string();
    let id = id.as_str();

    // which element, after self-heal
    let mut notes: Vec<String> = vec![];
    let mut healed_to = None;
    let mut doubtful: Option<String> = None;
    let use_id = match (&f.heal, f.self_heal) {
        (Heal::Moved(new), true) => {
            notes.push(format!("{id} has moved: self-heal would act on {} instead", token(new)));
            healed_to = Some(new.clone());
            new.clone()
        }
        (Heal::Gone, true) => return Plan::refused(app, action, ErrorCode::NotFound, format!("the element you read at {id} is gone or cannot be told from look-alikes; self-heal would refuse"))
            .with_note("read the app again for current ids"),
        (Heal::Moved(new), false) => {
            doubtful = Some(format!("the element you read at {id} is now at {}; self-heal is off, so the action would go to whatever is at {id}", token(new)));
            raw_id.to_string()
        }
        (Heal::Gone, false) => {
            doubtful = Some(format!("the element you read at {id} is not in the app any more; self-heal is off, so the action would go to whatever is at {id}"));
            raw_id.to_string()
        }
        (Heal::Same | Heal::Unchecked, _) => raw_id.to_string(),
    };
    let Some(n) = tree.find_by_id(&use_id) else {
        return Plan::refused(app, action, ErrorCode::NotFound, format!("no element with id {}", token(&use_id))).with_note("read the app again for current ids");
    };

    let mut p = match action {
        Action::Click(_) => {
            let mut p = Plan::would(app, action, format!("press {}; a press cannot be read back in general, so read the app afterwards", label(n)));
            if !INTERACTIVE_ROLES.contains(&n.role.as_str()) && !matches!(n.role.as_str(), "AXSwitch" | "AXDisclosureTriangle" | "AXRow" | "AXCell" | "AXImage") {
                p = p.doubtful(format!("{} is not a role that is usually pressed", token(&n.role)));
            }
            p
        }
        Action::AppendText(_, t) | Action::SetValue(_, t) => {
            let new_len = t.chars().count();
            let what = if matches!(action, Action::AppendText(..)) {
                format!("append {new_len} characters to {} (now {} characters, then {})", label(n), chars(n), chars(n) + new_len)
            } else {
                format!("replace the value of {} with {new_len} characters (now {})", label(n), chars(n))
            };
            let mut p = Plan::would(app, action, format!("{what}; read back to verify"));
            if n.role == "AXSecureTextField" {
                p = Plan::refused(app, action, ErrorCode::Unsupported, format!("{} is a password field: passwords are for the person, not for an agent", label(n)));
            } else if !TEXT_ROLES.contains(&n.role.as_str()) {
                p = p.doubtful(format!("{} is not a text control; writing to it would probably be refused as unsupported", token(&n.role)));
            } else if n.value.is_none() {
                p = p.with_note("no value was readable: if this is a password field, the write is refused when it is made");
            }
            p
        }
        Action::Perform(_, verb) => plan_verb(app, action, n, verb),
        _ => Plan::refused(app, action, ErrorCode::InvalidInput, "no plan for this action"),
    };
    if let Some(d) = doubtful { p = p.doubtful(d); }
    p.target = Some(label(n));
    p.healed_to = healed_to;
    for n in notes { p.notes.push(n); }
    p
}

fn plan_verb(app: &str, action: &Action, n: &Node, verb: &Verb) -> Plan {
    match verb {
        Verb::ScrollToVisible => Plan::would(app, action, format!("scroll {} into view; read back by whether its position changed", label(n))),
        Verb::Focus => Plan::would(app, action, format!("give {} keyboard focus; read back", label(n))),
        Verb::ShowMenu => Plan::would(app, action, format!("open the context menu of {}; read the app to see it", label(n))),
        Verb::Increment | Verb::Decrement => {
            let p = Plan::would(app, action, format!("{} {}; the new value is read back", if *verb == Verb::Increment { "increment" } else { "decrement" }, label(n)));
            if STEPPED_ROLES.contains(&n.role.as_str()) { p } else { p.doubtful(format!("{} is not a slider or stepper; this would probably be refused as unsupported", token(&n.role))) }
        }
        Verb::Scroll { dy, dx } => Plan::would(app, action, format!("scroll the area of {} by {dy} lines down and {dx} right through its scroll bars; read back from the bars", label(n))),
        Verb::Select { start, len } => {
            let total = chars(n);
            if n.role == "AXSecureTextField" {
                return Plan::refused(app, action, ErrorCode::Unsupported, format!("{} is a password field", label(n)));
            }
            if start.checked_add(*len).is_none_or(|end| end > total) {
                return Plan::refused(app, action, ErrorCode::InvalidInput, format!("characters {start}..{} are past the end of {} (it has {total} characters)", start.saturating_add(*len), label(n)));
            }
            let what = if *len == 0 { format!("put the caret at character {start} of {}; not read back", label(n)) } else { format!("select characters {start}..{} of {}; read back", start + len, label(n)) };
            let p = Plan::would(app, action, what);
            if TEXT_ROLES.contains(&n.role.as_str()) { p } else { p.doubtful(format!("{} is not a text control", token(&n.role))) }
        }
    }
}

fn plan_pointer(app: &str, tree: &Node, action: &Action, p: &crate::Pointer, f: &Facts) -> Plan {
    for s in p.spots() {
        if let Some(id) = s.element_id() {
            if tree.find_by_id(id).is_none() {
                return Plan::refused(app, action, ErrorCode::NotFound, format!("no element with id {}", token(id)))
                    .with_note("read the app again for current ids");
            }
        }
    }
    // an anchor is worked out against the bounds in this read, exactly as the engine does when it acts
    let mut aimed = vec![];
    if let Err(e) = p.resolve_anchors(|a| {
        let at = a.resolve(tree.find_by_id(&a.id.0).and_then(|n| n.bounds));
        if let Ok((x, y)) = at { aimed.push(format!("{} -> ({x}, {y})", a.describe())); }
        at
    }) {
        return Plan::refused(app, action, e.code(), e.explain());
    }
    let app_s = shown(app);
    let anchors = if aimed.is_empty() { String::new() } else { format!("; anchor {}", aimed.join("; anchor ")) };
    let mut plan = Plan::would(app, action, format!("{}{anchors}; the effect cannot be read back in general", p.describe()));
    match f.foreground {
        Foreground::NotNeeded => {}
        Foreground::NotInFront if f.rule == crate::ForegroundRule::Block => return Plan::refused(app, action, ErrorCode::ForegroundRequired, format!("pointer actions require {app_s} in front"))
            .with_note("activate_app would bring it forward (that interrupts the person)"),
        Foreground::NotInFront => plan = bring_forward(plan, &app_s, f.rule),
        Foreground::InFront => plan = plan.with_note(format!("{app_s} is in front")),
        Foreground::Unknown => plan = plan.doubtful(format!("pointer actions need {app_s} in front, and a dry run cannot tell whether it is")),
    }
    plan.with_note("held back, with nothing sent, while the person is using the keyboard or mouse")
}

/// An app that is not in front, under `--foreground allow` or `ask`: the plan says it would be brought forward for this one
/// action and the front handed back, and under `ask` that a person must approve that first.
fn bring_forward(p: Plan, app_s: &str, rule: crate::ForegroundRule) -> Plan {
    let mut p = p.with_note(format!("{app_s} is not in front: would bring {app_s} forward (--foreground {rule}) for this one action, then hand the front back to the app in front now; nothing is brought forward while the person is using the keyboard or mouse"));
    if rule == crate::ForegroundRule::Ask {
        p.verdict = Verdict::WouldAsk;
        p.code = Some(ErrorCode::ApprovalRequired.as_str().into());
        p = p.with_note("a person must approve bringing it forward first (approval_required); one approval is good for one use");
    }
    p
}

/// A `raise` on a backend where raising a window puts it in front of other apps' windows (Windows and X11: there is no
/// raise inside an app only), so the app has to be in front first. What a dry run says of that: refused under
/// `block`, a bring-forward note under `allow` and `ask`, doubtful when the backend cannot tell. `NotNeeded` and
/// `InFront` leave the plan as it is (macOS raises inside the app, and says `NotNeeded`).
pub fn window_front(p: Plan, app: &str, action: &Action, foreground: Foreground, rule: crate::ForegroundRule) -> Plan {
    let app_s = shown(app);
    match foreground {
        Foreground::NotNeeded => p,
        Foreground::InFront => p.with_note(format!("{app_s} is in front, which a raise needs here")),
        Foreground::NotInFront if rule == crate::ForegroundRule::Block => Plan::refused(app, action, ErrorCode::ForegroundRequired, format!("raising a window puts it in front of other apps' windows here, so {app_s} must be in front first"))
            .with_note("activate_app would bring it forward (that interrupts the person); --foreground allow would do that for this one action"),
        Foreground::NotInFront => bring_forward(p, &app_s, rule),
        Foreground::Unknown => p.doubtful(format!("a raise needs {app_s} in front here, and a dry run cannot tell whether it is")),
    }
}

fn plan_untargeted(raw_app: &str, action: &Action, f: &Facts) -> Plan {
    let (app, app_s) = (raw_app, shown(raw_app));
    let app_name = app_s.as_str();
    match action {
        Action::TypeText(t) => {
            if t.is_empty() { return Plan::refused(app, action, ErrorCode::InvalidInput, "there is no text to type"); }
            Plan::would(app, action, format!("insert {} characters where the app's caret is", t.chars().count()))
                .with_note("which control has the keyboard focus cannot be read in a dry run; a password field there would refuse it")
                .with_note("held back, with nothing sent, while the person is using the keyboard or mouse")
        }
        Action::Key(spec) => {
            let Some(chord) = crate::parse_chord(spec) else {
                return Plan::refused(app, action, ErrorCode::InvalidInput, format!("{} is not a key: use names like Return, Escape, Left, F5 or chords like cmd+a", quote_title(spec)));
            };
            let mut p = Plan::would(app, action, format!("press {spec} in {app_name}; the effect cannot be read back in general"));
            match f.foreground {
                Foreground::NotNeeded => {}
                Foreground::NotInFront if f.rule == crate::ForegroundRule::Block => return Plan::refused(app, action, ErrorCode::ForegroundRequired, format!("{spec} is handled by the front app's menu bar and {app_name} is not in front")).with_note("activate_app would bring it forward (that interrupts the person)"),
                Foreground::NotInFront => p = bring_forward(p, app_name, f.rule),
                Foreground::InFront => p = p.with_note(format!("{app_name} is in front, which {spec} needs")),
                Foreground::Unknown => p = p.doubtful(format!("{spec} needs {app_name} in front, and a dry run cannot tell whether it is")),
            }
            if chord.types_text() { p = p.with_note("a plain character is refused when the focused control is a password field"); }
            p.with_note("held back, with nothing sent, while the person is using the keyboard or mouse")
        }
        Action::Launch { activate } => Plan::would(app, action, if *activate { format!("start {app_name} if it is not running, and bring it to the front") } else { format!("start {app_name} if it is not running, in the background") })
            .with_note("a dry run does not start anything, so it cannot say whether the name resolves to an app"),
        Action::Activate => Plan::would(app, action, format!("bring {app_name} to the front")).with_note("this takes the front on purpose and interrupts what the person is looking at"),
        Action::Menu { .. } | Action::Undo => Plan::refused(app, action, ErrorCode::Unsupported, "needs the menu or the undo stack to plan"),
        _ => Plan::refused(app, action, ErrorCode::InvalidInput, "no plan for this action"),
    }
}

/// The plan for `Action::Quit` (the engine has already judged who may and may not be quit).
pub fn quit_plan(app: &str, action: &Action) -> Plan {
    Plan::would(app, action, format!("ask {} to quit, as cmd+q would, and wait up to {} s to see whether it exited", shown(app), crate::quit::WAIT_MS / 1000))
        .with_note("this is a polite request, never a force: an app with unsaved documents may stay open, and then the result is `still_running` (`verify_failed` on the wire)")
        .with_note("a dry run does not ask anything, so it cannot say whether the app is running or will agree")
}

/// The plan for `Action::Menu`, from walking the menus the way the real act would (`found` is that walk's result).
pub fn menu_plan<H>(app: &str, action: &Action, found: Result<Found<H>, MenuError>) -> Plan {
    match found {
        Ok(f) => {
            let mut p = Plan::would(app, action, format!("choose {} in {}'s menus; the effect cannot be read back", quote_title(&menu::join(&f.path)), shown(app)));
            if let Some(s) = &f.item.shortcut { p = p.with_note(format!("the same as the shortcut {s}")); }
            p.with_note("the menu bar belongs to the app: this works through accessibility without opening the menu, but some apps only act on a menu choice while in front")
        }
        Err(MenuError::Read(c)) => Plan::refused(app, action, c, format!("the menus could not be read: {c}")),
        Err(e) => Plan::refused(app, action, e.code(), e.message()),
    }
}

/// The plan for `Action::Undo`: what the last kept change was and whether it could be put back now.
pub fn undo_plan(app: &str, action: &Action, rec: Option<&crate::undo::UndoRecord>, now: Result<(), crate::undo::Refusal>) -> Plan {
    use crate::undo::Refusal;
    let Some(r) = rec else {
        return Plan::refused(app, action, ErrorCode::NotFound, "nothing to undo: this session has not changed a value in this app (or it was too large to keep)");
    };
    let at = if r.title.is_empty() { format!("[{}] {}", token(&r.id), token(&r.role)) } else { format!("[{}] {} {}", token(&r.id), token(&r.role), quote_title(&r.title)) };
    match now {
        Ok(()) => {
            let mut p = Plan::would(app, action, format!("restore {at} to {} (it holds {}); read back to verify", quote_title(&snippet(&r.before, 80)), quote_title(&snippet(&r.after, 80))));
            p.target = Some(at);
            p
        }
        Err(Refusal::ChangedSince) => Plan::refused(app, action, ErrorCode::Conflict, format!("{at} no longer holds what the last change left, so nothing would be restored")),
        Err(Refusal::Gone) => Plan::refused(app, action, ErrorCode::NotFound, format!("{at} is gone, or its id now names something else")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::MenuItem;

    fn tree() -> Node {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title("Doc").with_children(vec![
            Node::new("", "AXButton").with_title("Save"),
            Node::new("", "AXTextArea").with_title("Body").with_value("hello"),
            Node::new("", "AXSecureTextField").with_title("Password"),
            Node::new("", "AXTextField").with_title("Name"),
            Node::new("", "AXSlider").with_title("Volume").with_value("3"),
            Node::new("", "AXStaticText").with_title("Label").with_value("abc"),
        ])]);
        t.assign_ids();
        t
    }
    fn facts() -> Facts { Facts { self_heal: false, heal: Heal::Unchecked, foreground: Foreground::NotNeeded, rule: crate::ForegroundRule::Block } }
    fn click(id: &str) -> Action { Action::Click(ElementId(id.into())) }
    fn set(id: &str, t: &str) -> Action { Action::SetValue(ElementId(id.into()), t.into()) }
    fn perform(id: &str, v: Verb) -> Action { Action::Perform(ElementId(id.into()), v) }

    #[test]
    fn element_actions_are_planned_against_the_element_that_is_there() {
        let t = tree();
        // (action, verdict, code when refused, a word the summary or notes must hold)
        let cases: Vec<(Action, Verdict, Option<&str>, &str)> = vec![
            (click("0.0"), Verdict::Would, None, "press [0.0] AXButton \"Save\""),
            (click("0.5"), Verdict::Doubtful, None, "AXStaticText is not a role"),
            (click("0.9"), Verdict::Refused, Some("not_found"), "no element with id 0.9"),
            (set("0.1", "bye"), Verdict::Would, None, "replace the value of [0.1] AXTextArea \"Body\" with 3 characters (now 5)"),
            (Action::AppendText(ElementId("0.1".into()), "!!".into()), Verdict::Would, None, "append 2 characters to [0.1]"),
            (set("0.2", "x"), Verdict::Refused, Some("unsupported"), "password field"),
            (set("0.0", "x"), Verdict::Doubtful, None, "AXButton is not a text control"),
            (set("0.3", "x"), Verdict::Would, None, "no value was readable"),
            (perform("0.4", Verb::Increment), Verdict::Would, None, "increment [0.4] AXSlider"),
            (perform("0.0", Verb::Decrement), Verdict::Doubtful, None, "not a slider or stepper"),
            (perform("0.0", Verb::Focus), Verdict::Would, None, "keyboard focus"),
            (perform("0.0", Verb::ScrollToVisible), Verdict::Would, None, "into view"),
            (perform("0.0", Verb::Scroll { dy: 3, dx: 0 }), Verdict::Would, None, "scroll bars"),
            (perform("0.0", Verb::ShowMenu), Verdict::Would, None, "context menu"),
            (perform("0.1", Verb::Select { start: 1, len: 4 }), Verdict::Would, None, "select characters 1..5"),
            (perform("0.1", Verb::Select { start: 5, len: 0 }), Verdict::Would, None, "caret at character 5"),
            (perform("0.1", Verb::Select { start: 2, len: 4 }), Verdict::Refused, Some("invalid_input"), "past the end"),
            (perform("0.1", Verb::Select { start: usize::MAX, len: 2 }), Verdict::Refused, Some("invalid_input"), "past the end"),
            (perform("0.2", Verb::Select { start: 0, len: 0 }), Verdict::Refused, Some("unsupported"), "password"),
            (perform("0.0", Verb::Select { start: 0, len: 0 }), Verdict::Doubtful, None, "not a text control"),
        ];
        for (a, v, code, word) in cases {
            let p = plan("App", &t, &a, &facts());
            let all = format!("{} {}", p.summary, p.notes.join(" "));
            assert_eq!((p.verdict, p.code.as_deref()), (v, code), "{a:?}: {p:?}");
            assert!(all.contains(word), "{a:?}: {word:?} not in {all:?}");
            assert_eq!(p.action, crate::hub::describe(&a));
        }
    }

    #[test]
    fn a_plan_never_holds_the_text_that_would_be_written() {
        let p = plan("App", &tree(), &set("0.1", "hunter2"), &facts());
        assert!(!p.render().contains("hunter2") && !p.action.contains("hunter2"));
    }

    #[test]
    fn a_moved_element_is_followed_with_self_heal_and_flagged_without() {
        let t = tree();
        // with self-heal: the plan targets where it went, and says so
        let f = Facts { self_heal: true, heal: Heal::Moved("0.1".into()), ..facts() };
        let p = plan("App", &t, &set("0.0", "x"), &f);
        assert_eq!((p.verdict, p.healed_to.as_deref()), (Verdict::Would, Some("0.1")));
        assert!(p.target.as_deref().unwrap().contains("Body") && p.notes.iter().any(|n| n.contains("self-heal would act on 0.1")));
        // with it off: the action would go to what is at the old id, which is not what the person saw
        let f = Facts { self_heal: false, heal: Heal::Moved("0.1".into()), ..facts() };
        let p = plan("App", &t, &click("0.0"), &f);
        assert_eq!((p.verdict, p.healed_to), (Verdict::Doubtful, None));
        assert!(p.notes.iter().any(|n| n.contains("self-heal is off")));
        // gone: refused with self-heal (which refuses), doubtful without (which acts on the id regardless)
        let p = plan("App", &t, &click("0.0"), &Facts { self_heal: true, heal: Heal::Gone, ..facts() });
        assert_eq!((p.verdict, p.code.as_deref()), (Verdict::Refused, Some("not_found")));
        let p = plan("App", &t, &click("0.0"), &Facts { self_heal: false, heal: Heal::Gone, ..facts() });
        assert_eq!(p.verdict, Verdict::Doubtful);
        // same and unchecked say nothing about it
        for h in [Heal::Same, Heal::Unchecked] {
            let p = plan("App", &t, &click("0.0"), &Facts { heal: h, ..facts() });
            assert_eq!((p.verdict, p.notes.len()), (Verdict::Would, 0));
        }
    }

    #[test]
    fn keys_need_the_front_where_the_backend_says_so() {
        let t = tree();
        let key = |s: &str| Action::Key(s.into());
        let f = |foreground| Facts { foreground, ..facts() };
        let p = plan("App", &t, &key("cmd+a"), &f(Foreground::NotInFront));
        assert_eq!((p.verdict, p.code.as_deref()), (Verdict::Refused, Some("foreground_required")));
        assert_eq!(plan("App", &t, &key("cmd+a"), &f(Foreground::InFront)).verdict, Verdict::Would);
        assert_eq!(plan("App", &t, &key("cmd+a"), &f(Foreground::Unknown)).verdict, Verdict::Doubtful);
        assert_eq!(plan("App", &t, &key("Return"), &f(Foreground::NotNeeded)).verdict, Verdict::Would, "plain keys work on a background app");
        let p = plan("App", &t, &key("nonsense+"), &f(Foreground::NotNeeded));
        assert_eq!((p.verdict, p.code.as_deref()), (Verdict::Refused, Some("invalid_input")));
        assert!(plan("App", &t, &key("a"), &f(Foreground::NotNeeded)).notes.iter().any(|n| n.contains("password")));
        assert!(!plan("App", &t, &key("Escape"), &f(Foreground::NotNeeded)).notes.iter().any(|n| n.contains("password")));
    }

    #[test]
    fn typing_launching_and_activating() {
        let t = tree();
        assert_eq!(plan("App", &t, &Action::TypeText("hi".into()), &facts()).verdict, Verdict::Would);
        let p = plan("App", &t, &Action::TypeText(String::new()), &facts());
        assert_eq!((p.verdict, p.code.as_deref()), (Verdict::Refused, Some("invalid_input")));
        assert!(plan("App", &t, &Action::Launch { activate: true }, &facts()).summary.contains("front"));
        assert!(plan("App", &t, &Action::Launch { activate: false }, &facts()).summary.contains("background"));
        assert!(plan("App", &t, &Action::Activate, &facts()).notes.iter().any(|n| n.contains("interrupts")));
    }

    #[test]
    fn rendering_leads_with_the_verdict() {
        let t = tree();
        assert!(plan("App", &t, &click("0.0"), &facts()).render().starts_with("would press [0.0]"));
        assert!(plan("App", &t, &click("0.5"), &facts()).render().starts_with("would probably be refused or do nothing:"));
        assert!(plan("App", &t, &click("9"), &facts()).render().starts_with("would be REFUSED (not_found):"));
    }

    #[test]
    fn a_menu_plan_says_what_the_walk_found() {
        let a = Action::Menu { path: vec!["File".into(), "Save".into()] };
        let found = |item: MenuItem| Ok(Found { path: vec!["File".into(), item.title.clone()], item, handle: () });
        let p = menu_plan("App", &a, found(MenuItem::new("Save").with_shortcut("cmd+s")));
        assert_eq!(p.verdict, Verdict::Would);
        assert!(p.summary.contains("\"File > Save\"") && p.notes.iter().any(|n| n.contains("cmd+s")));
        for (e, code) in [
            (MenuError::Disabled { path: vec!["File".into(), "Save".into()] }, "conflict"),
            (MenuError::NotFound { level: vec![], want: "Zip".into(), available: vec![] }, "not_found"),
            (MenuError::Ambiguous { level: vec![], want: "Zip".into(), matches: vec!["a".into(), "b".into()] }, "invalid_input"),
            (MenuError::Read(ErrorCode::Unsupported), "unsupported"),
        ] {
            let p = menu_plan::<()>("App", &a, Err(e));
            assert_eq!((p.verdict, p.code.as_deref()), (Verdict::Refused, Some(code)));
        }
    }

    #[test]
    fn an_undo_plan_says_what_would_be_restored_or_why_not() {
        use crate::undo::{Refusal, UndoRecord};
        let a = Action::Undo;
        let r = UndoRecord::new("0.1", "AXTextArea", "Body", "old text", "new text");
        let p = undo_plan("App", &a, Some(&r), Ok(()));
        assert_eq!(p.verdict, Verdict::Would);
        assert!(p.summary.contains("old text") && p.target.as_deref().unwrap().contains("Body"));
        let p = undo_plan("App", &a, Some(&r), Err(Refusal::ChangedSince));
        assert_eq!((p.verdict, p.code.as_deref()), (Verdict::Refused, Some("conflict")));
        let p = undo_plan("App", &a, Some(&r), Err(Refusal::Gone));
        assert_eq!(p.code.as_deref(), Some("not_found"));
        let p = undo_plan("App", &a, None, Ok(()));
        assert_eq!((p.verdict, p.code.as_deref()), (Verdict::Refused, Some("not_found")));
    }

    #[test]
    fn a_window_raise_plan_follows_the_foreground_rule_only_where_the_backend_asks_for_the_front() {
        use crate::ForegroundRule::{Allow, Ask, Block};
        let raise = Action::Window { id: "0".into(), title: None, op: crate::WindowOp::Raise };
        let would = || Plan::would("App", &raise, "raise window [0]");
        let run = |f, rule| window_front(would(), "App", &raise, f, rule);
        // macOS: a raise stays inside the app, so the plan is untouched
        let p = run(Foreground::NotNeeded, Block);
        assert_eq!((p.verdict, p.notes.len()), (Verdict::Would, 0));
        assert_eq!(run(Foreground::InFront, Block).verdict, Verdict::Would);
        let p = run(Foreground::NotInFront, Block);
        assert_eq!((p.verdict, p.code.as_deref()), (Verdict::Refused, Some("foreground_required")));
        assert!(p.notes.iter().any(|n| n.contains("--foreground allow")), "{:?}", p.notes);
        let p = run(Foreground::NotInFront, Allow);
        assert_eq!(p.verdict, Verdict::Would);
        assert!(p.notes.iter().any(|n| n.contains("would bring App forward (--foreground allow)")), "{:?}", p.notes);
        let p = run(Foreground::NotInFront, Ask);
        assert_eq!((p.verdict, p.code.as_deref()), (Verdict::WouldAsk, Some("approval_required")));
        assert_eq!(run(Foreground::Unknown, Block).verdict, Verdict::Doubtful, "a front that cannot be read is not guessed");
    }

    #[test]
    fn a_pointer_plan_checks_elements_and_foreground() {
        use crate::{Button, Pointer, Spot};
        let t = tree();
        let a = Action::Pointer(Pointer::Click { at: Spot::Element(ElementId("0.0".into())), button: Button::Left, count: 1 });
        let f = |foreground| Facts { foreground, ..facts() };
        assert_eq!(plan("App", &t, &a, &f(Foreground::InFront)).verdict, Verdict::Would);
        let p = plan("App", &t, &a, &f(Foreground::NotInFront));
        assert_eq!((p.verdict, p.code.as_deref()), (Verdict::Refused, Some("foreground_required")));
        let missing = Action::Pointer(Pointer::Drag { from: Spot::Element(ElementId("0.0".into())), to: Spot::Element(ElementId("0.99".into())) });
        assert_eq!(plan("App", &t, &missing, &f(Foreground::InFront)).code.as_deref(), Some("not_found"));
    }
}
