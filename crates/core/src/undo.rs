//! Undo for value changes. A backend that changed a text value (set, append, typing) says what the whole
//! value was before and after in `Outcome::undo`; the engine keeps the last few per session and app, and
//! `Action::Undo` writes the "before" back, but only while the element still holds exactly the "after":
//! if anything else changed it since (the person, another session, the app itself), nothing is restored.
//!
//! What is kept: whole values, not the shortened `before`/`after` an outcome shows. Never a password
//! field's (the backends refuse to read or write one, and `keep` refuses a record that names one anyway),
//! and never a change too large to keep (`MAX_BYTES`). The stack is per (session, app), `MAX_DEPTH` deep,
//! and dropped when its session closes.
use crate::Node;
use std::collections::HashMap;

/// Changes kept per session and app; the oldest is forgotten first.
pub const MAX_DEPTH: usize = 20;
/// A change whose before and after together are longer than this (in bytes) is not kept.
pub const MAX_BYTES: usize = 1 << 20;

/// One value change of one element, with enough to find it again and to check it is unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoRecord {
    pub id: String,
    pub role: String,
    pub title: String,
    pub before: String,
    pub after: String,
}

impl UndoRecord {
    pub fn new(id: impl Into<String>, role: impl Into<String>, title: impl Into<String>, before: impl Into<String>, after: impl Into<String>) -> Self {
        Self { id: id.into(), role: role.into(), title: title.into(), before: before.into(), after: after.into() }
    }

    /// Whether this record may be kept at all.
    pub fn keepable(&self) -> bool {
        !self.id.is_empty()
            && self.before != self.after
            && !self.role.contains("Secure")
            && self.before.len() + self.after.len() <= MAX_BYTES
    }
}

/// Why a change cannot be put back now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The element is not there any more, or the id now names a different one (another role or title).
    Gone,
    /// The element is there but its value is not what the recorded change left.
    ChangedSince,
}

/// Whether `rec` can be undone given the element now at its id (`None` if there is none). Pure: the whole of
/// the safety rule. A missing value reads as empty (an empty text control has no value to show).
pub fn check(rec: &UndoRecord, now: Option<&Node>) -> Result<(), Refusal> {
    let Some(n) = now else { return Err(Refusal::Gone) };
    if n.role != rec.role || n.title != rec.title { return Err(Refusal::Gone); }
    if n.value.as_deref().unwrap_or("") != rec.after { return Err(Refusal::ChangedSince); }
    Ok(())
}

/// The kept changes, by (session, app).
#[derive(Default)]
pub(crate) struct Stacks {
    by: HashMap<(String, String), Vec<UndoRecord>>,
}

impl Stacks {
    /// Keep `rec` for this session and app if it may be kept; true when it was.
    pub fn keep(&mut self, key: (String, String), rec: UndoRecord) -> bool {
        if !rec.keepable() { return false; }
        let s = self.by.entry(key).or_default();
        s.push(rec);
        if s.len() > MAX_DEPTH { s.remove(0); }
        true
    }

    pub fn last(&self, key: &(String, String)) -> Option<&UndoRecord> { self.by.get(key).and_then(|s| s.last()) }

    pub fn pop(&mut self, key: &(String, String)) -> Option<UndoRecord> {
        let s = self.by.get_mut(key)?;
        let r = s.pop();
        if s.is_empty() { self.by.remove(key); }
        r
    }

    #[cfg(test)]
    pub fn depth(&self, key: &(String, String)) -> usize { self.by.get(key).map_or(0, Vec::len) }

    /// Forget everything a session kept (it closed).
    pub fn forget(&mut self, actor: &str) { self.by.retain(|(a, _), _| a != actor); }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec() -> UndoRecord { UndoRecord::new("0.1", "AXTextArea", "Body", "old", "new") }
    fn node(role: &str, title: &str, value: Option<&str>) -> Node {
        let n = Node::new("0.1", role).with_title(title);
        match value { Some(v) => n.with_value(v), None => n }
    }

