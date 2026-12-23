//! App fingerprints: what this process has learned about how an app behaves, and a few things already
//! measured for well-known apps, boiled down to one short line a model can use before it acts
//! (`Electron app; background typing verified; cmd shortcuts need it in front`).
//!
//! Strictly passive and strictly content-free:
//! - **Learned from what happened**, in this process only: a verified or unread typing result while the
//!   app was behind, a typing read-back that failed, an `unsupported` answer to one of three verbs, a
//!   `cmd` chord refused for lack of the front, a late focus steal, a read that came back empty, the app
//!   being an Electron app. Nothing is written to disk, sent anywhere or kept past the process.
//! - **Never any app text**: the only inputs are the app's name (which the caller was already allowed to
//!   use, and which is only used as a lookup key) and the enum-like facts above. No title, value, element
//!   id, path or typed character is ever stored, so one session's lessons carry nothing of its content to
//!   another session that reads the same app.
//! - **Shipped defaults** are a short table of behaviours measured in this project (see `docs/focus.md` and
//!   the roadmap notes): Electron apps need the accessibility opt-in, VS Code takes the front seconds
//!   after it is launched, `cmd` shortcuts are handled by the front app's menu bar, TextEdit refuses
//!   `scroll_to_visible` and `increment` on text areas.
//!
//! Everything that decides something is a pure function (`lesson`, `hint_line`, `defaults_for`) with
//! table-driven tests; `Fingerprints` only keeps the counters.
use crate::{Action, ErrorCode, Verb};
use std::collections::HashMap;

/// The longest hint, in characters. A hint that does not fit loses its last parts, never half of one.
pub const MAX_HINT_CHARS: usize = 120;
/// Apps with a learned profile at most (a name only gets in after a successful read or action on it).
const MAX_APPS: usize = 64;
/// (session, app) pairs remembered as already told, at most; when full they are forgotten and told again.
const MAX_TOLD: usize = 512;

/// Facts about an app, one bit each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Traits(u16);

impl Traits {
    pub const NONE: Traits = Traits(0);
    /// Ships the Electron framework: its accessibility tree is off until a client opts in.
    pub const ELECTRON: Traits = Traits(1);
    /// `cmd` shortcuts go through the front app's menu bar, so they need the app in front.
    pub const CMD_NEEDS_FRONT: Traits = Traits(1 << 1);
    /// Comes to the front by itself some time after it is launched or acted on.
    pub const LATE_FRONT: Traits = Traits(1 << 2);
    /// Refused `perform scroll_to_visible`.
    pub const NO_SCROLL_TO_VISIBLE: Traits = Traits(1 << 3);
    /// Refused `perform increment` or `decrement`.
    pub const NO_INCREMENT: Traits = Traits(1 << 4);
    /// Refused `set_value`.
    pub const NO_SET_VALUE: Traits = Traits(1 << 5);
    /// A read of it came back with no elements.
    pub const EMPTY_TREE: Traits = Traits(1 << 6);

    pub const fn or(self, o: Traits) -> Traits { Traits(self.0 | o.0) }
    pub const fn has(self, o: Traits) -> bool { self.0 & o.0 == o.0 }
}

/// Something that happened, reduced to a fact about the app. Never carries content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lesson {
    /// Text typed into the app while it was behind was read back exactly.
    TypedVerified,
    /// ... went in, but could not be read back.
    TypedUnread,
    /// ... did not read back as it should have (`verify_failed`).
    TypedFailed,
    /// A `cmd` chord was refused because the app was not in front.
    CmdNeedsFront,
    /// The app answered `unsupported` to one of these.
    NoScrollToVisible,
    NoIncrement,
    NoSetValue,
    /// A read of the app had no elements.
    EmptyTree,
    /// It came to the front some time after an action.
    LateFront,
    /// It is an Electron app (the accessibility opt-in applies).
    Electron,
}

