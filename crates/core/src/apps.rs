//! A running app as `list_apps` shows it: its exact name (what every other tool takes), and what else a
//! backend can say about it. Everything beyond the name is optional and additive: a backend that knows only
//! names (Linux, Windows, a fake) gives a name and nothing else, and then the line is the bare name, as it
//! always was.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    /// The exact name the other tools accept.
    pub name: String,
    /// The app's bundle identifier (`com.apple.TextEdit`), where the platform has such a thing (macOS).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    /// The process the name resolves to (the one `read_tree` and `press` reach).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Ordinary windows the app has on screen now (macOS: layer 0, from the window server). Not the windows of
    /// other Spaces, nor minimized ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<u32>,
}

impl AppInfo {
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            bundle_id: None,
            pid: None,
            windows: None,
        }
    }
    pub fn with_bundle_id(mut self, id: impl Into<String>) -> Self {
        self.bundle_id = Some(id.into());
        self
    }
    pub fn with_pid(mut self, pid: u32) -> Self {
        self.pid = Some(pid);
        self
    }
    pub fn with_windows(mut self, n: u32) -> Self {
        self.windows = Some(n);
        self
    }

    /// The line for the model: the exact name first (as `shown` writes it), then, only when there is something
    /// to add, `  (bundle id, pid N, N windows)`. A bundle identifier is app-chosen text: it is shown only if it is
    /// made of the characters such an identifier has, so it cannot add structure to the line.
    pub fn line(&self) -> String {
        let mut bits: Vec<String> = vec![];
        if let Some(b) = self.bundle_id.as_deref().filter(|b| plain_bundle_id(b)) {
            bits.push(b.to_string());
        }
        if let Some(p) = self.pid {
            bits.push(format!("pid {p}"));
        }
        if let Some(w) = self.windows {
            bits.push(format!("{w} window{}", if w == 1 { "" } else { "s" }));
        }
        let name = crate::shown(&self.name);
        if bits.is_empty() {
            name
        } else {
            format!("{name}  ({})", bits.join(", "))
        }
    }
}

/// A reverse-DNS style identifier: ASCII letters, digits, `.`, `-` and `_`, at most 155 characters.
fn plain_bundle_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 155
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// The text of `list_apps`: one line per app.
pub fn render(apps: &[AppInfo]) -> String {
    apps.iter()
        .map(AppInfo::line)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_alone_is_the_bare_name_as_before() {
        assert_eq!(AppInfo::named("TextEdit").line(), "TextEdit");
        assert_eq!(render(&[AppInfo::named("A"), AppInfo::named("B")]), "A\nB");
    }

    #[test]
    fn details_follow_the_exact_name_on_the_same_line() {
        let a = AppInfo::named("TextEdit")
            .with_bundle_id("com.apple.TextEdit")
            .with_pid(412)
            .with_windows(2);
        assert_eq!(
            a.line(),
            "TextEdit  (com.apple.TextEdit, pid 412, 2 windows)"
        );
        assert_eq!(
            AppInfo::named("Calculator")
                .with_pid(7)
                .with_windows(1)
                .line(),
            "Calculator  (pid 7, 1 window)"
        );
        assert_eq!(
            AppInfo::named("Calculator").with_windows(0).line(),
            "Calculator  (0 windows)",
            "no window is a fact, not a gap"
        );
        assert!(a.line().starts_with("TextEdit"));
    }

    #[test]
    fn a_hostile_name_or_identifier_cannot_add_a_line_or_a_field() {
        let a = AppInfo::named("Evil\n(com.apple.finder, pid 1)")
            .with_bundle_id("com.x\nroot (pid 1)")
            .with_pid(5);
        let l = a.line();
        assert_eq!(l.lines().count(), 1, "{l:?}");
        assert!(
            !l.contains("root"),
            "an odd identifier is dropped, not escaped into the line: {l:?}"
        );
        for bad in ["", "a b", "a(b)", "a,b", "é.app", &"x".repeat(156)] {
            assert!(!plain_bundle_id(bad), "{bad:?}");
        }
        assert!(
            plain_bundle_id("com.apple.TextEdit") && plain_bundle_id("org.mozilla.firefox-dev_2")
        );
    }

    #[test]
    fn the_wire_form_is_additive() {
        // a name alone is what an older daemon would send for an app it knows nothing more about
        let only = serde_json::to_string(&AppInfo::named("TextEdit")).unwrap();
        assert_eq!(only, r#"{"name":"TextEdit"}"#);
        assert_eq!(
            serde_json::from_str::<AppInfo>(&only).unwrap(),
            AppInfo::named("TextEdit")
        );
        let full = AppInfo::named("TextEdit")
            .with_bundle_id("com.apple.TextEdit")
            .with_pid(412)
            .with_windows(2);
        let j = serde_json::to_string(&full).unwrap();
        assert_eq!(
            j,
            r#"{"name":"TextEdit","bundle_id":"com.apple.TextEdit","pid":412,"windows":2}"#
        );
        assert_eq!(serde_json::from_str::<AppInfo>(&j).unwrap(), full);
        // a field a newer daemon adds is ignored
        assert_eq!(
            serde_json::from_str::<AppInfo>(r#"{"name":"A","frontmost":true}"#).unwrap(),
            AppInfo::named("A")
        );
    }
}
