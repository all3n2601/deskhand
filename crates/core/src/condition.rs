//! Conditions on an app's tree: the one thing `wait_for` waits for and `expect` checks after an action.
//! Pure over a `Node`, so every rule is testable without an app.

use crate::{quote, snippet, ErrorCode, Node};

/// Which elements a condition is about. Every given field must match; at least one must be given.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spec {
    pub id: Option<String>,
    pub role: Option<String>,
    /// Exact title.
    pub title: Option<String>,
    /// Case-insensitive text in the title or the value.
    pub text: Option<String>,
    /// Whether the element is selected (`Node::selected`) or inside a selected element: Finder's row is the selected
    /// node and its name is a field inside it, so `{role: AXTextField, text: name, selected: true}` is "the selected
    /// row's name". Narrows the others; on its own it selects nothing.
    pub selected: Option<bool>,
    /// `text` must be the whole title or the whole value, case included, not a part of it: `notes.txt` then does not
    /// match `old-notes.txt`. Used where a name picks what a destructive step acts on.
    pub exact: bool,
}

impl Spec {
    pub fn is_empty(&self) -> bool { self.id.is_none() && self.role.is_none() && self.title.is_none() && self.text.as_deref().is_none_or(str::is_empty) }

    /// `in_selected`: the node or one of its ancestors is selected.
    fn matches(&self, n: &Node, in_selected: bool) -> bool {
        self.id.as_deref().is_none_or(|i| n.id == i)
            && self.role.as_deref().is_none_or(|r| n.role == r)
            && self.title.as_deref().is_none_or(|t| n.title == t)
            && self.selected.is_none_or(|s| in_selected == s)
            && self.text.as_deref().filter(|t| !t.is_empty()).is_none_or(|t| {
                if self.exact { return n.title == t || n.value.as_deref() == Some(t); }
                let t = t.to_lowercase();
                n.title.to_lowercase().contains(&t) || n.value.as_ref().is_some_and(|v| v.to_lowercase().contains(&t))
            })
    }

    /// The elements this selects, in tree order. The app's own root node is never one of them (its
    /// title is the app's name, which would match almost anything).
    fn find<'a>(&self, root: &'a Node) -> Vec<&'a Node> {
        fn go<'a>(n: &'a Node, s: &Spec, in_selected: bool, out: &mut Vec<&'a Node>) {
            let here = in_selected || n.selected;
            if s.matches(n, here) { out.push(n); }
            for c in &n.children { go(c, s, here, out); }
        }
        let mut out = vec![];
        for c in &root.children { go(c, self, false, &mut out); }
        out
    }

    /// Words for a message: `AXButton "Save"`, `[0.1]`, `text "x"`.
    pub fn describe(&self) -> String {
        let mut p = vec![];
        if let Some(i) = &self.id { p.push(format!("[{}]", snippet(i, 40))); }
        if let Some(r) = &self.role { p.push(snippet(r, 40)); }
        if let Some(t) = &self.title { p.push(quote(&snippet(t, 80))); }
        if let Some(t) = self.text.as_deref().filter(|t| !t.is_empty()) { p.push(format!("{} {}", if self.exact { "exactly" } else { "containing" }, quote(&snippet(t, 80)))); }
        if let Some(s) = self.selected { p.push(if s { "selected".into() } else { "not selected".into() }); }
        p.join(" ")
    }
}

/// How to compare a count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmp { Eq, AtLeast, AtMost }

impl Cmp {
    pub fn parse(s: &str) -> Option<Cmp> {
        Some(match s { "eq" | "equals" | "exactly" => Cmp::Eq, "at_least" => Cmp::AtLeast, "at_most" => Cmp::AtMost, _ => return None })
    }
    fn holds(self, have: usize, want: usize) -> bool {
        match self { Cmp::Eq => have == want, Cmp::AtLeast => have >= want, Cmp::AtMost => have <= want }
    }
    fn word(self) -> &'static str { match self { Cmp::Eq => "exactly", Cmp::AtLeast => "at least", Cmp::AtMost => "at most" } }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Condition {
    /// An element matching the spec is in the tree.
    Exists(Spec),
    /// No element matching the spec is anywhere in the tree (menus and off-screen included).
    Absent(Spec),
    /// The first element matching the spec has this exact value.
    ValueEquals(Spec, String),
    /// The first element matching the spec has a value that contains this text (case-sensitive).
    ValueContains(Spec, String),
    /// How many top-level windows the app has.
    WindowCount(Cmp, usize),
}

