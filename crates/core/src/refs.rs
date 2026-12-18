//! Short element names for what a model reads (R2.9): `e12` instead of the position `0.4.2.0.12`.
//!
//! A ref is an alias, not a new kind of id: it stands for one `(app, position)` pair for as long as the session
//! lives, so it means exactly what the position would have meant (a self-healing engine treats both alike), and a
//! position still works anywhere a ref does. It names a position, not an element: after a row above it is removed
//! the same ref points at whatever now sits there. A position keeps its ref across reads and deltas, and a number
//! is never given to a second position. Apps are matched exactly (`Foo` and `foo` are two apps). When the table is
//! full it is emptied (the counter is not), so an old ref is refused as unknown rather than re-pointed.
use std::collections::HashMap;

/// How many refs one session keeps before the table starts over.
pub const MAX_REFS: usize = 50_000;

#[derive(Debug, Default)]
pub struct RefTable {
    next: u64,
    by_ref: HashMap<u64, (String, String)>,
    by_key: HashMap<(String, String), u64>,
}

/// Why a ref could not be turned back into a position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefError {
    /// Never given out in this session, or given out before the table was emptied.
    Unknown,
    /// It names an element of another app.
    OtherApp(String),
}

/// `s` as a ref number, when it is one: `e` and 1 to 9 digits, no sign, no leading zero.
fn number(s: &str) -> Option<u64> {
    let d = s.strip_prefix('e')?;
    (!d.is_empty() && d.len() <= 9 && !d.starts_with('0') && d.bytes().all(|b| b.is_ascii_digit()))
        .then(|| d.parse().ok())?
}

/// Whether `s` is shaped like a ref (positions are digits and dots, so the two cannot be confused).
pub fn is_ref(s: &str) -> bool {
    number(s).is_some()
}

impl RefTable {
    /// The ref for this element, made on first sight.
    pub fn name(&mut self, app: &str, path: &str) -> String {
        let key = (app.to_string(), path.to_string());
        if let Some(n) = self.by_key.get(&key) {
            return format!("e{n}");
        }
        if self.by_key.len() >= MAX_REFS {
            self.by_key.clear();
            self.by_ref.clear();
        }
        self.next += 1;
        self.by_ref.insert(self.next, key.clone());
        self.by_key.insert(key, self.next);
        format!("e{}", self.next)
    }

    /// The position a ref stands for. `app` (when known) must be the app it was given for.
    pub fn resolve(&self, r: &str, app: Option<&str>) -> Result<&str, RefError> {
        let (owner, path) = number(r)
            .and_then(|n| self.by_ref.get(&n))
            .ok_or(RefError::Unknown)?;
        match app {
            Some(a) if a != owner => Err(RefError::OtherApp(owner.clone())),
            _ => Ok(path),
        }
    }

    pub fn len(&self) -> usize {
        self.by_key.len()
    }
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_are_numbered_in_order_and_stay_the_same_for_the_same_element() {
        let mut t = RefTable::default();
        assert_eq!(
            (
                t.name("Finder", "0.1"),
                t.name("Finder", ""),
                t.name("Finder", "0.1")
            ),
            ("e1".into(), "e2".into(), "e1".into())
        );
        assert_ne!(
            t.name("finder", "0.1"),
            "e1",
            "an app name is matched exactly: `finder` is not `Finder`"
        );
        assert_ne!(
            t.name("TextEdit", "0.1"),
            "e1",
            "the same position in another app is another element"
        );
    }

    #[test]
    fn a_ref_resolves_to_its_position_and_only_for_its_app() {
        let mut t = RefTable::default();
        let r = t.name("Finder", "0.4.2");
        assert_eq!(t.resolve(&r, Some("Finder")), Ok("0.4.2"));
        assert_eq!(
            t.resolve(&r, Some("FINDER")),
            Err(RefError::OtherApp("Finder".into()))
        );
        assert_eq!(t.resolve(&r, None), Ok("0.4.2"));
        assert_eq!(
            t.resolve(&r, Some("TextEdit")),
            Err(RefError::OtherApp("Finder".into()))
        );
        assert_eq!(t.resolve("e99", None), Err(RefError::Unknown));
        assert_eq!(
            t.resolve("0.4.2", None),
            Err(RefError::Unknown),
            "a position is not a ref"
        );
    }

    #[test]
    fn only_e_and_a_plain_number_is_a_ref() {
        for ok in ["e1", "e12", "e999999999"] {
            assert!(is_ref(ok), "{ok}");
        }
        for bad in [
            "",
            "e",
            "e0",
            "e01",
            "e-1",
            "e+1",
            "E1",
            "e1.2",
            "e1 ",
            " e1",
            "e1000000000",
            "0.1",
            "ee1",
            "o1",
            "e१",
        ] {
            assert!(!is_ref(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_full_table_starts_over_without_ever_reusing_a_number() {
        let mut t = RefTable::default();
        let first = t.name("A", "x");
        for i in 0..MAX_REFS {
            t.name("A", &format!("p{i}"));
        }
        assert!(t.len() <= MAX_REFS);
        assert_eq!(
            t.resolve(&first, None),
            Err(RefError::Unknown),
            "an old ref is refused, not re-pointed"
        );
        let again = t.name("A", "x");
        assert_ne!(again, first);
    }
}
