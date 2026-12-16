//! Walking and acting on an accessibility tree, written against the `A11y` trait so it can be tested
//! with an in-memory tree and run for real over D-Bus (`bus.rs`).
use crate::roles::{ax_role, has_state, STATE_CHECKED, STATE_EDITABLE, STATE_MULTI_LINE, STATE_SHOWING};
use deskhand_core::{
    child_id, parse_path, snippet, Action, Check, ElementId, ErrorCode, Node, Outcome, Platform,
};

/// An element on the accessibility bus: (bus name, object path).
pub type El = (String, String);

const MAX_NODES: usize = 2000;
const MAX_DEPTH: usize = 8;

/// The questions we ask the accessibility bus. Everything is by element; failures to answer a
/// question about one element (it vanished, the app is busy) come back as `None`/empty, not as a
/// reason to abandon the whole tree.
pub trait A11y: Send + Sync {
    /// Applications registered with the accessibility registry.
    fn applications(&self) -> Result<Vec<El>, ErrorCode>;
    fn name(&self, el: &El) -> Option<String>;
    fn role_name(&self, el: &El) -> Option<String>;
    fn states(&self, el: &El) -> Vec<u32>;
    /// Short interface names the element implements, e.g. "Text", "EditableText", "Action".
    fn interfaces(&self, el: &El) -> Vec<String>;
    fn children(&self, el: &El) -> Result<Vec<El>, ErrorCode>;
    /// The whole text of an element that implements `Text`.
    fn text(&self, el: &El) -> Option<String>;
    /// Characters in the text.
    fn char_count(&self, el: &El) -> Option<i32>;
    fn insert_text(&self, el: &El, at: i32, text: &str) -> Result<bool, ErrorCode>;
    fn do_action(&self, el: &El, index: i32) -> Result<bool, ErrorCode>;
    fn diagnostics(&self) -> Vec<Check>;
}

pub struct AtspiPlatform<B: A11y> {
    pub a11y: B,
}

impl<B: A11y> AtspiPlatform<B> {
    pub fn new(a11y: B) -> Self { Self { a11y } }

    /// The application named exactly `app`. Names are compared as plain strings, so the name the
    /// policy checked is the name that gets resolved.
    fn app_root(&self, app: &str) -> Result<El, ErrorCode> {
        self.a11y.applications()?.into_iter().find(|el| self.a11y.name(el).as_deref() == Some(app)).ok_or(ErrorCode::NotFound)
    }

    fn resolve(&self, app: &str, id: &str) -> Result<El, ErrorCode> {
        let path = parse_path(id).ok_or(ErrorCode::InvalidInput)?;
        let mut el = self.app_root(app)?;
        for i in path {
            el = self.a11y.children(&el)?.into_iter().nth(i).ok_or(ErrorCode::NotFound)?;
        }
        Ok(el)
    }

    fn build(&self, el: &El, id: String, depth: usize, budget: &mut usize) -> Option<Node> {
        let states = self.a11y.states(el);
        // Anything not on screen (closed menus, hidden panes) is out of the agent's view. Some
        // toolkits report no state at all; then we cannot tell, and keep the element.
        let role_name = self.a11y.role_name(el).unwrap_or_default();
        if !states.is_empty() && role_name != "application" && !has_state(&states, STATE_SHOWING) {
            return None;
        }
        *budget = budget.saturating_sub(1);
        let ifaces = self.a11y.interfaces(el);
        let role = ax_role(&role_name, has_state(&states, STATE_MULTI_LINE));
        let mut node = Node::new(id.clone(), role);
        node.title = self.a11y.name(el).unwrap_or_default();
        node.value = match role_name.as_str() {
            "password text" => None, // secrets never leave the app
            "check box" | "radio button" | "toggle button" | "check menu item" | "radio menu item" => {
                Some(has_state(&states, STATE_CHECKED).to_string())
            }
            _ if matches!(role, "AXTextField" | "AXTextArea") && ifaces.iter().any(|i| i == "Text") => self.a11y.text(el),
            _ => None,
        };
        if depth < MAX_DEPTH {
            for (i, c) in self.a11y.children(el).unwrap_or_default().iter().enumerate() {
                if *budget == 0 { break; }
                if let Some(n) = self.build(c, child_id(&id, i), depth + 1, budget) {
                    node.children.push(n);
                }
            }
        }
        Some(node)
    }
}

