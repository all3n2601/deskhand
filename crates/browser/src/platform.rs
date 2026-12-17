use crate::bridge::{BrowserBridge, Conn, Tab};
use deskhand_core::{
    parse_path, snippet, Action, Check, ElementId, ErrorCode, EventSink, Node, Outcome, Platform, Subscription,
};
use serde_json::{json, Value};
use std::sync::Arc;

/// A browser, seen through our extension, as a `Platform`.
///
/// The tree is the browser app (`AXApplication`) -> one `AXWebArea` per tab (title, with the URL as
/// its value) -> the page's accessible elements, for the active tab only. Ids are positions
/// ("<tab index>.<path in page>") valid for the most recent `tree` call; after navigation or any
/// change, read again.
pub struct BrowserPlatform {
    bridge: BrowserBridge,
}

impl BrowserPlatform {
    pub fn new(bridge: BrowserBridge) -> Self { Self { bridge } }

    pub fn handles(&self, app: &str) -> bool { self.bridge.get(app).is_some() }

    fn conn(&self, app: &str) -> Result<Arc<Conn>, ErrorCode> {
        self.bridge.get(app).ok_or(ErrorCode::NotFound)
    }
}

/// Split "2.3.1" into (tab index 2, in-page id "3.1"). `None` for the tab node itself.
fn split_id(id: &str) -> Result<(usize, String), ErrorCode> {
    let path = parse_path(id).ok_or(ErrorCode::InvalidInput)?;
    let (tab, rest) = path.split_first().ok_or(ErrorCode::Unsupported)?; // the app root
    if rest.is_empty() {
        return Err(ErrorCode::Unsupported); // the tab itself is not actionable
    }
    Ok((*tab, rest.iter().map(usize::to_string).collect::<Vec<_>>().join(".")))
}

/// The tab an id refers to, re-checked right now: it must still exist, still be on the page the
/// ids were read from, and that page must be allowed. (The extension checks the address again at
/// the moment it acts, so the page we checked is the page that gets the action.)
fn tab_for(conn: &Conn, index: usize) -> Result<Tab, ErrorCode> {
    let known = conn.known_tabs().get(index).cloned().ok_or(ErrorCode::NotFound)?; // never read, or the list changed
    let now = conn.fetch_tabs()?.into_iter().find(|t| t.tab == known.tab).ok_or(ErrorCode::NotFound)?;
    if !conn.sites().allows_url(&now.url) {
        return Err(ErrorCode::PolicyBlocked);
    }
    if now.url != known.url {
        return Err(ErrorCode::NotFound); // navigated since the tree was read: those ids are gone
    }
    Ok(known)
}

impl Platform for BrowserPlatform {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        let conn = self.conn(app)?;
        let tabs = conn.tabs()?;
        let mut root = Node::new("", "AXApplication").with_title(app);
        for t in &tabs {
            // A tab the site policy forbids is shown as a placeholder: no title, no address, no content.
            if !conn.sites().allows_url(&t.url) {
                root.children.push(Node::new("", "AXWebArea").with_title("[blocked by site policy]"));
                continue;
            }
            let mut area = Node::new("", "AXWebArea").with_title(&t.title).with_value(&t.url);
            if t.active {
                let snap = conn.call(json!({"cmd": "snapshot", "tab": t.tab}))?;
                let page: Node = serde_json::from_value(snap).map_err(|_| ErrorCode::Unavailable)?;
                // The tab may have navigated between the list and the snapshot: judge the page we actually read.
                if !page.value.as_deref().is_some_and(|u| conn.sites().allows_url(u)) {
                    root.children.push(Node::new("", "AXWebArea").with_title("[blocked by site policy]"));
                    continue;
                }
                area.children = page.children; // the page's root is the tab node itself
            }
            root.children.push(area);
        }
        root.assign_ids();
        Ok(root)
    }

    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        let conn = self.conn(app)?;
        match action {
            Action::Click(ElementId(id)) => {
                let (i, el) = split_id(id)?;
                let tab = tab_for(&conn, i)?;
                conn.call(json!({"cmd": "click", "tab": tab.tab, "el": el, "expect_url": tab.url}))?;
                // a click's effect (navigation, a dialog, a toggle) is not generically readable back
                Ok(Outcome::new(format!("clicked {id}; effect not read back"), false))
            }
            // the extension has an append command only; replacing would be an approximation
            Action::SetValue(..) | Action::Perform(..) | Action::TypeText(_) | Action::Key(_) | Action::Launch { .. } | Action::Activate | Action::Menu { .. } | Action::Undo | Action::Pointer(_) => Err(ErrorCode::Unsupported),
            Action::AppendText(ElementId(id), text) => {
                let (i, el) = split_id(id)?;
                let tab = tab_for(&conn, i)?;
                let r = conn.call(json!({"cmd": "append", "tab": tab.tab, "el": el, "text": text, "expect_url": tab.url}))?;
                let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
                if r.get("verified").and_then(Value::as_bool) != Some(true) {
                    return Err(ErrorCode::VerifyFailed);
                }
                Ok(Outcome::new(format!("appended to {id}; verified"), true).with_diff(snippet(&s("before"), 200), snippet(&s("after"), 200)))
            }
        }
    }

    fn subscribe(&self, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> {
        self.conn(app)?.subscribe(sink)
    }

    fn diagnostics(&self) -> Vec<Check> {
        let names = self.bridge.names();
        vec![Check::new(
            "browser bridge",
            true, // optional: not having a browser attached is not a failure
            if names.is_empty() { "no browser attached (optional: install the extension to drive web pages)".into() }
            else { format!("attached: {}", names.join(", ")) },
        )]
    }
}

/// Routes browser apps to the bridge when a browser is attached, everything else to `inner`.
/// With no extension attached, "Chrome" falls through to the desktop backend (the OS accessibility
/// tree of the browser window) rather than disappearing.
pub struct Composite<P: Platform> {
    pub inner: P,
    pub browser: BrowserPlatform,
}

impl<P: Platform> Platform for Composite<P> {
    fn apps(&self) -> Result<Vec<String>, ErrorCode> { self.inner.apps() }

    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        if self.browser.handles(app) { self.browser.tree(app) } else { self.inner.tree(app) }
    }

    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        if self.browser.handles(app) { self.browser.act(app, action) } else { self.inner.act(app, action) }
    }

    fn subscribe(&self, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> {
        if self.browser.handles(app) { self.browser.subscribe(app, sink) } else { self.inner.subscribe(app, sink) }
    }

    fn frontmost(&self) -> Option<String> { self.inner.frontmost() }

    fn diagnostics(&self) -> Vec<Check> {
        let mut d = self.inner.diagnostics();
        d.extend(self.browser.diagnostics());
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_split_into_tab_and_page_path() {
        assert_eq!(split_id("2.3.1").unwrap(), (2, "3.1".to_string()));
        assert_eq!(split_id("0.0").unwrap(), (0, "0".to_string()));
        assert_eq!(split_id("1").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(split_id("").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(split_id("a.b").unwrap_err(), ErrorCode::InvalidInput);
    }
}
