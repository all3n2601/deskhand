"""Errors. The daemon reports failures as JSON-RPC errors whose ``data.code`` is one of a fixed set of
strings; each has an exception class here, all under :class:`DeskhandError`."""
from __future__ import annotations

import enum
from typing import Any, Dict, Optional, Type


class ErrorCode(str, enum.Enum):
    """Every ``data.code`` value the daemon uses (``crates/core/src/error.rs``)."""

    POLICY_BLOCKED = "policy_blocked"
    PERMISSION_DENIED = "permission_denied"
    FOREGROUND_REQUIRED = "foreground_required"
    NOT_FOUND = "not_found"
    UNSUPPORTED = "unsupported"
    VERIFY_FAILED = "verify_failed"
    INVALID_INPUT = "invalid_input"
    UNAVAILABLE = "unavailable"
    LOCKED = "locked"
    NO_LEASE = "no_lease"
    NO_SESSION = "no_session"
    TIMEOUT = "timeout"
    USER_ACTIVE = "user_active"
    CONFLICT = "conflict"
    STOPPED = "stopped"
    RISKY_BLOCKED = "risky_blocked"
    RATE_LIMITED = "rate_limited"


class DeskhandError(Exception):
    """Base class. ``code`` is the typed ``data.code`` (None if the daemon sent one this SDK does not
    know, or none at all); ``code_name`` is the raw string; ``rpc_code`` the JSON-RPC number; ``data``
    the whole ``error.data`` object."""

    code: Optional[ErrorCode] = None

    def __init__(self, message: str = "", *, code_name: Optional[str] = None, rpc_code: Optional[int] = None,
                 data: Optional[Dict[str, Any]] = None) -> None:
        super().__init__(message or (self.code.value if self.code else "deskhand error"))
        self.message = str(self)
        self.code_name = code_name if code_name is not None else (self.code.value if self.code else None)
        self.rpc_code = rpc_code
        self.data = data or {}


class PolicyBlockedError(DeskhandError):
    """The daemon's or this session's allow/deny policy refuses the app or the capability."""
    code = ErrorCode.POLICY_BLOCKED


class PermissionDeniedError(DeskhandError):
    """The OS refused the daemon (for example Accessibility not granted). Run ``deskhand doctor``."""
    code = ErrorCode.PERMISSION_DENIED


class ForegroundRequiredError(DeskhandError):
    code = ErrorCode.FOREGROUND_REQUIRED


class NotFoundError(DeskhandError):
    """No such app, element id or subscription (or, after a reconnect, an id that must be re-read)."""
    code = ErrorCode.NOT_FOUND


class UnsupportedError(DeskhandError):
    code = ErrorCode.UNSUPPORTED


class VerifyFailedError(DeskhandError):
    """The action ran but the read-back did not match what was intended."""
    code = ErrorCode.VERIFY_FAILED


class InvalidInputError(DeskhandError):
    code = ErrorCode.INVALID_INPUT


class UnavailableError(DeskhandError):
    """The daemon (or its backend) could not be reached, or the connection closed mid-call."""
    code = ErrorCode.UNAVAILABLE


class LockedError(DeskhandError):
    """Another live session holds the lease on this app."""
    code = ErrorCode.LOCKED


class NoLeaseError(DeskhandError):
    """This session holds no live lease on the app. The client retakes it once on its own."""
    code = ErrorCode.NO_LEASE


class NoSessionError(DeskhandError):
    code = ErrorCode.NO_SESSION


class CallTimeoutError(DeskhandError):
    """No answer in time. The call may still have happened: read the app before retrying an action."""
    code = ErrorCode.TIMEOUT


class UserActiveError(DeskhandError):
    """The person is using the keyboard or mouse; nothing was sent."""
    code = ErrorCode.USER_ACTIVE


class ConflictError(DeskhandError):
    """The app's state does not allow this right now (a disabled menu item, or a value that changed since the
    change being undone). Nothing was changed."""
    code = ErrorCode.CONFLICT


class StoppedError(DeskhandError):
    """The person pressed Escape twice: every action is refused until they resume (``deskhand resume``).
    Reads still work. Do not retry: only the person can lift it."""
    code = ErrorCode.STOPPED


class RiskyBlockedError(DeskhandError):
    """The daemon's risky-action gate refused a control labelled Send, Delete, Buy and the like. ``data["detail"]``
    names the rule. Nothing was done; do not look for another way to press it."""
    code = ErrorCode.RISKY_BLOCKED


class RateLimitedError(DeskhandError):
    """This session is over a budget the person set. ``data["detail"]`` says when to retry, or that waiting
    will not help. Nothing was done."""
    code = ErrorCode.RATE_LIMITED


class ProtocolVersionError(UnsupportedError):
    """The daemon speaks a protocol major version this SDK does not."""

    def __init__(self, message: str = "", *, supported: Optional[list] = None, **kw: Any) -> None:
        super().__init__(message, **kw)
        self.supported = list(supported or [])


class ProtocolError(DeskhandError):
    """A JSON-RPC error with no deskhand ``data.code`` (parse error, unknown method, malformed reply)."""


_BY_CODE: Dict[str, Type[DeskhandError]] = {
    cls.code.value: cls  # type: ignore[union-attr]
    for cls in (
        PolicyBlockedError, PermissionDeniedError, ForegroundRequiredError, NotFoundError, UnsupportedError,
        VerifyFailedError, InvalidInputError, UnavailableError, LockedError, NoLeaseError, NoSessionError,
        CallTimeoutError, UserActiveError, ConflictError, StoppedError, RiskyBlockedError, RateLimitedError,
    )
}

INVALID_PARAMS = -32602


def error_from_rpc(err: Any) -> DeskhandError:
    """Turn a JSON-RPC ``error`` object into the matching exception."""
    if not isinstance(err, dict):
        return ProtocolError("malformed error object")
    message = err.get("message") if isinstance(err.get("message"), str) else ""
    rpc_code = err.get("code") if isinstance(err.get("code"), int) else None
    data = err.get("data") if isinstance(err.get("data"), dict) else {}
    name = data.get("code") if isinstance(data.get("code"), str) else None
    kw = dict(code_name=name, rpc_code=rpc_code, data=data)
    cls = _BY_CODE.get(name) if name else None
    if cls is not None:
        return cls(message, **kw)
    if name is None and rpc_code == INVALID_PARAMS:
        return InvalidInputError(message, code_name=None, rpc_code=rpc_code, data=data)
    return ProtocolError(message, **kw)
