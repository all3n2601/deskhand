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
}

impl Outcome {
    pub fn new(summary: impl Into<String>, verified: bool) -> Self {
        Self { summary: summary.into(), verified, before: None, after: None, elapsed_ms: 0, focus_stolen: false, healed_from: None, delivery: None, undo: None }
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
}

impl Check {
    pub fn new(name: impl Into<String>, ok: bool, detail: impl Into<String>) -> Self {
        Self { name: name.into(), ok, detail: detail.into() }
    }
}