    #[test]
    fn a_change_is_undoable_only_while_the_element_holds_exactly_what_it_left() {
        let r = rec();
        for (now, want) in [
            (Some(node("AXTextArea", "Body", Some("new"))), Ok(())),
            (Some(node("AXTextArea", "Body", Some("new!"))), Err(Refusal::ChangedSince)),   // someone appended
            (Some(node("AXTextArea", "Body", Some("old"))), Err(Refusal::ChangedSince)),    // someone already put it back
            (Some(node("AXTextArea", "Body", Some("New"))), Err(Refusal::ChangedSince)),    // case counts
            (Some(node("AXTextArea", "Body", Some("new "))), Err(Refusal::ChangedSince)),   // so does a trailing space
            (Some(node("AXTextArea", "Body", None)), Err(Refusal::ChangedSince)),           // emptied
            (Some(node("AXTextField", "Body", Some("new"))), Err(Refusal::Gone)),           // the id is another kind of element now
            (Some(node("AXTextArea", "Notes", Some("new"))), Err(Refusal::Gone)),           // or another one by name
            (None, Err(Refusal::Gone)),
        ] {
            assert_eq!(check(&r, now.as_ref()), want, "{now:?}");
        }
        // an empty control has no value to show: that is an empty "after"
        let cleared = UndoRecord::new("0.1", "AXTextArea", "Body", "text", "");
        assert_eq!(check(&cleared, Some(&node("AXTextArea", "Body", None))), Ok(()));
        assert_eq!(check(&cleared, Some(&node("AXTextArea", "Body", Some("x")))), Err(Refusal::ChangedSince));
    }

    #[test]
    fn what_may_be_kept() {
        assert!(rec().keepable());
        assert!(!UndoRecord::new("", "AXTextArea", "", "a", "b").keepable(), "no id to find it by");
        assert!(!UndoRecord::new("0.1", "AXTextArea", "", "same", "same").keepable(), "nothing changed");
        assert!(!UndoRecord::new("0.1", "AXSecureTextField", "Password", "a", "b").keepable(), "never a password");
        assert!(!UndoRecord::new("0.1", "AXTextField", "", "x".repeat(MAX_BYTES), "y").keepable(), "too large");
        assert!(UndoRecord::new("0.1", "AXTextField", "", "x".repeat(MAX_BYTES - 1), "y").keepable());
    }

    #[test]
    fn the_stack_is_per_session_and_app_bounded_and_last_in_first_out() {
        let mut s = Stacks::default();
        let (a, b, other) = (("s1".to_string(), "App".to_string()), ("s1".to_string(), "Other".to_string()), ("s2".to_string(), "App".to_string()));
        for i in 0..(MAX_DEPTH + 5) { assert!(s.keep(a.clone(), UndoRecord::new("0.1", "AXTextArea", "", format!("v{i}"), format!("v{}", i + 1)))); }
        assert_eq!(s.depth(&a), MAX_DEPTH);
        assert_eq!(s.last(&a).unwrap().after, format!("v{}", MAX_DEPTH + 5), "the newest is on top");
        assert_eq!(s.pop(&a).unwrap().before, format!("v{}", MAX_DEPTH + 4));
        assert_eq!(s.depth(&b) + s.depth(&other), 0, "another app or session sees none of it");
        assert!(s.last(&other).is_none() && s.pop(&b).is_none());
        // the oldest was dropped to make room: popping everything leaves exactly MAX_DEPTH - 1 more
        let mut n = 0;
        while s.pop(&a).is_some() { n += 1; }
        assert_eq!(n, MAX_DEPTH - 1);
        assert!(!s.keep(a.clone(), UndoRecord::new("", "AXTextArea", "", "a", "b")));
        assert_eq!(s.depth(&a), 0);
        s.keep(a.clone(), rec());
        s.keep(other.clone(), rec());
        s.forget("s1");
        assert_eq!((s.depth(&a), s.depth(&other)), (0, 1), "closing a session drops only its own");
    }
}