impl<B: A11y> Platform for AtspiPlatform<B> {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        let root = self.app_root(app)?;
        let mut budget = MAX_NODES;
        // `build` numbers each child by its index among *all* of its parent's children on the bus,
        // including ones it then hides, so ids resolve by position even with gaps.
        self.build(&root, String::new(), 0, &mut budget).ok_or(ErrorCode::NotFound)
    }

    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        match action {
            Action::Click(ElementId(id)) => {
                let el = self.resolve(app, id)?;
                if !self.a11y.interfaces(&el).iter().any(|i| i == "Action") {
                    return Err(ErrorCode::Unsupported);
                }
                if self.a11y.do_action(&el, 0)? {
                    // like AXPress: the toolkit accepted it; there is no generic read-back of its effect
                    Ok(Outcome::new(format!("pressed {id}; effect not read back"), false))
                } else {
                    Err(ErrorCode::Unsupported)
                }
            }
            Action::AppendText(ElementId(id), text) => {
                let el = self.resolve(app, id)?;
                let ifaces = self.a11y.interfaces(&el);
                let states = self.a11y.states(&el);
                let editable = ifaces.iter().any(|i| i == "EditableText") && ifaces.iter().any(|i| i == "Text") && has_state(&states, STATE_EDITABLE);
                if !editable || self.a11y.role_name(&el).as_deref() == Some("password text") {
                    return Err(ErrorCode::Unsupported); // passwords are for the human, not the model
                }
                let before = self.a11y.text(&el).unwrap_or_default();
                let at = self.a11y.char_count(&el).unwrap_or_else(|| before.chars().count() as i32);
                if !self.a11y.insert_text(&el, at, text)? {
                    return Err(ErrorCode::Unsupported);
                }
                let after = self.a11y.text(&el).unwrap_or_default();
                if after == format!("{before}{text}") {
                    Ok(Outcome::new(format!("appended to {id}; verified"), true).with_diff(snippet(&before, 200), snippet(&after, 200)))
                } else {
                    Err(ErrorCode::VerifyFailed)
                }
            }
        }
    }

    fn diagnostics(&self) -> Vec<Check> {
        let mut d = self.a11y.diagnostics();
        d.push(Check::new(
            "focus detection",
            true, // informational: a Linux limitation, not a misconfiguration
            "not available on Linux yet: focus_steals will always read 0 (blind), and events are not supported",
        ));
        d
    }
}

#[cfg(test)]
pub(crate) mod mock {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    pub struct Item {
        pub name: String,
        pub role: String,
        pub states: Vec<u32>,
        pub ifaces: Vec<String>,
        pub text: Option<String>,
        pub children: Vec<usize>,
    }

    pub struct Mock {
        pub items: Mutex<Vec<Item>>,
        pub apps: Vec<usize>,
        /// Make `insert_text` pretend to work but change nothing.
        pub swallow_inserts: bool,
        pub actions: Mutex<HashMap<usize, u32>>,
    }

    fn idx(el: &El) -> usize { el.1.trim_start_matches('/').parse().unwrap_or(usize::MAX) }
    fn el(i: usize) -> El { ("bus".into(), format!("/{i}")) }
    pub fn bits(b: &[u32]) -> Vec<u32> {
        let mut w = vec![0u32; 2];
        for &x in b { w[(x / 32) as usize] |= 1 << (x % 32); }
        w
    }

    impl Mock {
        pub fn item(&self, el: &El) -> Option<Item> { self.items.lock().unwrap().get(idx(el)).cloned() }
    }

