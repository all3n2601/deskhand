//! The page-change counter (R6.10). A page's element ids are positions in one read; what makes one stale is the page
//! changing shape under it (an upload that re-renders the form, a validation message, the next step of a wizard). Each tab
//! keeps a version number that moves every time a read shows a different layout than the read before it, so that an id
//! refused as stale can say how far the page has moved since it was read.
//!
//! A layout is the roles, names and static words of what the page shows, in order, with its address. Not what a field
//! holds: typing, ticking a box or choosing an option changes no control, and counting those would make every fill a "page
//! change".
use deskhand_core::Node;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

/// A hash of the page's layout (see the module docs), for comparing one read of a tab with the next.
pub(crate) fn layout(page: &Node) -> u64 {
    fn go(n: &Node, depth: usize, h: &mut DefaultHasher) {
        depth.hash(h);
        n.role.hash(h);
        n.title.hash(h);
        n.anchor.hash(h);
        // the words on the page are part of its layout; what a control holds is not
        if n.role == "AXStaticText" { n.value.hash(h); }
        n.children.len().hash(h);
        for c in &n.children { go(c, depth + 1, h); }
    }
    let mut h = DefaultHasher::new();
    page.value.hash(&mut h); // the address
    for c in &page.children { go(c, 0, &mut h); }
    h.finish()
}

#[derive(Default)]
pub(crate) struct PageClocks {
    /// (app, tab) -> (layout of the last read, the version it is)
    tabs: HashMap<(String, i64), (u64, u64)>,
    /// (session, app) -> the tab that session's last read was of
    reading: HashMap<(String, String), i64>,
}

/// How many (app, tab) clocks are kept at most; past it the table starts over (a version is then only a count of changes
/// since, which is all a refusal says it is).
const MAX_CLOCKS: usize = 512;

impl PageClocks {
    /// A read of `tab` showed this `layout`: its version moves if the layout differs from the last read's. Versions start at 1.
    pub(crate) fn read(&mut self, session: &str, app: &str, tab: i64, layout: u64) -> u64 {
        if self.tabs.len() >= MAX_CLOCKS && !self.tabs.contains_key(&(app.to_string(), tab)) { self.tabs.clear(); }
        let entry = self.tabs.entry((app.to_string(), tab)).or_insert((layout, 1));
        if entry.0 != layout { *entry = (layout, entry.1 + 1); }
        let version = entry.1;
        self.reading.insert((session.to_string(), app.to_string()), tab);
        version
    }

    /// The version of the tab `session` last read in `app`.
    pub(crate) fn current(&self, session: &str, app: &str) -> Option<u64> {
        let tab = self.reading.get(&(session.to_string(), app.to_string()))?;
        self.tabs.get(&(app.to_string(), *tab)).map(|(_, v)| *v)
    }

    /// The version of a given tab, if it has been read.
    pub(crate) fn of_tab(&self, app: &str, tab: i64) -> Option<u64> { self.tabs.get(&(app.to_string(), tab)).map(|(_, v)| *v) }

    /// A tab was closed: its clock goes with it.
    pub(crate) fn forget_tab(&mut self, app: &str, tab: i64) { self.tabs.remove(&(app.to_string(), tab)); }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(url: &str, status: &str, email: &str) -> Node {
        Node::new("", "AXWebArea").with_title("Apply").with_value(url).with_children(vec![
            Node::new("0", "AXStaticText").with_value(status),
            Node::new("1", "AXTextField").with_title("Email").with_value(email),
            Node::new("2", "AXButton").with_title("Next"),
        ])
    }

    #[test]
    fn typing_into_a_field_is_not_a_page_change_and_new_words_or_controls_are() {
        let base = layout(&page("https://a.test/x", "", ""));
        assert_eq!(base, layout(&page("https://a.test/x", "", "ada@example.test")), "a field's value is not the layout");
        assert_ne!(base, layout(&page("https://a.test/x", "resume.pdf attached", "")), "words on the page are");
        assert_ne!(base, layout(&page("https://a.test/y", "", "")), "so is the address");
        let mut more = page("https://a.test/x", "", "");
        more.children.push(Node::new("3", "AXButton").with_title("Remove résumé"));
        assert_ne!(base, layout(&more), "and a control that was not there");
        let mut renamed = page("https://a.test/x", "", "");
        renamed.children[2].title = "Submit".into();
        assert_ne!(base, layout(&renamed), "and a control that is called something else");
    }

    #[test]
    fn the_version_moves_once_per_changed_layout_and_is_kept_per_tab() {
        let mut c = PageClocks::default();
        let (a, b) = (layout(&page("u", "", "")), layout(&page("u", "uploaded", "")));
        assert_eq!(c.read("s", "Chrome", 1, a), 1);
        assert_eq!(c.read("s", "Chrome", 1, a), 1, "the same page read again is the same version");
        assert_eq!(c.read("s", "Chrome", 1, b), 2);
        assert_eq!(c.read("s", "Chrome", 1, a), 3, "going back is another change: an id read at version 1 is not at home");
        assert_eq!(c.read("s", "Chrome", 2, a), 1, "another tab has a clock of its own");
        assert_eq!(c.current("s", "Chrome"), Some(1), "and a session sees the tab it read last");
        assert_eq!(c.current("other", "Chrome"), None);
        assert_eq!(c.of_tab("Chrome", 1), Some(3));
        c.forget_tab("Chrome", 1);
        assert_eq!(c.of_tab("Chrome", 1), None);
    }
}
