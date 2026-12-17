use serde::{Deserialize, Serialize};

/// One element in an app's accessibility tree. `id` is a child-index path from
/// the app root ("" is the root, "0.2.1" is root's child 0 -> child 2 -> child 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
    /// How many descendants `compact` left out below this node (0 = none were). Never set by a platform.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub collapsed: usize,
}

fn is_zero(n: &usize) -> bool { *n == 0 }

/// Id of the `index`th child of `parent`.
pub fn child_id(parent: &str, index: usize) -> String {
    if parent.is_empty() { index.to_string() } else { format!("{parent}.{index}") }
}

/// Parse "0.2.1" into [0,2,1]. Empty string = the root.
pub fn parse_path(id: &str) -> Option<Vec<usize>> {
    if id.is_empty() {
        return Some(vec![]);
    }
    id.split('.').map(|p| p.parse().ok()).collect()
}

/// Keep at most `max` chars, from the end (the tail is what an append changes).
pub fn snippet(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max { s.to_string() } else { format!("…{}", s.chars().skip(n - max).collect::<String>()) }
}

impl Node {
    pub fn new(id: impl Into<String>, role: impl Into<String>) -> Self {
        Self { id: id.into(), role: role.into(), title: String::new(), value: None, children: vec![], collapsed: 0 }
    }

    pub fn with_title(mut self, t: impl Into<String>) -> Self { self.title = t.into(); self }
    pub fn with_value(mut self, v: impl Into<String>) -> Self { self.value = Some(v.into()); self }
    pub fn with_children(mut self, c: Vec<Node>) -> Self { self.children = c; self }

    /// Set every id from its position (root "", then "0", "0.1", ...). Scenario builders use
    /// this after inserting or reordering nodes, so ids always match positions.
    pub fn assign_ids(&mut self) {
        fn go(n: &mut Node, id: String) {
            for (i, c) in n.children.iter_mut().enumerate() {
                go(c, child_id(&id, i));
            }
            n.id = id;
        }
        go(self, String::new());
    }

