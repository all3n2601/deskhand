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
    /// Another live session holds the lease on this app.
    Locked,
    /// This session does not hold a live lease on the app (never took it, or it expired).
    NoLease,
    /// No open session on this connection.
    NoSession,
    /// The daemon did not answer in time. An action may or may not have happened: read the app before retrying.
    Timeout,
    /// The person is using the keyboard or mouse, so input was held back and then given up on rather than
    /// interleaved with theirs. Nothing was sent.
    UserActive,
    /// The app's state, or the state this session last left it in, does not allow the action, so nothing
    /// was changed: a disabled menu item, or an undo of a value that has changed since.
    Conflict,
    /// The person pressed Escape twice: every action is refused until they resume (`deskhand resume`).
    /// Reads still work. Nothing was done.
    Stopped,
    /// The risky-action gate is on and the element's label means Send, Delete, Buy ... Nothing was done.
    RiskyBlocked,
    /// This session is over a budget (actions or bytes read per minute, focus steals). The message says
    /// when to retry, or that waiting will not help. Nothing was done.
    RateLimited,
    // ---- taint guard (wave 2) ----
    /// The taint guard is on and this session has read an app that carries other people's text (mail, chat,
    /// a web page), so it may not act in a different app now. Nothing was done.
    Tainted,
    // ---- approvals (R4.2) ----
    /// An `ask` rule matched, so the action was parked and a person has to approve it before it can run. Nothing
    /// was done. The detail names the approval id, says exactly what would happen and when the request lapses.
    ApprovalRequired,
    /// The person said no, the approval named does not belong to this action or this session, it was already
    /// used, or no approver is connected so there is nobody to ask. Nothing was done.
    ApprovalDenied,
    /// The request lapsed (or the approval was not used in time) before the person decided. Nothing was done.
    ApprovalExpired,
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
            Self::Locked => "locked",
            Self::NoLease => "no_lease",
            Self::NoSession => "no_session",
            Self::Timeout => "timeout",
            Self::UserActive => "user_active",
            Self::Conflict => "conflict",
            Self::Stopped => "stopped",
            Self::RiskyBlocked => "risky_blocked",
            Self::RateLimited => "rate_limited",
            Self::Tainted => "tainted",
            Self::ApprovalRequired => "approval_required",
            Self::ApprovalDenied => "approval_denied",
            Self::ApprovalExpired => "approval_expired",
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
            "locked" => Self::Locked,
            "no_lease" => Self::NoLease,
            "no_session" => Self::NoSession,
            "timeout" => Self::Timeout,
            "user_active" => Self::UserActive,
            "conflict" => Self::Conflict,
            "stopped" => Self::Stopped,
            "risky_blocked" => Self::RiskyBlocked,
            "rate_limited" => Self::RateLimited,
            "tainted" => Self::Tainted,
            "approval_required" => Self::ApprovalRequired,
            "approval_denied" => Self::ApprovalDenied,
            "approval_expired" => Self::ApprovalExpired,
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
            ErrorCode::InvalidInput, ErrorCode::Unavailable, ErrorCode::Locked, ErrorCode::NoLease,
            ErrorCode::NoSession, ErrorCode::Timeout, ErrorCode::UserActive, ErrorCode::Conflict,
            ErrorCode::Stopped, ErrorCode::RiskyBlocked, ErrorCode::RateLimited,
            ErrorCode::Tainted, ErrorCode::ApprovalRequired, ErrorCode::ApprovalDenied, ErrorCode::ApprovalExpired,
        ] {
            assert_eq!(ErrorCode::from_code(c.as_str()), Some(c));
        }
        assert_eq!(ErrorCode::from_code("bogus"), None);
    }
}