    impl A11y for Mock {
        fn applications(&self) -> Result<Vec<El>, ErrorCode> { Ok(self.apps.iter().map(|i| el(*i)).collect()) }
        fn name(&self, e: &El) -> Option<String> { self.item(e).map(|i| i.name) }
        fn role_name(&self, e: &El) -> Option<String> { self.item(e).map(|i| i.role) }
        fn states(&self, e: &El) -> Vec<u32> { self.item(e).map(|i| i.states).unwrap_or_default() }
        fn interfaces(&self, e: &El) -> Vec<String> { self.item(e).map(|i| i.ifaces).unwrap_or_default() }
        fn children(&self, e: &El) -> Result<Vec<El>, ErrorCode> { Ok(self.item(e).ok_or(ErrorCode::NotFound)?.children.into_iter().map(el).collect()) }
        fn text(&self, e: &El) -> Option<String> { self.item(e).and_then(|i| i.text) }
        fn char_count(&self, e: &El) -> Option<i32> { self.item(e).and_then(|i| i.text).map(|t| t.chars().count() as i32) }
        fn insert_text(&self, e: &El, at: i32, text: &str) -> Result<bool, ErrorCode> {
            if self.swallow_inserts { return Ok(true); }
            let mut items = self.items.lock().unwrap();
            let it = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?;
            let cur = it.text.clone().unwrap_or_default();
            let split = cur.char_indices().nth(at as usize).map(|(b, _)| b).unwrap_or(cur.len());
            it.text = Some(format!("{}{text}{}", &cur[..split], &cur[split..]));
            Ok(true)
        }
        fn do_action(&self, e: &El, _i: i32) -> Result<bool, ErrorCode> {
            *self.actions.lock().unwrap().entry(idx(e)).or_default() += 1;
            Ok(true)
        }
        fn diagnostics(&self) -> Vec<Check> { vec![Check::new("mock bus", true, "in-memory")] }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::*;
    use super::*;
    use crate::roles::{STATE_EDITABLE, STATE_MULTI_LINE, STATE_SHOWING};
    use std::collections::HashMap;
    use std::sync::Mutex;

    fn item(name: &str, role: &str, kids: &[usize]) -> Item {
        Item { name: name.into(), role: role.into(), states: bits(&[STATE_SHOWING]), children: kids.to_vec(), ..Default::default() }
    }

    /// 0 app "Gedit" -> 1 frame "Doc" -> [2 push button "Save", 3 hidden button "Ghost", 4 text(multi-line, editable) "", 5 password, 6 label]
    fn app() -> Mock {
        let mut items = vec![
            Item { name: "Gedit".into(), role: "application".into(), children: vec![1], ..Default::default() },
            item("Doc", "frame", &[2, 3, 4, 5, 6]),
            Item { ifaces: vec!["Action".into()], ..item("Save", "push button", &[]) },
            Item { states: bits(&[]), ..item("Ghost", "push button", &[]) }, // a state set without SHOWING
            Item { states: bits(&[STATE_SHOWING, STATE_EDITABLE, STATE_MULTI_LINE]), ifaces: vec!["Text".into(), "EditableText".into()], text: Some("héllo".into()), ..item("Body", "text", &[]) },
            Item { states: bits(&[STATE_SHOWING, STATE_EDITABLE]), ifaces: vec!["Text".into(), "EditableText".into()], text: Some("s3cret".into()), ..item("Password", "password text", &[]) },
            item("Status", "label", &[]),
        ];
        // an unrelated second app
        items.push(Item { name: "Other".into(), role: "application".into(), ..Default::default() });
        Mock { items: Mutex::new(items), apps: vec![0, 7], swallow_inserts: false, actions: Mutex::new(HashMap::new()) }
    }

    fn platform() -> AtspiPlatform<Mock> { AtspiPlatform::new(app()) }

    #[test]
    fn the_tree_uses_shared_roles_hides_what_is_not_showing_and_never_reads_passwords() {
        let t = platform().tree("Gedit").unwrap();
        assert_eq!((t.role.as_str(), t.title.as_str()), ("AXApplication", "Gedit"));
        let win = &t.children[0];
        assert_eq!((win.id.as_str(), win.role.as_str()), ("0", "AXWindow"));
        let titles: Vec<_> = win.children.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Save", "Body", "Password", "Status"], "Ghost is not showing");
        let body = t.find("AXTextArea", Some("Body")).unwrap();
        assert_eq!(body.value.as_deref(), Some("héllo"));
        let pw = t.find("AXTextField", Some("Password")).unwrap();
        assert_eq!(pw.value, None);
        assert!(!format!("{t:?}").contains("s3cret"));
    }

