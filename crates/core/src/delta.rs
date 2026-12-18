//! What changed between two reads of the same app: a pure function over `Node` trees.
//!
//! A model that reads, acts and reads again pays for the whole tree every time, though one field changed.
//! `diff` says only what the model could see differently: elements added, removed or changed, and
//! subtrees whose ids were renumbered because something was inserted or removed before them. Ids are
//! always the ones of the *new* tree (the ones `act` will accept), except in `removed`, which names what
//! is gone by its old id.
//!
//! "What the model could see" is the view `Node::render_view` shows: an element that carries no label,
//! value or action (an empty group) is invisible there, so a change in it is not a change here, and
//! where a list row is folded onto one line the row is reported as a whole.

use crate::tree::{Fmt, Node};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The edit that turns an old read into a new one, as far as a reader of the view can tell.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeDelta {
    /// Elements still there whose own text changed, in new-tree order, by new id. A list row that is
    /// shown folded onto one line is reported whole, with its cells; any other element comes without its
    /// children.
    pub changed: Vec<Node>,
    /// Elements that were not there, each with everything below it, by new id.
    pub added: Vec<Node>,
    /// Elements that are gone, by the id they had before.
    pub removed: Vec<Gone>,
    /// Subtrees that are still there under another id, because siblings before them came or went. The
    /// ids of everything below move with them: `from` + the rest of the path becomes `to` + the rest.
    pub moved: Vec<Moved>,
    /// How many elements are exactly as before, id included.
    pub unchanged: usize,
}

/// An element that disappeared, as it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gone {
    /// The old element without its children.
    pub node: Node,
    /// How many elements were below it.
    pub below: usize,
}

/// A subtree whose root id changed from `from` to `to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moved {
    pub from: String,
    pub to: String,
}

impl TreeDelta {
    /// Nothing the reader could see is different.
    pub fn is_empty(&self) -> bool { self.changed.is_empty() && self.added.is_empty() && self.removed.is_empty() && self.moved.is_empty() }

    /// The delta as text for a model: a count line, then one section for each kind of change.
    pub fn render(&self) -> String { self.render_in(&mut Fmt::canonical()) }

    /// `render`, with elements written as `fmt` says.
    pub fn render_in(&self, fmt: &mut Fmt) -> String {
        if self.is_empty() { return format!("no changes ({} elements unchanged)\n", self.unchanged); }
        let mut out = format!(
            "{} changed, {} added, {} removed, {} moved; {} elements unchanged. Ids below are current ones, except under `removed`.\n",
            self.changed.len(), self.added.len(), self.removed.len(), self.moved.len(), self.unchanged
        );
        if !self.changed.is_empty() {
            out.push_str("changed:\n");
            for n in &self.changed { out.push_str(&n.render_view_in(false, fmt)); }
        }
        if !self.added.is_empty() {
            out.push_str("added:\n");
            for n in &self.added { out.push_str(&n.render_view_in(false, fmt)); }
        }
        if !self.removed.is_empty() {
            out.push_str("removed (ids as they were before):\n");
            for g in &self.removed {
                out.push_str(&g.node.line_in(false, 0, fmt));
                if g.below > 0 { out.push_str(&format!(" (and {} below)", g.below)); }
                out.push('\n');
            }
        }
        if !self.moved.is_empty() {
            out.push_str("moved (same content under a new id; ids below it moved the same way):\n");
            for m in &self.moved { let (from, to) = (fmt.id(&m.from), fmt.id(&m.to)); out.push_str(&format!("{from} -> {to}\n")); }
        }
        out
    }
}

/// What of a node shows in the view: `None` for an element the view does not print.
type Own<'a> = Option<(&'a str, &'a str, Option<&'a str>, usize, Option<&'a str>)>;

fn own(n: &Node) -> Own<'_> {
    n.informative().then_some((n.role.as_str(), n.title.as_str(), n.value.as_deref(), n.collapsed, n.note.as_deref()))
}