/// What an action's result says about the app, if anything. `in_front` is whether the app was in front
/// when the action began (`None`: the backend cannot tell, which teaches nothing about typing in the
/// background). `result` is `Ok(verified)` or the error. Pure.
pub fn lesson(action: &Action, in_front: Option<bool>, result: Result<bool, ErrorCode>) -> Option<Lesson> {
    use ErrorCode::{ForegroundRequired, Unsupported, VerifyFailed};
    match (action, result) {
        (Action::TypeText(_) | Action::TypeSecret { .. }, r) if in_front == Some(false) => match r {
            Ok(true) => Some(Lesson::TypedVerified),
            Ok(false) => Some(Lesson::TypedUnread),
            Err(VerifyFailed) => Some(Lesson::TypedFailed),
            Err(_) => None, // refused or failed for another reason: not about the app
        },
        (Action::Key(_), Err(ForegroundRequired)) => Some(Lesson::CmdNeedsFront),
        (Action::Perform(_, Verb::ScrollToVisible), Err(Unsupported)) => Some(Lesson::NoScrollToVisible),
        (Action::Perform(_, Verb::Increment | Verb::Decrement), Err(Unsupported)) => Some(Lesson::NoIncrement),
        (Action::SetValue(..), Err(Unsupported)) => Some(Lesson::NoSetValue),
        _ => None,
    }
}

/// What is known about one app before this process has seen it do anything: from `docs/focus.md` and the
/// roadmap notes. Names are compared in lower case, exactly.
const DEFAULTS: &[(&[&str], Traits)] = &[
    // Electron apps read as empty or partial until the accessibility opt-in; VS Code was seen taking the front
    // 3 to 6 s after a quiet launch; a cmd chord went to the front app's menu bar, not to a background app
    (&["code", "visual studio code"], Traits::ELECTRON.or(Traits::LATE_FRONT).or(Traits::CMD_NEEDS_FRONT)),
    (&["slack", "t3 code"], Traits::ELECTRON.or(Traits::CMD_NEEDS_FRONT)),
    // measured on a background TextEdit: cmd+a and cmd+z were ignored; a text area refuses both verbs
    (&["textedit"], Traits::CMD_NEEDS_FRONT.or(Traits::NO_SCROLL_TO_VISIBLE).or(Traits::NO_INCREMENT)),
];

/// The shipped facts for an app (by name, case-insensitive).
pub fn defaults_for(app: &str) -> Traits {
    let name = key(app);
    DEFAULTS.iter().find(|(names, _)| names.contains(&name.as_str())).map_or(Traits::NONE, |(_, t)| *t)
}

fn key(app: &str) -> String { app.trim().to_lowercase() }

/// How typing into the app while it was behind has gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Typing { ok: u32, unread: u32, failed: u32 }

impl Typing {
    fn phrase(self) -> Option<&'static str> {
        match (self.ok, self.unread, self.failed) {
            (0, 0, 0) => None,
            (_, _, f) if f > 0 => Some("background typing failed read-back"),
            (o, u, _) if o > 0 && u > 0 => Some("background typing only sometimes read back"),
            (0, _, _) => Some("background typing not read back"),
            _ => Some("background typing verified"),
        }
    }
}

/// The hint for an app from its facts and typing record, in a fixed order of importance, at most
/// `MAX_HINT_CHARS` characters (whole parts only). `None` when there is nothing to say. Pure.
fn hint_line(t: Traits, typing: Typing) -> Option<String> {
    let both = t.has(Traits::NO_SCROLL_TO_VISIBLE) && t.has(Traits::NO_INCREMENT);
    let parts: [Option<&str>; 8] = [
        t.has(Traits::ELECTRON).then_some("Electron app"),
        typing.phrase(),
        t.has(Traits::CMD_NEEDS_FRONT).then_some("cmd shortcuts need it in front"),
        t.has(Traits::LATE_FRONT).then_some("may take the front seconds after launch or an action"),
        if both { Some("no scroll_to_visible/increment on some controls") }
            else if t.has(Traits::NO_SCROLL_TO_VISIBLE) { Some("no scroll_to_visible on some controls") }
            else if t.has(Traits::NO_INCREMENT) { Some("no increment on some controls") } else { None },
        t.has(Traits::NO_SET_VALUE).then_some("set_value unsupported on some controls"),
        t.has(Traits::EMPTY_TREE).then_some("a read came back empty"),
        None,
    ];
    let mut line = String::new();
    for p in parts.into_iter().flatten() {
        let next = if line.is_empty() { p.to_string() } else { format!("{line}; {p}") };
        if next.chars().count() <= MAX_HINT_CHARS { line = next; }
    }
    (!line.is_empty()).then_some(line)
}

