/** Every `data.code` value the daemon uses (`crates/core/src/error.rs`). */
export const ErrorCode = {
  PolicyBlocked: "policy_blocked",
  PermissionDenied: "permission_denied",
  ForegroundRequired: "foreground_required",
  NotFound: "not_found",
  Unsupported: "unsupported",
  VerifyFailed: "verify_failed",
  InvalidInput: "invalid_input",
  Unavailable: "unavailable",
  Locked: "locked",
  NoLease: "no_lease",
  NoSession: "no_session",
  Timeout: "timeout",
  UserActive: "user_active",
  Conflict: "conflict",
  Stopped: "stopped",
  RiskyBlocked: "risky_blocked",
  RateLimited: "rate_limited",
} as const;
export type ErrorCode = (typeof ErrorCode)[keyof typeof ErrorCode];

export interface ErrorInit {
  codeName?: string | undefined;
  rpcCode?: number | undefined;
  data?: Record<string, unknown> | undefined;
}

/**
 * Base class. `code` is the typed `data.code` (undefined for one this SDK does not know, or none);
 * `codeName` the raw string; `rpcCode` the JSON-RPC number; `data` the whole `error.data` object.
 */
export class DeskhandError extends Error {
  static readonly code: ErrorCode | undefined = undefined;
  readonly code: ErrorCode | undefined;
  readonly codeName: string | undefined;
  readonly rpcCode: number | undefined;
  readonly data: Record<string, unknown>;

  constructor(message = "", init: ErrorInit = {}) {
    const code = (new.target as typeof DeskhandError).code;
    super(message || code || "deskhand error");
    this.name = new.target.name;
    this.code = code;
    this.codeName = init.codeName ?? code;
    this.rpcCode = init.rpcCode;
    this.data = init.data ?? {};
  }
}

/** The daemon's or this session's allow/deny policy refuses the app or the capability. */
export class PolicyBlockedError extends DeskhandError { static override readonly code = ErrorCode.PolicyBlocked; }
/** The OS refused the daemon (for example Accessibility not granted). Run `deskhand doctor`. */
export class PermissionDeniedError extends DeskhandError { static override readonly code = ErrorCode.PermissionDenied; }
export class ForegroundRequiredError extends DeskhandError { static override readonly code = ErrorCode.ForegroundRequired; }
/** No such app, element id or subscription (or, after a reconnect, an id that must be read again). */
export class NotFoundError extends DeskhandError { static override readonly code = ErrorCode.NotFound; }
export class UnsupportedError extends DeskhandError { static override readonly code = ErrorCode.Unsupported; }
/** The action ran but the read-back did not match what was intended. */
export class VerifyFailedError extends DeskhandError { static override readonly code = ErrorCode.VerifyFailed; }
export class InvalidInputError extends DeskhandError { static override readonly code = ErrorCode.InvalidInput; }
/** The daemon could not be reached, or the connection closed mid-call. */
export class UnavailableError extends DeskhandError { static override readonly code = ErrorCode.Unavailable; }
/** Another live session holds the lease on this app. */
export class LockedError extends DeskhandError { static override readonly code = ErrorCode.Locked; }
/** This session holds no live lease on the app. The client retakes it once on its own. */
export class NoLeaseError extends DeskhandError { static override readonly code = ErrorCode.NoLease; }
export class NoSessionError extends DeskhandError { static override readonly code = ErrorCode.NoSession; }
/** No answer in time. The call may still have happened: read the app before retrying an action. */
export class CallTimeoutError extends DeskhandError { static override readonly code = ErrorCode.Timeout; }
/** The person is using the keyboard or mouse; nothing was sent. */
export class UserActiveError extends DeskhandError { static override readonly code = ErrorCode.UserActive; }

/** The app's state does not allow this right now (a disabled menu item, or a value that changed since the change being undone). Nothing was changed. */
export class ConflictError extends DeskhandError { static override readonly code = ErrorCode.Conflict; }
/** The person pressed Escape twice: every action is refused until they resume (`deskhand resume`). Reads still work. Do not retry: only the person can lift it. */
export class StoppedError extends DeskhandError { static override readonly code = ErrorCode.Stopped; }
/** The daemon's risky-action gate refused a control labelled Send, Delete, Buy and the like (`data.detail` names the rule). Nothing was done; do not look for another way. */
export class RiskyBlockedError extends DeskhandError { static override readonly code = ErrorCode.RiskyBlocked; }
/** This session is over a budget the person set (`data.detail` says when to retry, or that waiting will not help). Nothing was done. */
export class RateLimitedError extends DeskhandError { static override readonly code = ErrorCode.RateLimited; }

/** The daemon speaks a protocol major version this SDK does not. */
export class ProtocolVersionError extends UnsupportedError {
  readonly supported: string[];
  constructor(message = "", init: ErrorInit & { supported?: unknown } = {}) {
    super(message, init);
    this.supported = Array.isArray(init.supported) ? init.supported.map(String) : [];
  }
}

/** A JSON-RPC error with no deskhand `data.code` (parse error, unknown method, malformed reply). */
export class ProtocolError extends DeskhandError {}

const BY_CODE = new Map<string, new (message?: string, init?: ErrorInit) => DeskhandError>(
  [
    PolicyBlockedError, PermissionDeniedError, ForegroundRequiredError, NotFoundError, UnsupportedError,
    VerifyFailedError, InvalidInputError, UnavailableError, LockedError, NoLeaseError, NoSessionError,
    CallTimeoutError, UserActiveError, ConflictError, StoppedError, RiskyBlockedError, RateLimitedError,
  ].map((c) => [c.code as string, c] as const),
);

const INVALID_PARAMS = -32602;

/** Turn a JSON-RPC `error` object into the matching exception. */
export function errorFromRpc(err: unknown): DeskhandError {
  if (typeof err !== "object" || err === null) return new ProtocolError("malformed error object");
  const e = err as Record<string, unknown>;
  const message = typeof e.message === "string" ? e.message : "";
  const rpcCode = typeof e.code === "number" ? e.code : undefined;
  const data = typeof e.data === "object" && e.data !== null ? (e.data as Record<string, unknown>) : {};
  const name = typeof data.code === "string" ? data.code : undefined;
  const init: ErrorInit = { codeName: name, rpcCode, data };
  const cls = name !== undefined ? BY_CODE.get(name) : undefined;
  if (cls) return new cls(message, init);
  if (name === undefined && rpcCode === INVALID_PARAMS) return new InvalidInputError(message, { rpcCode, data });
  return new ProtocolError(message, init);
}