/// A node with a number that is equal for two nodes exactly when the view cannot tell them apart,
/// children included, ids excluded.
struct Sig<'a> {
    node: &'a Node,
    class: u32,
    kids: Vec<Sig<'a>>,
    /// Elements in this subtree.
    size: usize,
    /// Elements in this subtree that the view prints.
    seen: usize,
}

struct Classes<'a>(HashMap<(Own<'a>, Vec<u32>), u32>);

impl<'a> Classes<'a> {
    fn sig(&mut self, node: &'a Node) -> Sig<'a> {
        let kids: Vec<Sig<'a>> = node.children.iter().map(|c| self.sig(c)).collect();
        let key = (own(node), kids.iter().map(|k| k.class).collect::<Vec<_>>());
        let next = self.0.len() as u32;
        let class = *self.0.entry(key).or_insert(next);
        let size = 1 + kids.iter().map(|k| k.size).sum::<usize>();
        let seen = usize::from(node.informative()) + kids.iter().map(|k| k.seen).sum::<usize>();
        Sig { node, class, kids, size, seen }
    }
}

/// The middle of two child lists is matched with a table this big at most; a longer middle is treated
/// as all new, which only makes the delta bigger (and then a full read wins), never wrong.
const MATCH_CELLS: usize = 250_000;

/// How far ahead in the old siblings to look for the one a new sibling is an edit of.
const LOOKAHEAD: usize = 32;

/// The changes that turn `old` into `new`. Both are trees as an engine serves them (ids are paths, and a
/// view may leave siblings out), so children are matched by what they are, not by id; the roots are
/// always matched with each other.
pub fn diff(old: &Node, new: &Node) -> TreeDelta {
    let mut classes = Classes(HashMap::new());
    let (o, n) = (classes.sig(old), classes.sig(new));
    let mut out = TreeDelta::default();
    pair(&o, &n, None, &mut out);
    out
}

/// A subtree that moved: ids at and below `from` are now at and below `to`.
type Remap<'a> = Option<(&'a str, &'a str)>;

/// Whether `old_id` is expected to be `new_id` now, given the subtree move in force.
fn explained(old_id: &str, new_id: &str, remap: Remap) -> bool {
    match remap {
        Some((from, to)) if old_id == from || (old_id.starts_with(from) && old_id.as_bytes().get(from.len()) == Some(&b'.')) => {
            new_id.strip_prefix(to).is_some_and(|rest| rest == &old_id[from.len()..])
        }
        _ => old_id == new_id,
    }
}

fn pair<'a>(o: &Sig<'a>, n: &Sig<'a>, remap: Remap<'a>, out: &mut TreeDelta) {
    let id_ok = explained(&o.node.id, &n.node.id, remap);
    if o.class == n.class {
        // the view cannot tell them apart, all the way down
        if !id_ok { out.moved.push(Moved { from: o.node.id.clone(), to: n.node.id.clone() }); }
        else if remap.is_none() { out.unchanged += n.size; }
        return;
    }
    let mut remap = remap;
    if !id_ok {
        out.moved.push(Moved { from: o.node.id.clone(), to: n.node.id.clone() });
        remap = Some((o.node.id.as_str(), n.node.id.as_str()));
    }
    if n.node.foldable() {
        // shown on one line with its cells: say the line, not the cell
        out.changed.push(n.node.clone());
        return;
    }
    if own(o.node) != own(n.node) {
        let mut flat = n.node.clone();
        flat.children.clear();
        out.changed.push(flat);
    } else if id_ok && remap.is_none() {
        out.unchanged += 1;
    }
    align(&o.kids, &n.kids, remap, out);
}

