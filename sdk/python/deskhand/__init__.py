"""Python client for the deskhand daemon. Standard library only."""
from .client import DEFAULT_CALL_TIMEOUT, MAX_LINE, PROTOCOL_VERSION, Client, Subscription, connect, default_socket_path
from .errors import (
    CallTimeoutError, ConflictError, DeskhandError, ErrorCode, ForegroundRequiredError, InvalidInputError, LockedError,
    NoLeaseError, NoSessionError, NotFoundError, PermissionDeniedError, PolicyBlockedError, ProtocolError,
    ProtocolVersionError, RateLimitedError, RiskyBlockedError, StoppedError, UnavailableError, UnsupportedError, UserActiveError, VerifyFailedError,
)
from .types import Bounds, Check, Done, Event, EventKind, Image, Metrics, Node, Outcome, ServerInfo

__version__ = "0.1.0"

__all__ = [
    "Client", "Subscription", "connect", "default_socket_path", "PROTOCOL_VERSION", "MAX_LINE", "DEFAULT_CALL_TIMEOUT",
    "Bounds", "Check", "Done", "Event", "EventKind", "Image", "Metrics", "Node", "Outcome", "ServerInfo",
    "ErrorCode", "DeskhandError", "PolicyBlockedError", "PermissionDeniedError", "ForegroundRequiredError",
    "NotFoundError", "UnsupportedError", "VerifyFailedError", "InvalidInputError", "UnavailableError",
    "LockedError", "NoLeaseError", "NoSessionError", "CallTimeoutError", "UserActiveError",
    "ConflictError", "StoppedError", "RiskyBlockedError", "RateLimitedError",
    "ProtocolVersionError", "ProtocolError",
]