#[derive(Debug, Clone, Copy, Default)]
struct Profile { traits: Traits, typing: Typing, probed: bool }

/// What this process has learned, per app name, and which hint each session was last shown.
#[derive(Debug, Default)]
pub struct Fingerprints {
    apps: HashMap<String, Profile>,
    /// (session, app) -> the hint that session was last shown for it.
    told: HashMap<(String, String), String>,
}

impl Fingerprints {
    fn profile_mut(&mut self, app: &str) -> Option<&mut Profile> {
        let k = key(app);
        if !self.apps.contains_key(&k) && self.apps.len() >= MAX_APPS { return None; }
        Some(self.apps.entry(k).or_default())
    }

    /// Record a lesson about an app that was just read or acted on successfully.
    pub fn learn(&mut self, app: &str, l: Lesson) {
        let Some(p) = self.profile_mut(app) else { return };
        match l {
            Lesson::TypedVerified => p.typing.ok = p.typing.ok.saturating_add(1),
            Lesson::TypedUnread => p.typing.unread = p.typing.unread.saturating_add(1),
            Lesson::TypedFailed => p.typing.failed = p.typing.failed.saturating_add(1),
            Lesson::CmdNeedsFront => p.traits = p.traits.or(Traits::CMD_NEEDS_FRONT),
            Lesson::NoScrollToVisible => p.traits = p.traits.or(Traits::NO_SCROLL_TO_VISIBLE),
            Lesson::NoIncrement => p.traits = p.traits.or(Traits::NO_INCREMENT),
            Lesson::NoSetValue => p.traits = p.traits.or(Traits::NO_SET_VALUE),
            Lesson::EmptyTree => p.traits = p.traits.or(Traits::EMPTY_TREE),
            Lesson::LateFront => p.traits = p.traits.or(Traits::LATE_FRONT),
            Lesson::Electron => p.traits = p.traits.or(Traits::ELECTRON),
        }
    }

    /// Ask the platform whether the app is an Electron app, once per app per process (`is_electron` is only
    /// called the first time).
    pub fn probe_electron(&mut self, app: &str, is_electron: impl FnOnce() -> bool) {
        let Some(p) = self.profile_mut(app) else { return };
        if p.probed { return; }
        p.probed = true;
        if is_electron() { p.traits = p.traits.or(Traits::ELECTRON); }
    }

    /// The hint for an app now: what was learned, and the shipped defaults when `shipped` (the platform says
    /// they were measured on it).
    pub fn hint(&self, app: &str, shipped: bool) -> Option<String> {
        let learned = self.apps.get(&key(app)).copied().unwrap_or_default();
        let known = if shipped { defaults_for(app).or(learned.traits) } else { learned.traits };
        hint_line(known, learned.typing)
    }

    /// The hint to put in front of `session` for `app`: the first time it reads it, and again only if what is
    /// known has changed since it was last told. `None` when there is nothing to say or it was already said.
    pub fn hint_for(&mut self, session: &str, app: &str, shipped: bool) -> Option<String> {
        let now = self.hint(app, shipped)?;
        let k = (session.to_string(), key(app));
        if self.told.get(&k) == Some(&now) { return None; }
        if self.told.len() >= MAX_TOLD { self.told.clear(); }
        self.told.insert(k, now.clone());
        Some(now)
    }

