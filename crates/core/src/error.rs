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
    /// The daemon (or backend) could not be reached.
    Unavailable,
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
            Self::Unavailable => "unavailable",
        }
    }

    /// Inverse of `as_str`, for decoding errors that crossed the wire.
    pub fn from_code(s: &str) -> Option<Self> {
        Some(match s {
            "policy_blocked" => Self::PolicyBlocked,
            "permission_denied" => Self::PermissionDenied,
            "foreground_required" => Self::ForegroundRequired,
            "not_found" => Self::NotFound,
            "unsupported" => Self::Unsupported,
            "verify_failed" => Self::VerifyFailed,
            "invalid_input" => Self::InvalidInput,
            "unavailable" => Self::Unavailable,
            _ => return None,
        })
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for ErrorCode {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip() {
        for c in [
            ErrorCode::PolicyBlocked, ErrorCode::PermissionDenied, ErrorCode::ForegroundRequired,
            ErrorCode::NotFound, ErrorCode::Unsupported, ErrorCode::VerifyFailed,
            ErrorCode::InvalidInput, ErrorCode::Unavailable,
        ] {
            assert_eq!(ErrorCode::from_code(c.as_str()), Some(c));
        }
        assert_eq!(ErrorCode::from_code("bogus"), None);
    }
}
