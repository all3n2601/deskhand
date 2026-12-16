use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    PolicyBlocked,
    /// The OS refused us (e.g. Accessibility not granted). Run `deskhand doctor`.
    PermissionDenied,
    ForegroundRequired,
    NotFound,
    Unsupported,
    /// The action ran but the read-back did not match what we intended.
    VerifyFailed,
    InvalidInput,
}

impl ErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PolicyBlocked => "policy_blocked",
            Self::PermissionDenied => "permission_denied",
            Self::ForegroundRequired => "foreground_required",
            Self::NotFound => "not_found",
            Self::Unsupported => "unsupported",
            Self::VerifyFailed => "verify_failed",
            Self::InvalidInput => "invalid_input",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for ErrorCode {}