    /// Whether the platform probe reported this app as Electron (never the static `DEFAULTS` table).
    pub fn learned_electron(&self, app: &str) -> bool {
        self.apps.get(&key(app)).is_some_and(|p| p.traits.has(Traits::ELECTRON))
    }

    /// Forget what a session was told (it closed). What was learned about apps stays: it carries no content.
    pub fn forget_session(&mut self, session: &str) { self.told.retain(|(s, _), _| s != session); }

    #[cfg(test)]
    fn apps_known(&self) -> usize { self.apps.len() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ElementId;

    fn el() -> ElementId { ElementId("0.1".into()) }

    #[test]
    fn what_an_action_taught_is_decided_by_its_kind_and_result() {
        use ErrorCode::*;
        let ty = || Action::TypeText("secret words".into());
        let key = || Action::Key("cmd+a".into());
        let perform = |v| Action::Perform(el(), v);
        // (action, was the app in front, result) -> lesson
        let cases = vec![
            (ty(), Some(false), Ok(true), Some(Lesson::TypedVerified)),
            (ty(), Some(false), Ok(false), Some(Lesson::TypedUnread)),
            (ty(), Some(false), Err(VerifyFailed), Some(Lesson::TypedFailed)),
            (ty(), Some(true), Ok(true), None),          // in front: that says nothing about background typing
            (ty(), Some(true), Err(VerifyFailed), None),
            (ty(), None, Ok(true), None),                // cannot tell whether it was in front
            (ty(), Some(false), Err(UserActive), None),  // held back for the person: not about the app
            (ty(), Some(false), Err(PolicyBlocked), None),
            (ty(), Some(false), Err(Unsupported), None),
            (key(), Some(false), Err(ForegroundRequired), Some(Lesson::CmdNeedsFront)),
            (key(), Some(true), Ok(false), None),
            (key(), Some(false), Err(UserActive), None),
            (perform(Verb::ScrollToVisible), None, Err(Unsupported), Some(Lesson::NoScrollToVisible)),
            (perform(Verb::Increment), None, Err(Unsupported), Some(Lesson::NoIncrement)),
            (perform(Verb::Decrement), None, Err(Unsupported), Some(Lesson::NoIncrement)),
            (perform(Verb::Focus), None, Err(Unsupported), None),
            (perform(Verb::Select { start: 0, len: 1 }), None, Err(Unsupported), None),
            (perform(Verb::ScrollToVisible), None, Err(NotFound), None),
            (perform(Verb::ScrollToVisible), None, Ok(true), None),
            (Action::SetValue(el(), "x".into()), None, Err(Unsupported), Some(Lesson::NoSetValue)),
            (Action::SetValue(el(), "x".into()), None, Err(VerifyFailed), None),
            (Action::SetValue(el(), "x".into()), None, Ok(true), None),
            (Action::Click(el()), Some(false), Err(Unsupported), None),
            (Action::Activate, Some(false), Ok(true), None),
        ];
        for (a, front, r, want) in cases {
            assert_eq!(lesson(&a, front, r), want, "{a:?} front {front:?} {r:?}");
        }
    }

    #[test]
    fn shipped_defaults_are_found_by_name_ignoring_case_and_spaces_at_the_ends() {
        for name in ["Code", "code", " Visual Studio Code ", "VISUAL STUDIO CODE"] {
            let t = defaults_for(name);
            assert!(t.has(Traits::ELECTRON) && t.has(Traits::LATE_FRONT) && t.has(Traits::CMD_NEEDS_FRONT), "{name}");
        }
        for name in ["Slack", "T3 Code"] { assert!(defaults_for(name).has(Traits::ELECTRON), "{name}"); }
        let te = defaults_for("TextEdit");
        assert!(te.has(Traits::NO_SCROLL_TO_VISIBLE) && te.has(Traits::NO_INCREMENT) && te.has(Traits::CMD_NEEDS_FRONT) && !te.has(Traits::ELECTRON));
        // nothing is assumed about an app that is not in the table, nor about a lookalike
        for name in ["Finder", "", "Code Helper", "TextEdit 2", "Zen"] { assert_eq!(defaults_for(name), Traits::NONE, "{name:?}"); }
    }

    #[test]
    fn the_hint_is_built_from_facts_in_a_fixed_order() {
        let typing = |ok, unread, failed| Typing { ok, unread, failed };
        let cases: Vec<(Traits, Typing, Option<&str>)> = vec![
            (Traits::NONE, typing(0, 0, 0), None),
            (Traits::ELECTRON, typing(0, 0, 0), Some("Electron app")),
            (Traits::ELECTRON.or(Traits::CMD_NEEDS_FRONT), typing(3, 0, 0), Some("Electron app; background typing verified; cmd shortcuts need it in front")),
            (Traits::NONE, typing(0, 2, 0), Some("background typing not read back")),
            (Traits::NONE, typing(1, 2, 0), Some("background typing only sometimes read back")),
            (Traits::NONE, typing(5, 2, 1), Some("background typing failed read-back")),
            (Traits::NO_SCROLL_TO_VISIBLE, typing(0, 0, 0), Some("no scroll_to_visible on some controls")),
            (Traits::NO_INCREMENT, typing(0, 0, 0), Some("no increment on some controls")),
            (Traits::NO_SCROLL_TO_VISIBLE.or(Traits::NO_INCREMENT), typing(0, 0, 0), Some("no scroll_to_visible/increment on some controls")),
            (Traits::NO_SET_VALUE.or(Traits::EMPTY_TREE), typing(0, 0, 0), Some("set_value unsupported on some controls; a read came back empty")),
            (Traits::LATE_FRONT, typing(0, 0, 0), Some("may take the front seconds after launch or an action")),
        ];
        for (t, ty, want) in cases { assert_eq!(hint_line(t, ty).as_deref(), want, "{t:?} {ty:?}"); }
    }

    #[test]
    fn a_hint_is_never_longer_than_the_limit_and_never_cut_in_the_middle_of_a_part() {
        let all = Traits::ELECTRON.or(Traits::CMD_NEEDS_FRONT).or(Traits::LATE_FRONT).or(Traits::NO_SCROLL_TO_VISIBLE).or(Traits::NO_INCREMENT).or(Traits::NO_SET_VALUE).or(Traits::EMPTY_TREE);
        let line = hint_line(all, Typing { ok: 1, unread: 1, failed: 1 }).unwrap();
        assert!(line.chars().count() <= MAX_HINT_CHARS, "{} chars: {line}", line.chars().count());
        // the most useful parts come first and survive
        assert!(line.starts_with("Electron app; background typing failed read-back; cmd shortcuts need it in front"), "{line}");
        // every part present is a whole one
        let known = ["Electron app", "background typing failed read-back", "cmd shortcuts need it in front", "may take the front seconds after launch or an action", "no scroll_to_visible/increment on some controls", "set_value unsupported on some controls", "a read came back empty"];
        for p in line.split("; ") { assert!(known.contains(&p), "{p:?} in {line}"); }
        // every combination of the facts stays inside the limit
        for bits in 0u16..128 {
            for typing in [Typing::default(), Typing { ok: 1, unread: 0, failed: 0 }, Typing { ok: 0, unread: 0, failed: 2 }] {
                if let Some(l) = hint_line(Traits(bits), typing) { assert!(l.chars().count() <= MAX_HINT_CHARS, "{bits:b}: {l}"); }
            }
        }
    }

    #[test]
    fn a_lesson_changes_the_hint_and_nothing_else_is_kept() {
        let mut f = Fingerprints::default();
        assert_eq!(f.hint("Notes", true), None);
        f.learn("Notes", Lesson::TypedVerified);
        f.learn("Notes", Lesson::CmdNeedsFront);
        assert_eq!(f.hint("Notes", true).as_deref(), Some("background typing verified; cmd shortcuts need it in front"));
        f.learn("Notes", Lesson::TypedFailed);
        assert_eq!(f.hint("Notes", true).as_deref(), Some("background typing failed read-back; cmd shortcuts need it in front"));
        assert_eq!(f.hint("Mail", true), None, "another app is untouched");
        assert_eq!(f.hint(" notes ", true).as_deref(), f.hint("Notes", true).as_deref(), "keyed by name, case and edge spaces aside");
        // learned facts add to the shipped ones
        f.learn("TextEdit", Lesson::NoSetValue);
        let h = f.hint("TextEdit", true).unwrap();
        assert!(h.contains("cmd shortcuts need it in front") && h.contains("no scroll_to_visible/increment") && h.contains("set_value unsupported"), "{h}");
        // the counters do not overflow
        let mut p = Profile::default();
        p.typing.ok = u32::MAX;
        f.apps.insert("full".into(), p);
        f.learn("full", Lesson::TypedVerified);
        assert_eq!(f.apps["full"].typing.ok, u32::MAX);
    }

    #[test]
    fn the_shipped_table_only_counts_where_the_platform_says_it_was_measured() {
        let mut f = Fingerprints::default();
        assert_eq!(f.hint("TextEdit", false), None, "a platform that never measured it: nothing assumed");
        assert!(f.hint("TextEdit", true).is_some());
        // what was learned counts either way
        f.learn("TextEdit", Lesson::CmdNeedsFront);
        assert_eq!(f.hint("TextEdit", false).as_deref(), Some("cmd shortcuts need it in front"));
        assert!(f.hint_for("s", "Code", false).is_none());
    }

    #[test]
    fn the_electron_probe_asks_once_per_app() {
        let mut f = Fingerprints::default();
        let mut asked = 0;
        for _ in 0..3 { f.probe_electron("Obsidian", || { asked += 1; true }); }
        assert_eq!(asked, 1);
        assert_eq!(f.hint("Obsidian", true).as_deref(), Some("Electron app"));
        f.probe_electron("Finder", || false);
        f.probe_electron("Finder", || panic!("asked again"));
        assert_eq!(f.hint("Finder", true), None);
    }

    #[test]
    fn a_session_is_told_once_and_again_only_when_something_new_is_known() {
        let mut f = Fingerprints::default();
        assert_eq!(f.hint_for("s1", "TextEdit", true).as_deref(), f.hint("TextEdit", true).as_deref());
        assert_eq!(f.hint_for("s1", "TextEdit", true), None, "already told");
        assert!(f.hint_for("s2", "TextEdit", true).is_some(), "another session is told for itself");
        f.learn("TextEdit", Lesson::TypedVerified);
        let h = f.hint_for("s1", "TextEdit", true).unwrap();
        assert!(h.contains("background typing verified"), "{h}");
        assert_eq!(f.hint_for("s1", "TextEdit", true), None);
        assert_eq!(f.hint_for("s1", "Finder", true), None, "nothing to say about it");
        f.forget_session("s1");
        assert!(f.hint_for("s1", "TextEdit", true).is_some(), "a new session of the same name starts told nothing");
        assert_eq!(f.hint_for("s2", "TextEdit", true).as_deref(), Some(h.as_str()), "s2 had not been told the newer hint");
    }

    #[test]
    fn what_is_kept_is_bounded() {
        let mut f = Fingerprints::default();
        for i in 0..(MAX_APPS + 50) { f.learn(&format!("App {i}"), Lesson::EmptyTree); }
        assert_eq!(f.apps_known(), MAX_APPS, "an agent naming many apps cannot grow it");
        assert_eq!(f.hint("App 0", true).as_deref(), Some("a read came back empty"), "the ones kept still work");
        assert_eq!(f.hint(&format!("App {}", MAX_APPS + 10), true), None);
        for i in 0..(MAX_TOLD + 10) { f.hint_for(&format!("s{i}"), "App 0", true); }
        assert!(f.told.len() <= MAX_TOLD);
    }
}
