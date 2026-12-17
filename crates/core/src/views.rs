//! Versioned reads: what a session was last shown of each app, so the next read can say only what changed.

use crate::delta::{diff, TreeDelta};
use crate::Node;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

/// How many served views are kept for one app of one session. A `since` older than these is unknown
/// and gets a full read.
pub const KEPT_VIEWS: usize = 4;
/// How many (session, app) pairs are kept; the one read longest ago is dropped first.
const KEPT_APPS: usize = 64;

/// Which earlier read a delta is against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    /// The read that was given this version.
    Version(u64),
    /// The most recent read of this app (made the same way: menus open or closed) in this session.
    Latest,
}

/// The answer to a versioned read.
#[derive(Debug, Clone, PartialEq)]
pub enum TreeRead {
    /// The whole tree. `version` is what to pass as `since` next time; `None` from a backend that
    /// does not number its reads (an older daemon).
    Full { version: Option<u64>, tree: Node },
    /// Only what changed since the read numbered `base`, which this session was given. `version` is the
    /// number of this read (the same as `base` when nothing changed).
    Delta { version: u64, base: u64, delta: TreeDelta },
}

/// `TreeRead` as it goes over the wire: `{version, full}` or `{version, base, delta}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeReadWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full: Option<Node>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<TreeDelta>,
}

impl From<TreeRead> for TreeReadWire {
    fn from(r: TreeRead) -> Self {
        match r {
            TreeRead::Full { version, tree } => Self { version, full: Some(tree), base: None, delta: None },
            TreeRead::Delta { version, base, delta } => Self { version: Some(version), full: None, base: Some(base), delta: Some(delta) },
        }
    }
}

impl TreeReadWire {
    /// `None` if it says neither a tree nor a delta (not an answer to a versioned read).
    pub fn into_read(self) -> Option<TreeRead> {
        match (self.full, self.delta, self.version, self.base) {
            (Some(tree), None, version, _) => Some(TreeRead::Full { version, tree }),
            (None, Some(delta), Some(version), Some(base)) => Some(TreeRead::Delta { version, base, delta }),
            _ => None,
        }
    }
}

struct Served {
    version: u64,
    menus: bool,
    tree: Node,
}

#[derive(Default)]
struct AppViews {
    next: u64,
    kept: VecDeque<Served>,
    touched: u64,
}

/// The last few views served to each (session, app).
#[derive(Default)]
pub struct Views {
    apps: HashMap<(String, String), AppViews>,
    clock: u64,
}

impl Views {
    /// Number a freshly read `tree` and, if `since` names a view this session still has, say what changed
    /// against it. A full read is given instead when `since` is not a view kept for this (session, app),
    /// was read with the other `menus` setting, or when the delta would not be smaller than the view.
    pub fn read(&mut self, key: (String, String), menus: bool, tree: Node, since: Option<Base>) -> TreeRead {
        self.clock += 1;
        let clock = self.clock;
        if !self.apps.contains_key(&key) && self.apps.len() >= KEPT_APPS {
            if let Some(oldest) = self.apps.iter().min_by_key(|(_, a)| a.touched).map(|(k, _)| k.clone()) { self.apps.remove(&oldest); }
        }
        let app = self.apps.entry(key).or_default();
        app.touched = clock;
        let base = since.and_then(|b| match b {
            Base::Version(v) => app.kept.iter().find(|s| s.version == v && s.menus == menus),
            Base::Latest => app.kept.iter().rev().find(|s| s.menus == menus),
        });
        let delta = base.map(|b| (b.version, diff(&b.tree, &tree)));
        // an unchanged read keeps its number: the same content is the same version
        let version = match app.kept.iter().rev().find(|s| s.menus == menus && s.tree == tree) {
            Some(same) => same.version,
            None => {
                app.next += 1;
                let version = app.next;
                app.kept.push_back(Served { version, menus, tree: tree.clone() });
                while app.kept.len() > KEPT_VIEWS { app.kept.pop_front(); }
                version
            }
        };
        match delta {
            Some((base, d)) if d.render().len() < tree.render_view_with(false).len() => TreeRead::Delta { version, base, delta: d },
            _ => TreeRead::Full { version: Some(version), tree },
        }
    }

    #[cfg(test)]
    pub(crate) fn tracked(&self) -> usize { self.apps.len() }