    #[test]
    fn ids_follow_the_source_positions_even_when_a_sibling_is_hidden() {
        let t = platform().tree("Gedit").unwrap();
        // Ghost (source index 1 under the frame) is pruned, so Body is source index 2, not 1
        assert_eq!(t.find("AXButton", Some("Save")).unwrap().id, "0.0");
        assert_eq!(t.find("AXTextArea", Some("Body")).unwrap().id, "0.2");
        assert_eq!(t.find("AXStaticText", Some("Status")).unwrap().id, "0.4");
        // and those ids resolve to the right elements when acting
        let p = platform();
        let o = p.act("Gedit", &Action::AppendText(ElementId("0.2".into()), " world".into())).unwrap();
        assert!(o.verified);
        assert_eq!(p.a11y.item(&("bus".into(), "/4".into())).unwrap().text.as_deref(), Some("héllo world"));
    }

    #[test]
    fn append_is_verified_by_reading_back_and_counts_characters_not_bytes() {
        let p = platform();
        let o = p.act("Gedit", &Action::AppendText(ElementId("0.2".into()), "!".into())).unwrap();
        assert_eq!((o.before.as_deref(), o.after.as_deref()), (Some("héllo"), Some("héllo!")), "é is one character");
        assert!(o.verified);
    }

    #[test]
    fn a_write_that_does_not_stick_is_a_verify_failure() {
        let mut m = app();
        m.swallow_inserts = true;
        let p = AtspiPlatform::new(m);
        assert_eq!(p.act("Gedit", &Action::AppendText(ElementId("0.2".into()), "x".into())).unwrap_err(), ErrorCode::VerifyFailed);
    }

    #[test]
    fn passwords_non_editable_things_and_missing_elements_are_refused() {
        let p = platform();
        let append = |id: &str| p.act("Gedit", &Action::AppendText(ElementId(id.into()), "x".into()));
        assert_eq!(append("0.3").unwrap_err(), ErrorCode::Unsupported, "password field");
        assert_eq!(append("0.0").unwrap_err(), ErrorCode::Unsupported, "a button is not text");
        assert_eq!(append("0.4").unwrap_err(), ErrorCode::Unsupported, "a label is not editable");
        assert_eq!(append("9.9").unwrap_err(), ErrorCode::NotFound);
        assert_eq!(append("a.b").unwrap_err(), ErrorCode::InvalidInput);
        assert_eq!(p.a11y.item(&("bus".into(), "/5".into())).unwrap().text.as_deref(), Some("s3cret"), "unchanged");
    }

    #[test]
    fn click_uses_the_action_interface_and_reports_unverified() {
        let p = platform();
        let o = p.act("Gedit", &Action::Click(ElementId("0.0".into()))).unwrap();
        assert!(!o.verified);
        assert_eq!(p.a11y.actions.lock().unwrap().get(&2), Some(&1));
        assert_eq!(p.act("Gedit", &Action::Click(ElementId("0.4".into()))).unwrap_err(), ErrorCode::Unsupported, "a label has no action");
    }

    #[test]
    fn apps_are_found_by_exact_name_only() {
        let p = platform();
        assert!(p.tree("Other").is_ok());
        for bad in ["gedit", "Ged", "Ged.t", ".*", "", "Gedit "] {
            assert_eq!(p.tree(bad).unwrap_err(), ErrorCode::NotFound, "{bad:?}");
        }
    }

    #[test]
    fn diagnostics_say_plainly_what_linux_cannot_do_yet() {
        let d = platform().diagnostics();
        assert!(d.iter().any(|c| c.name == "focus detection" && c.detail.contains("blind")));
        assert!(d.iter().all(|c| c.ok), "limitations are reported, not failures");
        assert!(platform().subscribe("Gedit", std::sync::Arc::new(|_| {})).is_err(), "events are not supported yet");
    }

    #[test]
    fn a_deep_or_huge_tree_is_cut_off_safely() {
        // a chain 30 deep: only MAX_DEPTH levels are read
        let mut items = vec![Item { name: "Deep".into(), role: "application".into(), children: vec![1], ..Default::default() }];
        for i in 1..=30 { items.push(item(&format!("n{i}"), "panel", &[])); }
        for i in 1..30 { items.get_mut(i).unwrap().children = vec![i + 1]; }
        let p = AtspiPlatform::new(Mock { items: Mutex::new(items), apps: vec![0], swallow_inserts: false, actions: Mutex::new(HashMap::new()) });
        let t = p.tree("Deep").unwrap();
        let mut depth = 0;
        let mut n = &t;
        while let Some(c) = n.children.first() { n = c; depth += 1; }
        assert_eq!(depth, MAX_DEPTH + 1 - 1, "stopped at the depth limit");
    }
}
