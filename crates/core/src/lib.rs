//! deskhand-core: platform-neutral types. No I/O.
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode { PolicyBlocked, ForegroundRequired, NotFound, Unsupported }

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::PolicyBlocked => "policy_blocked",
            Self::ForegroundRequired => "foreground_required",
            Self::NotFound => "not_found",
            Self::Unsupported => "unsupported",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementId(pub String);

#[derive(Debug, Clone)]
pub enum Action { Click(ElementId), AppendText(ElementId, String) }

pub trait Platform {
    fn tree(&self, app: &str) -> Result<String, ErrorCode>;
    fn act(&self, app: &str, action: &Action) -> Result<String, ErrorCode>;
}

/// Fails closed: a broken policy blocks everything.
pub struct Policy { blocked_apps: Option<Vec<String>> }
impl Policy {
    pub fn broken() -> Self { Self { blocked_apps: None } }
    pub fn new(blocked: Vec<String>) -> Self { Self { blocked_apps: Some(blocked) } }
    pub fn allows(&self, app: &str) -> bool {
        match &self.blocked_apps { None => false, Some(v) => !v.iter().any(|a| a == app) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn broken_policy_blocks_all() { assert!(!Policy::broken().allows("Notes")); }
    #[test]
    fn blocked_app_denied() {
        let p = Policy::new(vec!["Mail".into()]);
        assert!(!p.allows("Mail") && p.allows("Notes"));
    }
}
