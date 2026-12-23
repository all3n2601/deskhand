use serde::{Deserialize, Serialize};

/// Structured result of an action: what we did, whether read-back confirmed it,
/// and the before/after state where there is one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub summary: String,
    /// True only when a read-back confirmed the intended change.
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// Filled in by the engine, not the platform.
    #[serde(default)]
    pub elapsed_ms: u64,
    /// Filled in by the engine: frontmost app changed during the action.
    #[serde(default)]
    pub focus_stolen: bool,
    /// Set when self-heal acted on a different id than the one asked for: the id it was asked to use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub healed_from: Option<String>,
    /// How the action reached the app, as the backend states it: `ax` (accessibility API, no pointer or
    /// keys), later `event` (synthetic input). Absent where a backend does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
    /// Set by a backend that changed a text value: the whole value before and after, for `Action::Undo`.
    /// Taken by the engine, never sent anywhere (it can be a whole document).
    #[serde(skip)]
    pub undo: Option<crate::UndoRecord>,
    /// Filled in by the engine: this change was kept in the session's undo history, so `undo` can put it back
    /// (a change that altered nothing, is too large or is in a secret field is not kept). `run_steps` with `rollback`
    /// counts on it, so it never undoes a change it did not make. Sent only when true; a trace leaves it out.
    #[serde(default, skip_serializing_if = "is_false")]
    pub undoable: bool,
}

fn is_false(b: &bool) -> bool { !*b }

impl Outcome {
    pub fn new(summary: impl Into<String>, verified: bool) -> Self {
        Self { summary: summary.into(), verified, before: None, after: None, elapsed_ms: 0, focus_stolen: false, healed_from: None, delivery: None, undo: None, undoable: false }
    }

    pub fn with_delivery(mut self, d: impl Into<String>) -> Self {
        self.delivery = Some(d.into());
        self
    }

    pub fn with_undo(mut self, r: crate::UndoRecord) -> Self {
        self.undo = Some(r);
        self
    }

    pub fn with_diff(mut self, before: impl Into<String>, after: impl Into<String>) -> Self {
        self.before = Some(before.into());
        self.after = Some(after.into());
        self
    }
}

/// One line of `deskhand doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
    /// What to do about a failing check: the exact settings path or command. Never set on a passing check.
    /// Additive on the wire: absent when there is nothing to fix, and older peers that do not send it still parse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl Check {
    pub fn new(name: impl Into<String>, ok: bool, detail: impl Into<String>) -> Self {
        Self { name: name.into(), ok, detail: detail.into(), fix: None }
    }

    /// Attach a fix hint. A passing check has nothing to fix, so the hint is dropped for it: the caller can
    /// write `Check::new(..).with_fix(..)` without an `if`.
    pub fn with_fix(mut self, fix: impl Into<String>) -> Self {
        if !self.ok {
            self.fix = Some(fix.into());
        }
        self
    }

    /// The text `deskhand doctor` and the `doctor` tool print: one line, plus an indented `fix:` line when
    /// the check failed and there is something to do about it.
    pub fn line(&self) -> String {
        let head = format!("[{}] {}: {}", if self.ok { "ok" } else { "FAIL" }, self.name, self.detail);
        match &self.fix {
            Some(f) => format!("{head}\n       fix: {f}"),
            None => head,
        }
    }
}

/// The System Settings pane (a deep link for `open`) that grants what a failing `doctor` check on macOS needs,
/// by check name. Pure: nothing is opened here. `deskhand doctor --fix` hands the result to `open`.
/// Automation (Apple Events) is not listed because deskhand does not send Apple Events, so no check needs it.
pub fn settings_url(check_name: &str) -> Option<String> {
    let pane = match check_name {
        "accessibility" => "Privacy_Accessibility",
        "screen recording" => "Privacy_ScreenCapture",
        _ => return None,
    };
    Some(format!("x-apple.systempreferences:com.apple.preference.security?{pane}"))
}

#[cfg(test)]
mod check_tests {
    use super::*;

    #[test]
    fn a_passing_check_never_carries_a_fix() {
        let c = Check::new("accessibility", true, "granted").with_fix("do something");
        assert_eq!(c.fix, None);
        assert_eq!(c.line(), "[ok] accessibility: granted");
    }

    #[test]
    fn a_failing_check_prints_its_fix_on_its_own_line() {
        let c = Check::new("accessibility", false, "not granted").with_fix("open the pane");
        assert_eq!(c.line(), "[FAIL] accessibility: not granted\n       fix: open the pane");
    }

    #[test]
    fn settings_urls_cover_the_two_macos_permissions_and_nothing_else() {
        assert_eq!(settings_url("accessibility").unwrap(), "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility");
        assert_eq!(settings_url("screen recording").unwrap(), "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture");
        assert_eq!(settings_url("focus detection"), None);
        assert_eq!(settings_url("accessibility bus"), None); // Linux's check of a similar name is not a settings pane
    }

    #[test]
    fn the_wire_form_is_backward_compatible() {
        // no fix: byte-identical to what older versions sent
        let plain = serde_json::to_string(&Check::new("a", true, "ok")).unwrap();
        assert_eq!(plain, r#"{"name":"a","ok":true,"detail":"ok"}"#);
        // an older peer's JSON still parses
        let c: Check = serde_json::from_str(&plain).unwrap();
        assert_eq!(c.fix, None);
        // a newer peer's JSON round-trips
        let f = Check::new("a", false, "bad").with_fix("fix it");
        let back: Check = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
        assert_eq!(back, f);
    }
}