    /// Every node with exactly this role and title, in tree order.
    pub fn all_matching<'a>(&'a self, role: &str, title: &str) -> Vec<&'a Node> {
        let mut out = vec![];
        fn go<'a>(n: &'a Node, role: &str, title: &str, out: &mut Vec<&'a Node>) {
            if n.role == role && n.title == title { out.push(n); }
            for c in &n.children { go(c, role, title, out); }
        }
        go(self, role, title, &mut out);
        out
    }

    /// First node with this role and (when given) this exact title, pre-order.
    pub fn find(&self, role: &str, title: Option<&str>) -> Option<&Node> {
        if self.role == role && title.is_none_or(|t| self.title == t) {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(role, title))
    }

    pub fn count(&self) -> usize {
        1 + self.children.iter().map(Node::count).sum::<usize>()
    }

    /// First node with this role, pre-order.
    pub fn find_first_role(&self, role: &str) -> Option<&Node> {
        if self.role == role {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find_first_role(role))
    }

    pub fn find_by_id(&self, id: &str) -> Option<&Node> {
        let path = parse_path(id)?;
        let mut n = self;
        for i in path {
            n = n.children.get(i)?;
        }
        Some(n)
    }

    pub fn find_by_id_mut(&mut self, id: &str) -> Option<&mut Node> {
        let path = parse_path(id)?;
        let mut n = self;
        for i in path {
            n = n.children.get_mut(i)?;
        }
        Some(n)
    }

    /// The same tree with every menu closed: an `AXMenu` keeps its place and its id but loses its
    /// descendants, and says how many (`collapsed`). Every other node, and every id, is unchanged, so
    /// an id read from a compact tree still means the same element to `act`. Menus are most of a
    /// typical app's tree and an agent that wants one reads the full tree instead.
    pub fn compact(&self) -> Node {
        let mut n = self.clone();
        n.close_menus();
        n
    }

    fn close_menus(&mut self) {
        if self.role == "AXMenu" && !self.children.is_empty() {
            self.collapsed = self.children.iter().map(Node::count).sum();
            self.children.clear();
            return;
        }
        for c in &mut self.children { c.close_menus(); }
    }

    /// Compact indented text form, one line per node.
    pub fn render(&self) -> String {
        let mut out = String::new();
        self.render_into(0, &mut out);
        out
    }

    fn render_into(&self, depth: usize, out: &mut String) {
        out.push_str(&"  ".repeat(depth));
        out.push_str(&format!("[{}] {}", self.id, self.role));
        if !self.title.is_empty() {
            out.push_str(&format!(" {:?}", self.title));
        }
        if let Some(v) = &self.value {
            out.push_str(&format!(" = {:?}", snippet(v, 80)));
        }
        if self.collapsed > 0 {
            out.push_str(&format!(" (+{} hidden)", self.collapsed));
        }
        out.push('\n');
        for c in &self.children {
            c.render_into(depth + 1, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Node {
        Node::new("", "AXApplication").with_children(vec![
            Node::new("0", "AXWindow").with_title("Untitled").with_children(vec![
                Node::new("0.0", "AXButton").with_title("Close"),
                Node::new("0.1", "AXTextArea").with_value("hi"),
            ]),
        ])
    }

    #[test]
    fn paths() {
        assert_eq!(parse_path(""), Some(vec![]));
        assert_eq!(parse_path("0.2.1"), Some(vec![0, 2, 1]));
        assert_eq!(parse_path("a.1"), None);
        assert_eq!(child_id("", 3), "3");
        assert_eq!(child_id("3", 1), "3.1");
    }

    #[test]
    fn find_by_role_and_id() {
        let t = sample();
        assert_eq!(t.find_first_role("AXTextArea").unwrap().id, "0.1");
        assert!(t.find_first_role("AXSlider").is_none());
        assert_eq!(t.find_by_id("0.0").unwrap().title, "Close");
        assert!(t.find_by_id("9").is_none());
        assert_eq!(t.find_by_id("").unwrap().role, "AXApplication");
        assert_eq!(t.count(), 4);
    }

    #[test]
    fn assign_ids_follows_position_and_find_matches_title() {
        let mut t = Node::new("x", "AXApplication").with_children(vec![
            Node::new("x", "AXWindow").with_children(vec![
                Node::new("x", "AXGroup"),
                Node::new("x", "AXButton").with_title("OK"),
                Node::new("x", "AXButton").with_title("Cancel"),
            ]),
        ]);
        t.assign_ids();
        assert_eq!(t.id, "");
        assert_eq!(t.find("AXButton", Some("Cancel")).unwrap().id, "0.2");
        assert_eq!(t.find("AXButton", None).unwrap().id, "0.1");
        assert!(t.find("AXButton", Some("Nope")).is_none());
        assert_eq!(t.count(), 5);
    }

    #[test]
    fn render_is_compact() {
        let r = sample().render();
        assert!(r.contains("[0.1] AXTextArea = \"hi\""));
        assert!(r.contains("  [0] AXWindow \"Untitled\""));
        assert_eq!(r.lines().count(), 4);
    }

    #[test]
    fn json_skips_empty_fields() {
        let leaf = serde_json::to_string(&Node::new("0", "AXButton")).unwrap();
        assert_eq!(leaf, r#"{"id":"0","role":"AXButton"}"#);
        let full = serde_json::to_string(&Node::new("1", "AXTextArea").with_title("t").with_value("v")).unwrap();
        assert_eq!(full, r#"{"id":"1","role":"AXTextArea","title":"t","value":"v"}"#);
    }

    fn with_menus() -> Node {
        Node::new("", "AXApplication").with_children(vec![
            Node::new("0", "AXMenuBar").with_children(vec![
                Node::new("0.0", "AXMenuBarItem").with_title("File").with_children(vec![
                    Node::new("0.0.0", "AXMenu").with_children(vec![
                        Node::new("0.0.0.0", "AXMenuItem").with_title("Open"),
                        Node::new("0.0.0.1", "AXMenuItem").with_title("Recent").with_children(vec![
                            Node::new("0.0.0.1.0", "AXMenu").with_children(vec![
                                Node::new("0.0.0.1.0.0", "AXMenuItem").with_title("a.txt"),
                            ]),
                        ]),
                    ]),
                ]),
            ]),
            Node::new("1", "AXWindow").with_children(vec![Node::new("1.0", "AXButton").with_title("OK")]),
        ])
    }

    #[test]
    fn compact_closes_menus_but_keeps_everything_else_and_all_ids() {
        let t = with_menus();
        let c = t.compact();
        assert_eq!(c.count(), 6, "app, bar, item, menu, window, button");
        let menu = c.find_by_id("0.0.0").unwrap();
        assert_eq!(menu.role, "AXMenu");
        assert!(menu.children.is_empty());
        assert_eq!(menu.collapsed, 4, "Open, Recent, the submenu and a.txt");
        assert_eq!(c.find_by_id("0.0").unwrap().title, "File");
        assert_eq!(c.find_by_id("1.0").unwrap().title, "OK");
        assert_eq!(t.count(), 10, "compact must not change the original");
        assert!(c.render().contains("[0.0.0] AXMenu (+4 hidden)"));
    }

    #[test]
    fn compact_of_a_tree_without_menus_is_the_same_tree() {
        assert_eq!(sample().compact(), sample());
    }

    #[test]
    fn collapsed_is_not_sent_when_zero() {
        assert!(!serde_json::to_string(&sample()).unwrap().contains("collapsed"));
        assert!(serde_json::to_string(&with_menus().compact()).unwrap().contains(r#""collapsed":4"#));
    }

    #[test]
    fn snippet_keeps_tail() {
        assert_eq!(snippet("abcdef", 3), "…def");
        assert_eq!(snippet("ab", 3), "ab");
    }
}
