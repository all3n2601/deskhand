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
}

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
        Self { id: id.into(), role: role.into(), title: String::new(), value: None, children: vec![] }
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

    #[test]
    fn snippet_keeps_tail() {
        assert_eq!(snippet("abcdef", 3), "…def");
        assert_eq!(snippet("ab", 3), "ab");
    }
}