    /// Forget everything a session was shown.
    pub fn forget(&mut self, session: &str) { self.apps.retain(|(s, _), _| s != session); }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(v: &str) -> Node {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title("Doc").with_children(vec![
            Node::new("", "AXButton").with_title("A button with a long enough label"),
            Node::new("", "AXButton").with_title("Another button with a long label"),
            Node::new("", "AXTextArea").with_value(v),
        ])]);
        t.assign_ids();
        t
    }
    fn key(s: &str, a: &str) -> (String, String) { (s.into(), a.into()) }
    fn version(r: &TreeRead) -> u64 { match r { TreeRead::Full { version, .. } => version.unwrap(), TreeRead::Delta { version, .. } => *version } }

    #[test]
    fn versions_count_up_and_an_unchanged_read_keeps_its_number() {
        let mut v = Views::default();
        assert_eq!(version(&v.read(key("s", "App"), true, tree("a"), None)), 1);
        assert_eq!(version(&v.read(key("s", "App"), true, tree("a"), None)), 1, "same content, same version");
        assert_eq!(version(&v.read(key("s", "App"), true, tree("b"), None)), 2);
        assert_eq!(version(&v.read(key("s", "Other"), true, tree("a"), None)), 1, "numbered per app");
    }

    #[test]
    fn since_a_kept_version_returns_only_the_change() {
        let mut v = Views::default();
        v.read(key("s", "App"), true, tree("a"), None);
        let r = v.read(key("s", "App"), true, tree("ab"), Some(Base::Version(1)));
        let TreeRead::Delta { version, base, delta } = r else { panic!("expected a delta") };
        assert_eq!((version, base), (2, 1));
        assert_eq!(delta.changed.len(), 1);
        assert_eq!(delta.changed[0].id, "0.2");
    }

    #[test]
    fn nothing_changed_is_an_empty_delta_with_the_same_version() {
        let mut v = Views::default();
        v.read(key("s", "App"), true, tree("a"), None);
        let TreeRead::Delta { version, base, delta } = v.read(key("s", "App"), true, tree("a"), Some(Base::Version(1))) else { panic!() };
        assert_eq!((version, base), (1, 1));
        assert!(delta.is_empty());
    }

    #[test]
    fn an_unknown_or_expired_version_falls_back_to_a_full_read() {
        let mut v = Views::default();
        v.read(key("s", "App"), true, tree("a"), None);
        assert!(matches!(v.read(key("s", "App"), true, tree("b"), Some(Base::Version(99))), TreeRead::Full { .. }), "never served");
        for i in 0..KEPT_VIEWS + 1 { v.read(key("s", "App"), true, tree(&format!("c{i}")), None); }
        assert!(matches!(v.read(key("s", "App"), true, tree("z"), Some(Base::Version(1))), TreeRead::Full { .. }), "version 1 aged out");
        let latest = KEPT_VIEWS as u64 + 2;
        assert!(matches!(v.read(key("s", "App"), true, tree("zz"), Some(Base::Version(latest))), TreeRead::Delta { .. }), "recent ones are kept");
    }

    #[test]
    fn another_session_or_app_cannot_use_a_version_it_was_not_given() {
        let mut v = Views::default();
        v.read(key("alice", "App"), true, tree("a"), None);
        assert!(matches!(v.read(key("bob", "App"), true, tree("b"), Some(Base::Version(1))), TreeRead::Full { .. }), "bob was never served version 1 of this app");
        assert!(matches!(v.read(key("alice", "Other"), true, tree("b"), Some(Base::Version(1))), TreeRead::Full { .. }), "nor did alice, of another app");
        assert!(matches!(v.read(key("carol", "App"), true, tree("b"), Some(Base::Latest)), TreeRead::Full { .. }), "carol has no latest either");
    }

    #[test]
    fn a_view_read_with_the_other_menus_setting_is_not_a_base() {
        let mut v = Views::default();
        v.read(key("s", "App"), true, tree("a"), None);
        assert!(matches!(v.read(key("s", "App"), false, tree("b"), Some(Base::Version(1))), TreeRead::Full { .. }));
        assert!(matches!(v.read(key("s", "App"), false, tree("c"), Some(Base::Latest)), TreeRead::Delta { .. }), "latest of its own kind: the one just before");
    }

    #[test]
    fn latest_is_the_newest_read_of_the_same_kind() {
        let mut v = Views::default();
        v.read(key("s", "App"), false, tree("a"), None);
        v.read(key("s", "App"), true, tree("zzz"), None);
        let TreeRead::Delta { base, .. } = v.read(key("s", "App"), false, tree("ab"), Some(Base::Latest)) else { panic!() };
        assert_eq!(base, 1, "the menus-closed one, not the newer menus-open one");
        assert!(matches!(Views::default().read(key("s", "App"), false, tree("a"), Some(Base::Latest)), TreeRead::Full { .. }), "nothing before it");
    }

    #[test]
    fn a_change_bigger_than_the_view_is_sent_as_the_view() {
        let mut v = Views::default();
        let small = |t: &str| { let mut n = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXButton").with_title(t)]); n.assign_ids(); n };
        v.read(key("s", "App"), true, small("x"), None);
        let r = v.read(key("s", "App"), true, small("y"), Some(Base::Version(1)));
        assert!(matches!(r, TreeRead::Full { version: Some(2), .. }), "the whole tree is two lines; a delta of it would not be shorter");
    }

    #[test]
    fn forgetting_a_session_drops_its_views_and_only_its_own() {
        let mut v = Views::default();
        v.read(key("a", "App"), true, tree("a"), None);
        v.read(key("b", "App"), true, tree("a"), None);
        v.forget("a");
        assert!(matches!(v.read(key("a", "App"), true, tree("a2"), Some(Base::Version(1))), TreeRead::Full { .. }));
        assert!(matches!(v.read(key("b", "App"), true, tree("a2"), Some(Base::Version(1))), TreeRead::Delta { .. }));
    }

    #[test]
    fn the_number_of_remembered_apps_is_bounded() {
        let mut v = Views::default();
        for i in 0..KEPT_APPS + 10 { v.read(key("s", &format!("app{i}")), true, tree("a"), None); }
        assert!(v.apps.len() <= KEPT_APPS);
        assert!(!v.apps.contains_key(&key("s", "app0")), "the oldest went first");
    }

    #[test]
    fn the_wire_form_round_trips_and_rejects_nonsense() {
        let mut v = Views::default();
        let a = v.read(key("s", "App"), true, tree("a"), None);
        let b = v.read(key("s", "App"), true, tree("ab"), Some(Base::Version(1)));
        for r in [a, b] {
            let json = serde_json::to_value(TreeReadWire::from(r.clone())).unwrap();
            let back: TreeReadWire = serde_json::from_value(json).unwrap();
            assert_eq!(back.into_read(), Some(r));
        }
        assert!(TreeReadWire { version: Some(1), full: None, base: None, delta: None }.into_read().is_none());
        assert!(TreeReadWire { version: None, full: None, base: Some(1), delta: Some(TreeDelta::default()) }.into_read().is_none());
    }
}