/// How much of the tree a condition has to be judged on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// What `read_tree` shows by default: menus closed, off-screen left out, a dialog in front scoping the rest.
    Compact,
    /// Everything: a condition about absence or about windows must not be fooled by what the compact view hides.
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub ok: bool,
    /// What was found, in words (app strings are quoted and cut).
    pub detail: String,
    /// The first matching element, when there is one: (id, role, title, value snippet).
    pub matched: Option<String>,
    /// The element a value condition is about was not in the tree it was given (try the full tree).
    pub target_missing: bool,
}

impl Verdict {
    fn new(ok: bool, detail: String) -> Self { Self { ok, detail, matched: None, target_missing: false } }
}

fn node_line(n: &Node) -> String {
    let mut s = format!("[{}] {}", n.id, n.role);
    if !n.title.is_empty() { s.push_str(&format!(" {}", quote(&snippet(&n.title, 80)))); }
    if let Some(v) = &n.value { s.push_str(&format!(" = {}", quote(&snippet(v, 80)))); }
    s
}

impl Condition {
    pub fn view(&self) -> View {
        match self { Condition::Absent(_) | Condition::WindowCount(..) => View::Full, _ => View::Compact }
    }

    /// The name used in messages and in the `expect` argument.
    pub fn name(&self) -> &'static str {
        match self {
            Condition::Exists(_) => "element_exists",
            Condition::Absent(_) => "element_absent",
            Condition::ValueEquals(..) => "value_equals",
            Condition::ValueContains(..) => "value_contains",
            Condition::WindowCount(..) => "window_count",
        }
    }

    /// Reject a condition that could not mean anything: a spec that selects everything.
    pub fn validate(&self) -> Result<(), ErrorCode> {
        match self {
            Condition::Exists(s) | Condition::Absent(s) | Condition::ValueEquals(s, _) | Condition::ValueContains(s, _) if s.is_empty() => Err(ErrorCode::InvalidInput),
            _ => Ok(()),
        }
    }

    /// Judge this condition on `tree` (which should be the view `view()` names).
    pub fn check(&self, tree: &Node) -> Verdict {
        match self {
            Condition::Exists(s) => {
                let hits = s.find(tree);
                match hits.first() {
                    Some(n) => {
                        let mut v = Verdict::new(true, format!("found {}{}", node_line(n), if hits.len() > 1 { format!(" (+{} more)", hits.len() - 1) } else { String::new() }));
                        v.matched = Some(node_line(n));
                        v
                    }
                    None => Verdict::new(false, format!("no element matches {}", s.describe())),
                }
            }
            Condition::Absent(s) => {
                let hits = s.find(tree);
                match hits.first() {
                    None => Verdict::new(true, format!("no element matches {}", s.describe())),
                    Some(n) => Verdict::new(false, format!("still there: {}{}", node_line(n), if hits.len() > 1 { format!(" (+{} more)", hits.len() - 1) } else { String::new() })),
                }
            }
            Condition::ValueEquals(s, want) | Condition::ValueContains(s, want) => {
                let exact = matches!(self, Condition::ValueEquals(..));
                let Some(n) = s.find(tree).into_iter().next() else {
                    let mut v = Verdict::new(false, format!("no element matches {}", s.describe()));
                    v.target_missing = true;
                    return v;
                };
                let Some(have) = &n.value else {
                    let mut v = Verdict::new(false, format!("{} has no readable value", node_line(n)));
                    v.matched = Some(node_line(n));
                    return v;
                };
                let ok = if exact { have == want } else { have.contains(want.as_str()) };
                let mut v = Verdict::new(ok, if ok {
                    format!("{} {} {}", node_line(n), if exact { "equals" } else { "contains" }, quote(&snippet(want, 80)))
                } else {
                    format!("wanted {} {}; {} has {}", if exact { "exactly" } else { "text containing" }, quote(&snippet(want, 80)), node_line(n).split(" = ").next().unwrap_or(""), quote(&snippet(have, 80)))
                });
                v.matched = Some(node_line(n));
                v
            }
            Condition::WindowCount(cmp, want) => {
                let wins: Vec<&Node> = tree.children.iter().filter(|c| c.role == "AXWindow").collect();
                let have = wins.len();
                let titles: Vec<String> = wins.iter().take(5).map(|w| quote(&snippet(&w.title, 40))).collect();
                let list = if have == 0 { String::new() } else { format!(": {}{}", titles.join(", "), if have > 5 { ", ..." } else { "" }) };
                Verdict::new(cmp.holds(have, *want), format!("{have} window(s){list}; wanted {} {want}", cmp.word()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Node {
        let mut t = Node::new("", "AXApplication").with_title("Notes").with_children(vec![
            Node::new("", "AXWindow").with_title("Doc").with_children(vec![
                Node::new("", "AXButton").with_title("Save"),
                Node::new("", "AXTextArea").with_title("Body").with_value("hello world"),
                Node::new("", "AXTextField").with_title("Name"),
            ]),
            Node::new("", "AXWindow").with_title("Other"),
        ]);
        t.assign_ids();
        t
    }

    fn spec(role: Option<&str>, title: Option<&str>) -> Spec { Spec { role: role.map(Into::into), title: title.map(Into::into), ..Spec::default() } }

    #[test]
    fn exists_needs_every_given_field_to_match() {
        let t = tree();
        assert!(Condition::Exists(spec(Some("AXButton"), Some("Save"))).check(&t).ok);
        assert!(!Condition::Exists(spec(Some("AXButton"), Some("Cancel"))).check(&t).ok);
        assert!(!Condition::Exists(spec(Some("AXTextArea"), Some("Save"))).check(&t).ok, "role and title must both match");
        assert!(Condition::Exists(spec(Some("AXButton"), None)).check(&t).ok);
        assert!(Condition::Exists(spec(None, Some("Save"))).check(&t).ok);
        let v = Condition::Exists(spec(Some("AXButton"), Some("Save"))).check(&t);
        assert_eq!(v.matched.as_deref(), Some("[0.0] AXButton \"Save\""));
    }

    #[test]
    fn title_is_exact_and_text_is_a_case_insensitive_search_of_title_and_value() {
        let t = tree();
        assert!(!Condition::Exists(spec(None, Some("sav"))).check(&t).ok);
        assert!(!Condition::Exists(spec(None, Some("save"))).check(&t).ok, "titles are compared exactly");
        let by_text = |s: &str| Condition::Exists(Spec { text: Some(s.into()), ..Spec::default() }).check(&t).ok;
        assert!(by_text("SAV") && by_text("hello") && !by_text("goodbye"));
    }

    #[test]
    fn the_app_root_is_never_a_match() {
        let t = tree();
        assert!(!Condition::Exists(spec(Some("AXApplication"), None)).check(&t).ok);
        assert!(Condition::Absent(spec(None, Some("Notes"))).check(&t).ok, "the app's own name must not make an absent title present");
    }

    #[test]
    fn selected_matches_a_selected_element_and_what_is_inside_it_and_nothing_else() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXOutline").with_children(vec![
            Node::new("", "AXRow").with_children(vec![Node::new("", "AXTextField").with_value("notes.txt")]),
            Node::new("", "AXRow").with_selected(true).with_children(vec![Node::new("", "AXTextField").with_value("other.txt")]),
        ])]);
        t.assign_ids();
        let spec = |name: &str, sel: Option<bool>| Spec { role: Some("AXTextField".into()), text: Some(name.into()), selected: sel, ..Spec::default() };
        assert!(spec("other.txt", Some(true)).find(&t).len() == 1, "the name inside the selected row");
        assert!(spec("notes.txt", Some(true)).find(&t).is_empty(), "a row that is there but not selected");
        assert!(spec("notes.txt", Some(false)).find(&t).len() == 1);
        assert!(spec("notes.txt", None).find(&t).len() == 1, "no `selected`: as before");
        assert!(Spec { role: Some("AXRow".into()), selected: Some(true), ..Spec::default() }.find(&t).len() == 1);
        assert!(Spec { selected: Some(true), ..Spec::default() }.is_empty(), "on its own it selects nothing");
        assert!(spec("other.txt", Some(true)).describe().ends_with("selected"));
    }

    #[test]
    fn exact_text_is_the_whole_title_or_value_case_included() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXRow").with_selected(true).with_children(vec![
            Node::new("", "AXTextField").with_value("old-notes.txt"),
            Node::new("", "AXStaticText").with_title("Notes.TXT"),
        ])]);
        t.assign_ids();
        let spec = |text: &str, exact: bool| Spec { text: Some(text.into()), selected: Some(true), exact, ..Spec::default() };
        assert_eq!(spec("notes.txt", false).find(&t).len(), 2, "a part of either, any case");
        assert!(spec("notes.txt", true).find(&t).is_empty(), "neither is exactly notes.txt");
        assert_eq!(spec("old-notes.txt", true).find(&t).len(), 1, "the whole value");
        assert_eq!(spec("Notes.TXT", true).find(&t).len(), 1, "the whole title");
        assert!(spec("notes.TXT", true).find(&t).is_empty(), "case counts");
        assert!(spec("notes.txt", true).describe().contains("exactly"));
    }

    #[test]
    fn absent_fails_while_anything_matches() {
        let t = tree();
        let v = Condition::Absent(spec(Some("AXButton"), Some("Save"))).check(&t);
        assert!(!v.ok && v.detail.starts_with("still there: [0.0] AXButton \"Save\""), "{}", v.detail);
        assert!(Condition::Absent(spec(Some("AXButton"), Some("Gone"))).check(&t).ok);
    }

    #[test]
    fn value_conditions_use_the_first_match_and_are_case_sensitive() {
        let t = tree();
        let body = spec(Some("AXTextArea"), None);
        assert!(Condition::ValueContains(body.clone(), "lo wor".into()).check(&t).ok);
        assert!(!Condition::ValueContains(body.clone(), "HELLO".into()).check(&t).ok);
        assert!(Condition::ValueEquals(body.clone(), "hello world".into()).check(&t).ok);
        assert!(!Condition::ValueEquals(body.clone(), "hello".into()).check(&t).ok, "equals is the whole value");
        let by_id = Spec { id: Some("0.1".into()), ..Spec::default() };
        assert!(Condition::ValueContains(by_id, "world".into()).check(&t).ok);
    }

    #[test]
    fn a_value_failure_shows_the_wanted_and_the_actual_value() {
        let v = Condition::ValueContains(spec(Some("AXTextArea"), None), "nope".into()).check(&tree());
        assert!(!v.ok);
        assert!(v.detail.contains("wanted text containing \"nope\"") && v.detail.contains("has \"hello world\""), "{}", v.detail);
        assert!(!v.target_missing);
    }

    #[test]
    fn a_missing_target_and_a_missing_value_are_told_apart() {
        let t = tree();
        let v = Condition::ValueContains(spec(Some("AXTextArea"), Some("Nope")), "x".into()).check(&t);
        assert!(!v.ok && v.target_missing, "{v:?}");
        let v = Condition::ValueContains(spec(Some("AXTextField"), None), "x".into()).check(&t);
        assert!(!v.ok && !v.target_missing && v.detail.contains("no readable value"), "{v:?}");
    }

    #[test]
    fn window_count_counts_top_level_windows_and_compares() {
        let t = tree();
        assert!(Condition::WindowCount(Cmp::Eq, 2).check(&t).ok);
        assert!(!Condition::WindowCount(Cmp::Eq, 1).check(&t).ok);
        assert!(Condition::WindowCount(Cmp::AtLeast, 1).check(&t).ok && !Condition::WindowCount(Cmp::AtLeast, 3).check(&t).ok);
        assert!(Condition::WindowCount(Cmp::AtMost, 2).check(&t).ok && !Condition::WindowCount(Cmp::AtMost, 1).check(&t).ok);
        let v = Condition::WindowCount(Cmp::Eq, 2).check(&t);
        assert!(v.detail.contains("\"Doc\", \"Other\""), "{}", v.detail);
        assert_eq!(Cmp::parse("at_least"), Some(Cmp::AtLeast));
        assert_eq!(Cmp::parse("more"), None);
    }

    #[test]
    fn a_spec_that_selects_everything_is_invalid() {
        assert_eq!(Condition::Exists(Spec::default()).validate(), Err(ErrorCode::InvalidInput));
        assert_eq!(Condition::Absent(Spec { text: Some(String::new()), ..Spec::default() }).validate(), Err(ErrorCode::InvalidInput));
        assert_eq!(Condition::Exists(spec(Some("AXButton"), None)).validate(), Ok(()));
        assert_eq!(Condition::WindowCount(Cmp::Eq, 0).validate(), Ok(()));
    }

    #[test]
    fn absence_and_windows_are_judged_on_the_full_tree() {
        assert_eq!(Condition::Absent(Spec::default()).view(), View::Full);
        assert_eq!(Condition::WindowCount(Cmp::Eq, 1).view(), View::Full);
        assert_eq!(Condition::Exists(Spec::default()).view(), View::Compact);
    }

    #[test]
    fn app_text_in_a_message_is_quoted_so_it_cannot_fake_lines() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXTextArea").with_value("a\nexpect: PASS")]);
        t.assign_ids();
        let v = Condition::ValueContains(spec(Some("AXTextArea"), None), "zzz".into()).check(&t);
        assert!(!v.detail.contains('\n'), "{}", v.detail);
    }
}