/// Match two lists of siblings: identical ones first (the common start and end, then the longest common
/// run of what is left), then the rest between them as edits, additions and removals.
fn align<'a>(oc: &[Sig<'a>], nc: &[Sig<'a>], remap: Remap<'a>, out: &mut TreeDelta) {
    let mut matches: Vec<(usize, usize)> = vec![];
    let mut lo = 0;
    while lo < oc.len() && lo < nc.len() && oc[lo].class == nc[lo].class { matches.push((lo, lo)); lo += 1; }
    let (mut oe, mut ne) = (oc.len(), nc.len());
    let mut tail = vec![];
    while oe > lo && ne > lo && oc[oe - 1].class == nc[ne - 1].class { oe -= 1; ne -= 1; tail.push((oe, ne)); }
    let (om, nm) = (oe - lo, ne - lo);
    if om > 0 && nm > 0 && om * nm <= MATCH_CELLS {
        // longest common subsequence of the classes in the middle
        let w = nm + 1;
        let mut t = vec![0u32; (om + 1) * w];
        for i in (0..om).rev() {
            for j in (0..nm).rev() {
                t[i * w + j] = if oc[lo + i].class == nc[lo + j].class { t[(i + 1) * w + j + 1] + 1 } else { t[(i + 1) * w + j].max(t[i * w + j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < om && j < nm {
            if oc[lo + i].class == nc[lo + j].class { matches.push((lo + i, lo + j)); i += 1; j += 1; }
            else if t[(i + 1) * w + j] >= t[i * w + j + 1] { i += 1 } else { j += 1 }
        }
    }
    matches.extend(tail.into_iter().rev());
    matches.push((oc.len(), nc.len())); // the end closes the last gap
    let (mut oi, mut ni) = (0, 0);
    for (mo, mn) in matches {
        gap(&oc[oi..mo], &nc[ni..mn], remap, out);
        if mo < oc.len() { pair(&oc[mo], &nc[mn], remap, out); }
        oi = mo + 1;
        ni = mn + 1;
    }
}

/// Siblings between two identical ones: a new one is an edit of the next old one with the same role and
/// title (looked for a little way ahead; or one that kept some of its contents), else it is new; an old one nobody is an edit of is gone.
fn gap<'a>(olds: &[Sig<'a>], news: &[Sig<'a>], remap: Remap<'a>, out: &mut TreeDelta) {
    let mut next = 0; // olds before this are done with
    for n in news {
        let ahead = || olds[next..].iter().take(LOOKAHEAD);
        // same kind of thing with the same label; failing that, a container that kept some of its contents
        // (a window whose title changed is the same window, a button whose label changed is a new button)
        let found = ahead().position(|o| o.node.role == n.node.role && o.node.title == n.node.title)
            .or_else(|| ahead().position(|o| o.node.role == n.node.role && o.kids.iter().any(|k| n.kids.iter().any(|m| m.class == k.class))))
            .map(|k| next + k);
        match found {
            Some(k) => {
                for gone in &olds[next..k] { removed(gone, out); }
                pair(&olds[k], n, remap, out);
                next = k + 1;
            }
            None => if n.seen > 0 { out.added.push(n.node.clone()) },
        }
    }
    for gone in &olds[next..] { removed(gone, out); }
}

fn removed(o: &Sig, out: &mut TreeDelta) {
    if o.seen == 0 { return; } // the view never showed it
    let mut flat = o.node.clone();
    flat.children.clear();
    out.removed.push(Gone { node: flat, below: o.size - 1 });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn app(kids: Vec<Node>) -> Node { let mut n = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title("Doc").with_children(kids)]); n.assign_ids(); n }
    fn button(t: &str) -> Node { Node::new("", "AXButton").with_title(t) }
    fn field(v: &str) -> Node { Node::new("", "AXTextArea").with_value(v) }
    fn ids(ns: &[Node]) -> Vec<&str> { ns.iter().map(|n| n.id.as_str()).collect() }

    /// The view as ids and lines, for the elements it prints: what a reader can tell apart.
    fn seen(t: &Node) -> BTreeMap<String, String> {
        fn go(n: &Node, out: &mut BTreeMap<String, String>) {
            if n.informative() { out.insert(n.id.clone(), n.line()); }
            for c in &n.children { go(c, out); }
        }
        let mut m = BTreeMap::new();
        go(t, &mut m);
        m
    }

    /// Rebuild what the new tree shows from the old tree and the delta alone.
    fn apply(old: &Node, d: &TreeDelta) -> BTreeMap<String, String> {
        let under = |id: &str, root: &str| id == root || (id.starts_with(root) && id.as_bytes().get(root.len()) == Some(&b'.'));
        let mut out = BTreeMap::new();
        for (id, line) in seen(old) {
            // the longest-named change above (or at) this element decides what became of it
            let gone = d.removed.iter().filter(|g| under(&id, &g.node.id)).map(|g| g.node.id.len()).max();
            let moved = d.moved.iter().filter(|m| under(&id, &m.from)).max_by_key(|m| m.from.len());
            match (gone, moved) {
                (Some(g), Some(m)) if g >= m.from.len() => continue,
                (Some(_), None) => continue,
                (_, Some(m)) => {
                    let new_id = format!("{}{}", m.to, &id[m.from.len()..]);
                    out.insert(new_id.clone(), line.replace(&format!("[{id}]"), &format!("[{new_id}]")));
                }
                (None, None) => { out.insert(id, line); }
            }
        }
        // a folded row (or anything else carrying its children) replaces what was below it
        for c in d.changed.iter().filter(|c| !c.children.is_empty()) {
            out.retain(|id, _| !(id.starts_with(&c.id) && id.len() > c.id.len() && id.as_bytes()[c.id.len()] == b'.'));
        }
        for n in d.changed.iter().chain(&d.added) { out.extend(seen(n)); }
        out
    }

    fn assert_roundtrip(old: &Node, new: &Node) -> TreeDelta {
        let d = diff(old, new);
        assert_eq!(apply(old, &d), seen(new), "old + delta must give the new view\n{}", d.render());
        d
    }

    #[test]
    fn identical_trees_have_an_empty_delta_and_count_everything_unchanged() {
        let t = app(vec![button("OK"), field("hi")]);
        let d = diff(&t, &t.clone());
        assert!(d.is_empty());
        assert_eq!(d.unchanged, t.count());
        assert_eq!(d.render(), "no changes (4 elements unchanged)\n");
    }

    #[test]
    fn one_changed_value_is_one_changed_line_by_its_id() {
        let old = app(vec![button("OK"), field("hi"), button("Cancel")]);
        let new = app(vec![button("OK"), field("hi there"), button("Cancel")]);
        let d = assert_roundtrip(&old, &new);
        assert_eq!(ids(&d.changed), ["0.1"]);
        assert!(d.added.is_empty() && d.removed.is_empty() && d.moved.is_empty());
        assert_eq!(d.unchanged, 4);
        assert_eq!(d.changed[0].value.as_deref(), Some("hi there"));
        assert!(d.render().contains("changed:\n[0.1] AXTextArea = \"hi there\"\n"), "{}", d.render());
    }

    #[test]
    fn an_added_element_at_the_end_is_added_and_nothing_else() {
        let old = app(vec![button("OK")]);
        let new = app(vec![button("OK"), button("New")]);
        let d = assert_roundtrip(&old, &new);
        assert_eq!(ids(&d.added), ["0.1"]);
        assert!(d.changed.is_empty() && d.removed.is_empty() && d.moved.is_empty());
        assert_eq!(d.unchanged, 3);
    }

    #[test]
    fn an_added_subtree_comes_whole() {
        let old = app(vec![button("OK")]);
        let sheet = Node::new("", "AXSheet").with_title("Save").with_children(vec![button("Save"), button("Cancel")]);
        let new = app(vec![button("OK"), sheet]);
        let d = assert_roundtrip(&old, &new);
        assert_eq!(ids(&d.added), ["0.1"]);
        assert_eq!(d.added[0].count(), 3);
        let text = d.render();
        assert!(text.contains("[0.1] AXSheet \"Save\"\n  [0.1.0] AXButton \"Save\"\n  [0.1.1] AXButton \"Cancel\""), "{text}");
    }

    #[test]
    fn a_removed_element_is_named_by_its_old_id_with_a_count_below_it() {
        let old = app(vec![button("OK"), Node::new("", "AXSheet").with_title("Save").with_children(vec![button("Go")])]);
        let new = app(vec![button("OK")]);
        let d = assert_roundtrip(&old, &new);
        assert_eq!(d.removed.len(), 1);
        assert_eq!((d.removed[0].node.id.as_str(), d.removed[0].below), ("0.1", 1));
        assert!(d.render().contains("removed (ids as they were before):\n[0.1] AXSheet \"Save\" (and 1 below)\n"), "{}", d.render());
    }

    #[test]
    fn something_inserted_before_siblings_moves_them_instead_of_changing_each() {
        let old = app(vec![button("A"), button("B"), button("C"), button("D")]);
        let new = app(vec![button("Ad"), button("A"), button("B"), button("C"), button("D")]);
        let d = assert_roundtrip(&old, &new);
        assert_eq!(ids(&d.added), ["0.0"]);
        assert!(d.changed.is_empty() && d.removed.is_empty());
        let moves: Vec<(&str, &str)> = d.moved.iter().map(|m| (m.from.as_str(), m.to.as_str())).collect();
        assert_eq!(moves, [("0.0", "0.1"), ("0.1", "0.2"), ("0.2", "0.3"), ("0.3", "0.4")]);
    }

    #[test]
    fn a_shift_carries_the_whole_subtree_with_one_move() {
        let row = |t: &str| Node::new("", "AXGroup").with_title(t).with_children(vec![button("Open"), field(t)]);
        let old = app(vec![row("one"), row("two")]);
        let new = app(vec![row("zero"), row("one"), row("two")]);
        let d = assert_roundtrip(&old, &new);
        // `one` and `two` are each moved once, not once for every button and field below them
        assert_eq!(d.moved.len(), 2, "{}", d.render());
        assert_eq!(d.added.len(), 1);
        assert_eq!(d.added[0].count(), 3);
    }

    #[test]
    fn removing_one_of_several_moves_those_after_it_up() {
        let old = app(vec![button("A"), button("B"), button("C")]);
        let new = app(vec![button("A"), button("C")]);
        let d = assert_roundtrip(&old, &new);
        assert_eq!(d.removed.len(), 1);
        assert_eq!(d.removed[0].node.title, "B");
        assert_eq!(d.moved, [Moved { from: "0.2".into(), to: "0.1".into() }]);
    }

    #[test]
    fn a_changed_element_inside_a_moved_one_is_changed_under_its_new_id() {
        let group = |v: &str| Node::new("", "AXGroup").with_title("Pane").with_children(vec![button("Go"), field(v)]);
        let old = app(vec![group("a")]);
        let new = app(vec![button("Top"), group("b")]);
        let d = assert_roundtrip(&old, &new);
        assert_eq!(ids(&d.changed), ["0.1.1"], "{}", d.render());
        assert_eq!(d.moved, [Moved { from: "0.0".into(), to: "0.1".into() }]);
        assert_eq!(ids(&d.added), ["0.0"]);
    }

    #[test]
    fn a_label_that_changes_is_a_removal_and_an_addition_of_that_one_element() {
        let old = app(vec![button("OK"), button("Save"), button("Cancel")]);
        let new = app(vec![button("OK"), button("Saved"), button("Cancel")]);
        let d = assert_roundtrip(&old, &new);
        assert_eq!((d.removed.len(), d.added.len(), d.changed.len(), d.moved.len()), (1, 1, 0, 0));
    }

    #[test]
    fn a_toggled_title_on_a_labelled_container_is_a_change_not_a_move() {
        let win = |t: &str| Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title(t).with_children(vec![button("OK")])]);
        let (mut old, mut new) = (win("Untitled"), win("Untitled - Edited"));
        old.assign_ids();
        new.assign_ids();
        let d = assert_roundtrip(&old, &new);
        assert_eq!(ids(&d.changed), ["0"]);
        assert!(d.moved.is_empty() && d.added.is_empty() && d.removed.is_empty());
        assert_eq!(d.unchanged, 2);
    }

    #[test]
    fn an_element_the_view_does_not_print_is_not_a_change() {
        let hidden = |role: &str| Node::new("", role).with_children(vec![Node::new("", "AXGroup")]);
        let old = app(vec![button("OK"), hidden("AXGroup")]);
        let new = app(vec![button("OK"), hidden("AXSplitGroup"), Node::new("", "AXGroup")]);
        let d = assert_roundtrip(&old, &new);
        assert!(d.is_empty(), "nothing the reader could see differs: {}", d.render());
        // but it printing something is
        let new = app(vec![button("OK"), Node::new("", "AXGroup").with_children(vec![Node::new("", "AXGroup"), button("Now")])]);
        let d = assert_roundtrip(&old, &new);
        assert!(!d.is_empty());
    }

    #[test]
    fn a_folded_row_is_reported_as_the_row_not_as_the_cell() {
        let row = |t: &str, n: &str| Node::new("", "AXRow").with_children(vec![Node::new("", "AXCell").with_children(vec![Node::new("", "AXStaticText").with_value(t)]), Node::new("", "AXCell").with_children(vec![Node::new("", "AXStaticText").with_value(n)])]);
        let old = app(vec![row("a.txt", "1 KB"), row("b.txt", "2 KB")]);
        let new = app(vec![row("a.txt", "1 KB"), row("b.txt", "3 KB")]);
        let d = assert_roundtrip(&old, &new);
        assert_eq!(ids(&d.changed), ["0.1"]);
        let text = d.render();
        assert!(text.contains("\"b.txt\"") && text.contains("\"3 KB\""), "{text}");
        assert!(!text.contains("a.txt"), "{text}");
        assert_eq!(text.lines().filter(|l| l.contains("AXRow")).count(), 1, "{text}");
    }

    #[test]
    fn ordering_is_tree_order_and_does_not_depend_on_how_the_delta_was_found() {
        let old = app(vec![field("a"), button("x"), field("b"), button("y"), field("c")]);
        let new = app(vec![field("A"), button("x"), field("B"), button("y"), field("C")]);
        let d = assert_roundtrip(&old, &new);
        assert_eq!(ids(&d.changed), ["0.0", "0.2", "0.4"]);
        assert_eq!(diff(&old, &new), d, "the same inputs give the same delta");
    }

    #[test]
    fn a_delta_is_idempotent_on_the_new_tree() {
        let old = app(vec![field("a"), button("x")]);
        let new = app(vec![field("b"), button("x"), button("y")]);
        assert!(!diff(&old, &new).is_empty());
        assert!(diff(&new, &new).is_empty());
        let back = diff(&new, &old);
        assert_eq!(apply(&new, &back), seen(&old), "a delta back to the old tree gives the old view");
    }

    #[test]
    fn a_node_cut_off_by_the_depth_limit_is_a_change_of_its_count() {
        let old = app(vec![Node::new("", "AXGroup").with_title("G").with_children(vec![button("in")])]);
        let new = old.limited(1);
        let d = assert_roundtrip(&old, &new);
        assert!(!d.is_empty());
    }

    #[test]
    fn ids_that_skip_numbers_are_matched_by_content() {
        // a view that left some siblings out keeps the original ids of the ones it kept
        let old = app(vec![button("A"), button("B"), button("C")]);
        let mut new = old.clone();
        new.children[0].children.remove(1); // B hidden: ids 0.0 and 0.2 stay
        let d = assert_roundtrip(&old, &new);
        assert_eq!(d.removed.len(), 1);
        assert!(d.moved.is_empty(), "C kept its id: {}", d.render());
    }

    #[test]
    fn the_text_of_a_small_change_is_much_smaller_than_the_view() {
        let many: Vec<Node> = (0..60).map(|i| Node::new("", "AXRow").with_children(vec![Node::new("", "AXStaticText").with_value(format!("file number {i}.txt")), button(&format!("Open {i}"))])).collect();
        let old = app(many);
        let mut new = old.clone();
        new.children[0].children[30].children[0].value = Some("renamed.txt".into());
        let d = assert_roundtrip(&old, &new);
        let (delta, full) = (d.render().len(), new.render_view_with(false).len());
        assert!(delta * 10 < full, "delta {delta} bytes vs full {full} bytes");
    }

    #[test]
    fn something_the_view_never_showed_coming_or_going_is_not_reported() {
        let old = app(vec![button("OK"), Node::new("", "AXGroup").with_children(vec![Node::new("", "AXGroup")])]);
        let new = app(vec![button("OK")]);
        let d = assert_roundtrip(&old, &new);
        assert!(d.removed.is_empty() && d.added.is_empty(), "{}", d.render());
        let d = assert_roundtrip(&new, &old);
        assert!(d.removed.is_empty() && d.added.is_empty(), "{}", d.render());
    }

    #[test]
    fn one_edit_in_a_very_long_list_does_not_depend_on_matching_the_whole_list() {
        // far more siblings than the table for the middle can hold: the common start and end carry it
        let kids = |mid: &str| (0..1200).map(|i| if i == 600 { button(mid) } else { button(&format!("b{i}")) }).collect::<Vec<_>>();
        let (old, new) = (app(kids("before")), app(kids("after")));
        let d = assert_roundtrip(&old, &new);
        assert_eq!((d.removed.len(), d.added.len(), d.moved.len(), d.changed.len()), (1, 1, 0, 0), "{}", d.render().lines().next().unwrap());
        assert_eq!(d.unchanged, 1201, "everything else is exactly as it was");
    }

    #[test]
    fn a_huge_reshuffle_still_terminates_and_stays_correct() {
        let kids = |rev: bool| { let mut v: Vec<Node> = (0..800).map(|i| button(&format!("b{i}"))).collect(); if rev { v.reverse(); } v };
        let (old, new) = (app(kids(false)), app(kids(true)));
        assert_roundtrip(&old, &new);
    }

    /// A small deterministic generator so the randomised cases are the same on every run.
    struct Lcg(u64);
    impl Lcg { fn next(&mut self, n: usize) -> usize { self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); ((self.0 >> 33) as usize) % n.max(1) } }

    fn random_tree(r: &mut Lcg, depth: usize) -> Vec<Node> {
        (0..r.next(5)).map(|_| {
            let mut n = match r.next(4) {
                0 => button(&format!("b{}", r.next(4))),
                1 => field(&format!("v{}", r.next(4))),
                2 => Node::new("", "AXGroup"),
                _ => Node::new("", "AXGroup").with_title(format!("g{}", r.next(3))),
            };
            if depth > 0 { n.children = random_tree(r, depth - 1); }
            n
        }).collect()
    }

    fn mutate(r: &mut Lcg, kids: &mut Vec<Node>) {
        match r.next(6) {
            0 if !kids.is_empty() => { let i = r.next(kids.len()); kids.remove(i); }
            1 => { let i = r.next(kids.len() + 1); kids.insert(i, button(&format!("n{}", r.next(3)))); }
            2 if !kids.is_empty() => { let i = r.next(kids.len()); kids[i].value = Some(format!("m{}", r.next(5))); }
            3 if !kids.is_empty() => { let i = r.next(kids.len()); kids[i].title = format!("t{}", r.next(3)); }
            4 if !kids.is_empty() => { let i = r.next(kids.len()); mutate(r, &mut kids[i].children); }
            5 if kids.len() > 1 => { let i = r.next(kids.len()); let n = kids.remove(i); let j = r.next(kids.len() + 1); kids.insert(j, n); }
            _ => {}
        }
    }

    #[test]
    fn random_edits_always_round_trip() {
        let mut r = Lcg(7);
        for case in 0..400 {
            let old = app(random_tree(&mut r, 3));
            let mut new = old.clone();
            for _ in 0..1 + r.next(4) { mutate(&mut r, &mut new.children[0].children); }
            new.assign_ids();
            let d = diff(&old, &new);
            assert_eq!(apply(&old, &d), seen(&new), "case {case}\nold:\n{}\nnew:\n{}\ndelta:\n{}", old.render(), new.render(), d.render());
            assert!(diff(&new, &new.clone()).is_empty());
        }
    }
}
