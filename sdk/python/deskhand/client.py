"""Blocking client for the deskhand daemon: JSON-RPC 2.0, one JSON object per line, over a unix socket.

One reader thread per connection splits the stream into responses (matched to calls by ``id``) and ``event``
notifications (routed to subscriptions). Calls on one :class:`Client` are serialized; subscriptions are
consumed from any thread."""
from __future__ import annotations

import collections
import json
import os
import queue
import socket
import stat
import sys
import tempfile
import threading
import time
from typing import Any, Callable, Deque, Dict, Iterable, Iterator, List, Mapping, Optional, Sequence, Set, Tuple, Union

from .errors import (
    CallTimeoutError, DeskhandError, InvalidInputError, NotFoundError, NoLeaseError, ProtocolError,
    ProtocolVersionError, UnavailableError, error_from_rpc,
)
from .types import Check, Done, Event, EventKind, Image, Metrics, Node, Outcome, ServerInfo

#: The protocol version this SDK was written against. The daemon accepts any client whose major matches.
PROTOCOL_VERSION = "0.12.0"
#: Largest request line the daemon accepts, in bytes. Longer requests are refused locally.
MAX_LINE = 1 << 20
DEFAULT_CALL_TIMEOUT = 30.0
# Renew a lease when less than this fraction of it is left.
LEASE_RENEW_FRACTION = 0.25

Action = Dict[str, Any]


def _clean(path: str) -> str:
    """``path`` spelled without what makes ``lstat`` follow a symlink at its last component: POSIX ``lstat("link/")``
    and ``lstat("link/.")`` resolve the link. Trailing ``/`` and ``/.`` and repeated ``//`` are dropped (``link/``,
    ``link/.`` and ``link//`` all become ``link``), a root stays ``/``, and ``..`` is kept (collapsing it lexically
    is wrong across a symlink). Every path that is looked at with ``lstat`` goes through this first, and the same
    spelling is then connected to, so the check and the use agree. Only on POSIX: Windows paths are left alone."""
    if os.sep != "/" or not path:
        return path
    parts = [p for p in path.split("/") if p not in ("", ".")]
    if path.startswith("/"):
        return "/" + "/".join(parts)
    return "/".join(parts) if parts else "."


def _tmp_dir() -> str:
    """The temp directory the daemon uses (Rust's ``std::env::temp_dir``): ``$TMPDIR`` as given when it is set and not
    empty, even if it does not exist (the directory check then fails closed, never a quiet switch to another
    directory), else ``/tmp``. ``tempfile.gettempdir()`` would pick another, writable one instead. Windows has no
    ``$TMPDIR`` rule: its per-user temp directory."""
    if os.name == "nt":
        return tempfile.gettempdir()
    return os.environ.get("TMPDIR") or "/tmp"


def _dir_problem(path: str) -> Optional[str]:
    """Why ``path`` is not a private directory of ours (a real directory, not a symlink, owned by the current
    user, mode exactly ``0700``), or ``None`` when it is, or when it does not exist (connecting says so) or the
    platform has no uid (Windows, where the per-user temp directory is the guard)."""
    getuid = getattr(os, "getuid", None)
    if getuid is None:
        return None
    path = _clean(path)
    try:
        st = os.lstat(path)
    except FileNotFoundError:
        return None
    except OSError as e:
        return f"{path}: {e}"
    if stat.S_ISLNK(st.st_mode):
        return f"{path} is a symbolic link"
    if not stat.S_ISDIR(st.st_mode):
        return f"{path} is not a directory"
    if st.st_uid != getuid():
        return f"{path} is owned by another user (uid {st.st_uid}), not you"
    if stat.S_IMODE(st.st_mode) != 0o700:
        return f"{path} has mode {stat.S_IMODE(st.st_mode):o}, not 0700"
    return None


def _is_private_dir(path: str) -> bool:
    path = _clean(path)
    return os.path.isdir(path) and _dir_problem(path) is None


def _runtime_dir(env: Mapping[str, str], platform: str, tmp: str, uid: Optional[int]) -> str:
    """The directory a socket goes in when no path is given (the daemon's rule): ``$XDG_RUNTIME_DIR``; else, on
    macOS, ``$TMPDIR`` when it is user-private (the OS default is; ``TMPDIR=/tmp`` is not); else, off Windows, a
    per-user ``<tmp>/deskhand-<uid>`` that the daemon creates ``0700``. Never the bare shared temp directory."""
    xdg = env.get("XDG_RUNTIME_DIR")
    if xdg:
        return _clean(xdg)  # verified before connecting, not here
    if platform == "darwin":
        t = env.get("TMPDIR")
        if t and _is_private_dir(t):
            return _clean(t)
    if uid is None:
        return tmp  # Windows: the temp directory is already per user
    return os.path.join(_clean(tmp), f"deskhand-{uid}")


def _getuid() -> Optional[int]:
    getuid = getattr(os, "getuid", None)
    return getuid() if getuid is not None else None


def default_socket_path() -> str:
    """``$DESKHAND_SOCKET``, else ``deskhand.sock`` in the daemon's default directory: ``$XDG_RUNTIME_DIR``, else
    (macOS) a user-private ``$TMPDIR``, else ``<tmpdir>/deskhand-<uid>`` (never the bare shared temp directory)."""
    env = os.environ.get("DESKHAND_SOCKET")
    if env:
        return env
    return os.path.join(_runtime_dir(os.environ, sys.platform, _tmp_dir(), _getuid()), "deskhand.sock")


def _major(version: Any) -> Optional[int]:
    try:
        return int(str(version).split(".")[0])
    except ValueError:
        return None


class _NotSent(Exception):
    """The request never reached the daemon (so it is safe to send it again on a new connection)."""


class _Slot:
    __slots__ = ("event", "response")

    def __init__(self) -> None:
        self.event = threading.Event()
        self.response: Optional[Dict[str, Any]] = None


def _same_dir(a: str, b: str) -> bool:
    a, b = _clean(a), _clean(b)
    if a == b:
        return True
    try:
        return os.path.samefile(a, b)  # follows links: `dir/sub/..` and `/tmp` vs `/private/tmp` agree
    except OSError:
        return False


def _check_socket(path: str) -> None:
    """Refuse a socket that is not the current user's own. Where the default path lands in a directory anyone
    could write (a shared temp directory), another user could have put a socket of their own (or a link to one)
    there to impersonate the daemon and read what is sent to it. So: the per-user fallback directory and
    ``$XDG_RUNTIME_DIR`` must be private when the socket sits directly in them, and the socket itself (``lstat``,
    so a symlink is seen as one) must be a socket owned by this user. Not checked where the platform has no uid
    (Windows)."""
    uid = _getuid()
    if uid is None:
        return
    path = _clean(path)
    parent = os.path.dirname(path) or "."
    guarded = [(os.path.join(_tmp_dir(), f"deskhand-{uid}"), False)]
    xdg = os.environ.get("XDG_RUNTIME_DIR")
    if xdg:
        guarded.append((xdg, True))
    for d, is_xdg in guarded:
        if _same_dir(parent, d):
            # the directory the rule names, and then the one this path actually sits in (an explicit socket path
            # spelled through a link to it is judged by the spelling it uses)
            problem = _dir_problem(d) or (None if _clean(parent) == _clean(d) else _dir_problem(parent))
            if problem:
                fix = (
                    "point XDG_RUNTIME_DIR at a private directory, or unset it, or set DESKHAND_SOCKET to a private path"
                    if is_xdg else "chmod 700 it or remove it, or set DESKHAND_SOCKET to a private path"
                )
                raise UnavailableError(f"refusing to connect to {path}: {problem}{' (it is $XDG_RUNTIME_DIR)' if is_xdg else ''}. {fix}")
            break
    try:
        st = os.lstat(path)
    except OSError:
        return  # missing or unreadable: connect() will say so
    if stat.S_ISLNK(st.st_mode):
        raise UnavailableError(f"refusing to connect to {path}: it is a symbolic link. Set DESKHAND_SOCKET to your own daemon's socket")
    if not stat.S_ISSOCK(st.st_mode):
        raise UnavailableError(f"refusing to connect to {path}: it is not a socket")
    if st.st_uid != uid:
        raise UnavailableError(f"refusing to connect to {path}: it is owned by another user (uid {st.st_uid}), not you. Set DESKHAND_SOCKET to your own daemon's socket")


class _Connection:
    def __init__(self, path: str, connect_timeout: float) -> None:
        path = _clean(path)  # looked at and connected to under one spelling
        self.path = path
        _check_socket(path)
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            self.sock.settimeout(connect_timeout)
            self.sock.connect(path)
            self.sock.settimeout(None)
        except OSError as e:
            self.sock.close()
            raise UnavailableError(f"cannot connect to the deskhand daemon at {path}: {e} (is `deskhand daemon` running?)") from e
        self.closed = threading.Event()
        self._lock = threading.Lock()  # guards pending, sub queues, orphans
        self._send_lock = threading.Lock()
        self._pending: Dict[int, _Slot] = {}
        self._sub_queues: Dict[str, "queue.Queue[Optional[Event]]"] = {}
        self._orphans: Deque[Tuple[str, Event]] = collections.deque(maxlen=256)
        self._thread = threading.Thread(target=self._read_loop, name="deskhand-reader", daemon=True)
        self._thread.start()

    # -- reading ---------------------------------------------------------------------------------------
    def _read_loop(self) -> None:
        buf = b""
        try:
            while True:
                chunk = self.sock.recv(65536)
                if not chunk:
                    break
                buf += chunk
                while True:
                    nl = buf.find(b"\n")
                    if nl < 0:
                        break
                    line, buf = buf[:nl], buf[nl + 1:]
                    if line.strip():
                        self._handle_line(line)
        except OSError:
            pass
        finally:
            self._shutdown()

    def _handle_line(self, line: bytes) -> None:
        try:
            msg = json.loads(line.decode("utf-8", errors="replace"))
        except ValueError:
            return  # not ours to interpret; the call it belonged to (if any) will time out
        if not isinstance(msg, dict):
            return
        if msg.get("method") == "event" and "id" not in msg:
            params = msg.get("params")
            if isinstance(params, dict) and isinstance(params.get("event"), dict):
                self._route_event(str(params.get("subscription") or ""), params["event"])
            return
        rid = msg.get("id")
        if isinstance(rid, int) and ("result" in msg or "error" in msg):
            with self._lock:
                slot = self._pending.pop(rid, None)
            if slot is not None:
                slot.response = msg
                slot.event.set()

    def _route_event(self, sub: str, raw: Dict[str, Any]) -> None:
        with self._lock:
            if sub == "":  # overflow markers describe the connection: every subscription hears them
                for sid, q in self._sub_queues.items():
                    q.put(Event.from_dict(raw, sid))
            elif sub in self._sub_queues:
                self._sub_queues[sub].put(Event.from_dict(raw, sub))
            else:  # the event beat the subscribe response to the caller; keep it for register_subscription
                self._orphans.append((sub, Event.from_dict(raw, sub)))

    def _shutdown(self) -> None:
        self.closed.set()
        with self._lock:
            pending, self._pending = list(self._pending.values()), {}
            queues = list(self._sub_queues.values())
        for slot in pending:
            slot.event.set()  # response stays None: the connection went away
        for q in queues:
            q.put(None)

    def close(self) -> None:
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        try:
            self.sock.close()
        except OSError:
            pass
        self._shutdown()

    # -- calls -----------------------------------------------------------------------------------------
    def request(self, rid: int, line: bytes, timeout: float) -> Dict[str, Any]:
        slot = _Slot()
        with self._lock:
            if self.closed.is_set():
                raise _NotSent()
            self._pending[rid] = slot
        try:
            with self._send_lock:
                self.sock.sendall(line)
        except OSError as e:
            with self._lock:
                self._pending.pop(rid, None)
            self._shutdown()
            raise _NotSent() from e
        if not slot.event.wait(timeout):
            with self._lock:
                self._pending.pop(rid, None)
            raise CallTimeoutError("no answer in time; the call may still have happened (read the app before retrying an action)")
        if slot.response is None:
            raise UnavailableError("the connection closed before the daemon answered; whether the call ran is unknown")
        return slot.response

    # -- subscriptions ---------------------------------------------------------------------------------
    def register_subscription(self, sub: str) -> "queue.Queue[Optional[Event]]":
        q: "queue.Queue[Optional[Event]]" = queue.Queue()
        with self._lock:
            self._sub_queues[sub] = q
            keep: Deque[Tuple[str, Event]] = collections.deque(maxlen=256)
            for s, ev in self._orphans:
                (q.put(ev) if s == sub else keep.append((s, ev)))
            self._orphans = keep
            if self.closed.is_set():
                q.put(None)
        return q

    def unregister_subscription(self, sub: str) -> None:
        with self._lock:
            self._sub_queues.pop(sub, None)


class Subscription:
    """A stream of events for one app. Iterate it (``for ev in sub``); iteration ends when it is closed or
    the connection is lost. Use as a context manager to unsubscribe on exit."""

    def __init__(self, client: "Client", sub_id: str, conn: _Connection, q: "queue.Queue[Optional[Event]]") -> None:
        self.id = sub_id
        self._client, self._conn, self._q = client, conn, q
        self._closed = False
        self._ended = False

    @property
    def closed(self) -> bool:
        return self._closed or self._ended

    def next_event(self, timeout: Optional[float] = None) -> Optional[Event]:
        """The next event, or None if none arrived within ``timeout`` seconds or the stream has ended."""
        if self._ended:
            return None
        try:
            item = self._q.get(timeout=timeout)
        except queue.Empty:
            return None
        if item is None:
            self._ended = True
        return item

    def events(self, idle_timeout: Optional[float] = None) -> Iterator[Event]:
        """Yield events until the stream ends (or ``idle_timeout`` seconds pass with none)."""
        while True:
            ev = self.next_event(idle_timeout)
            if ev is None:
                return
            yield ev

    def __iter__(self) -> Iterator[Event]:
        return self.events()

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        self._conn.unregister_subscription(self.id)
        self._client._forget(self)
        if not self._conn.closed.is_set():
            try:
                self._client._unsubscribe_on(self._conn, self.id)
            except DeskhandError:
                pass
        self._q.put(None)

    def _end_local(self) -> None:
        # the connection is going away: nothing to tell the daemon
        self._closed = True
        self._conn.unregister_subscription(self.id)
        self._q.put(None)

    def __enter__(self) -> "Subscription":
        return self

    def __exit__(self, *exc: Any) -> None:
        self.close()


class Client:
    """Connect to a daemon, hold a session, take leases for you, and offer typed helpers.

    ``allow``/``deny`` narrow this session below the daemon's own policy (they can never widen it).
    ``auto_reconnect``: if the connection dies, the next call opens a new one and a new session. Leases and
    subscriptions do not survive that, and element ids from before it are refused until the app is read
    again (``tree``), exactly like the Rust client.
    """

    def __init__(
        self,
        path: Optional[str] = None,
        *,
        name: str = "python-sdk",
        allow: Optional[Sequence[str]] = None,
        deny: Sequence[str] = (),
        call_timeout: float = DEFAULT_CALL_TIMEOUT,
        connect_timeout: float = 5.0,
        auto_reconnect: bool = True,
        lease_ttl_ms: Optional[int] = None,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self.path = path or default_socket_path()
        self.name = name
        self.allow = list(allow) if allow is not None else None
        self.deny = list(deny)
        self.call_timeout = call_timeout
        self.connect_timeout = connect_timeout
        self.auto_reconnect = auto_reconnect
        self.lease_ttl_ms = lease_ttl_ms
        self._clock = clock
        self._lock = threading.RLock()
        self._conn: Optional[_Connection] = None
        self._next_id = 1
        self._user_closed = False
        self.server: Optional[ServerInfo] = None
        self.session: Optional[str] = None
        # app -> (deadline in clock seconds, granted ttl in ms)
        self._leases: Dict[str, Tuple[float, int]] = {}
        self._reconnected = False
        self._read_since_reconnect: Set[str] = set()
        self._subs: List[Subscription] = []

    # -- connection ------------------------------------------------------------------------------------
    @classmethod
    def connect(cls, path: Optional[str] = None, **kw: Any) -> "Client":
        """Create a client and connect it (handshake plus ``session.open``)."""
        c = cls(path, **kw)
        c.open()
        return c

    def open(self) -> "Client":
        with self._lock:
            if self._conn is None or self._conn.closed.is_set():
                self._user_closed = False
                self._conn = self._new_connection()
        return self

    def _new_connection(self) -> _Connection:
        conn = _Connection(self.path, self.connect_timeout)
        try:
            hello = self._rpc(conn, "hello", {"protocol_version": PROTOCOL_VERSION}, hello=True)
            info = ServerInfo.from_dict(hello if isinstance(hello, dict) else {})
            if _major(info.protocol_version) != _major(PROTOCOL_VERSION):
                raise ProtocolVersionError(
                    f"daemon speaks protocol {info.protocol_version!r}; this SDK speaks {PROTOCOL_VERSION} (major versions must match)",
                    supported=[info.protocol_version],
                )
            params: Dict[str, Any] = {"name": self.name, "deny": self.deny}
            if self.allow is not None:
                params["allow"] = self.allow
            opened = self._rpc(conn, "session.open", params)
            if not isinstance(opened, dict) or not isinstance(opened.get("session"), str):
                raise ProtocolError("session.open returned no session id")
        except BaseException:
            conn.close()
            raise
        self.server, self.session = info, opened["session"]
        return conn

    def close(self) -> None:
        with self._lock:
            self._user_closed = True
            for s in list(self._subs):
                s._end_local()
            self._subs.clear()
            if self._conn is not None:
                self._conn.close()
            self._conn = None
            self._leases.clear()

    def __enter__(self) -> "Client":
        return self.open()

    def __exit__(self, *exc: Any) -> None:
        self.close()

    def _reconnect(self) -> None:
        if self._conn is not None:
            self._conn.close()
        self._conn = None
        self._conn = self._new_connection()
        self._leases.clear()
        self._reconnected = True
        self._read_since_reconnect.clear()

    def _ensure_connected(self) -> _Connection:
        if self._user_closed:
            raise UnavailableError("the client is closed")
        if self._conn is None:
            raise UnavailableError("the client is not connected (use `with Client(...)` or Client.connect())")
        if self._conn.closed.is_set():
            if not self.auto_reconnect:
                raise UnavailableError("the connection to the daemon was lost")
            self._reconnect()
        assert self._conn is not None
        return self._conn

    # -- raw calls -------------------------------------------------------------------------------------
    def _exchange(self, conn: _Connection, method: str, params: Optional[Dict[str, Any]]) -> Any:
        """One request/response on ``conn``. Raises _NotSent if the request never left (safe to resend)."""
        rid = self._next_id
        self._next_id += 1
        req: Dict[str, Any] = {"jsonrpc": "2.0", "id": rid, "method": method}
        if params is not None:
            req["params"] = params
        line = json.dumps(req, separators=(",", ":"), ensure_ascii=False).encode("utf-8") + b"\n"
        if len(line) > MAX_LINE:
            raise InvalidInputError(f"request is {len(line)} bytes; the daemon accepts at most {MAX_LINE}")
        resp = conn.request(rid, line, self.call_timeout)
        if "error" in resp:
            raise error_from_rpc(resp["error"])
        if "result" not in resp:
            raise ProtocolError("response has neither result nor error")
        return resp["result"]

    def _rpc(self, conn: _Connection, method: str, params: Optional[Dict[str, Any]], hello: bool = False) -> Any:
        """Like _exchange, for a connection being set up (no retry)."""
        try:
            return self._exchange(conn, method, params)
        except _NotSent:
            raise UnavailableError("the connection to the daemon was lost before the request was sent") from None
        except DeskhandError as e:
            if hello and e.code_name == "unsupported":
                raise ProtocolVersionError(e.message, supported=e.data.get("supported"), code_name=e.code_name,
                                           rpc_code=e.rpc_code, data=e.data) from None
            raise

    def call(self, method: str, params: Optional[Dict[str, Any]] = None) -> Any:
        """Send any method and return its raw ``result``. If the connection had broken before the request
        was sent, a new one is opened and the request goes out once more (a request that was sent and not
        answered is never repeated: whether it ran is unknown)."""
        with self._lock:
            conn = self._ensure_connected()
            try:
                return self._exchange(conn, method, params)
            except _NotSent:
                if not self.auto_reconnect or self._user_closed:
                    raise UnavailableError("the connection to the daemon was lost before the request was sent") from None
            self._reconnect()
            assert self._conn is not None
            try:
                return self._exchange(self._conn, method, params)
            except _NotSent:
                raise UnavailableError("the connection to the daemon was lost before the request was sent") from None

    # -- reading ---------------------------------------------------------------------------------------
    def _read_loop(self) -> None:
        buf = b""
        try:
            while True:
                chunk = self.sock.recv(65536)
                if not chunk:
                    break
                buf += chunk
                while True:
                    nl = buf.find(b"\n")
                    if nl < 0:
                        break
                    line, buf = buf[:nl], buf[nl + 1:]
                    if line.strip():
                        self._handle_line(line)
        except OSError:
            pass
        finally:
            self._shutdown()

    def _handle_line(self, line: bytes) -> None:
        try:
            msg = json.loads(line.decode("utf-8", errors="replace"))
        except ValueError:
            return  # not ours to interpret; the call it belonged to (if any) will time out
        if not isinstance(msg, dict):
            return
        if msg.get("method") == "event" and "id" not in msg:
            params = msg.get("params")
            if isinstance(params, dict) and isinstance(params.get("event"), dict):
                self._route_event(str(params.get("subscription") or ""), params["event"])
            return
        rid = msg.get("id")
        if isinstance(rid, int) and ("result" in msg or "error" in msg):
            with self._lock:
                slot = self._pending.pop(rid, None)
            if slot is not None:
                slot.response = msg
                slot.event.set()

    def _route_event(self, sub: str, raw: Dict[str, Any]) -> None:
        with self._lock:
            if sub == "":  # overflow markers describe the connection: every subscription hears them
                for sid, q in self._sub_queues.items():
                    q.put(Event.from_dict(raw, sid))
            elif sub in self._sub_queues:
                self._sub_queues[sub].put(Event.from_dict(raw, sub))
            else:  # the event beat the subscribe response to the caller; keep it for register_subscription
                self._orphans.append((sub, Event.from_dict(raw, sub)))

    def _shutdown(self) -> None:
        self.closed.set()
        with self._lock:
            pending, self._pending = list(self._pending.values()), {}
            queues = list(self._sub_queues.values())
        for slot in pending:
            slot.event.set()  # response stays None: the connection went away
        for q in queues:
            q.put(None)

    def close(self) -> None:
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        try:
            self.sock.close()
        except OSError:
            pass
        self._shutdown()

    # -- calls -----------------------------------------------------------------------------------------
    def request(self, rid: int, line: bytes, timeout: float) -> Dict[str, Any]:
        slot = _Slot()
        with self._lock:
            if self.closed.is_set():
                raise _NotSent()
            self._pending[rid] = slot
        try:
            with self._send_lock:
                self.sock.sendall(line)
        except OSError as e:
            with self._lock:
                self._pending.pop(rid, None)
            self._shutdown()
            raise _NotSent() from e
        if not slot.event.wait(timeout):
            with self._lock:
                self._pending.pop(rid, None)
            raise CallTimeoutError("no answer in time; the call may still have happened (read the app before retrying an action)")
        if slot.response is None:
            raise UnavailableError("the connection closed before the daemon answered; whether the call ran is unknown")
        return slot.response

    # -- subscriptions ---------------------------------------------------------------------------------
    def register_subscription(self, sub: str) -> "queue.Queue[Optional[Event]]":
        q: "queue.Queue[Optional[Event]]" = queue.Queue()
        with self._lock:
            self._sub_queues[sub] = q
            keep: Deque[Tuple[str, Event]] = collections.deque(maxlen=256)
            for s, ev in self._orphans:
                (q.put(ev) if s == sub else keep.append((s, ev)))
            self._orphans = keep
            if self.closed.is_set():
                q.put(None)
        return q

    def unregister_subscription(self, sub: str) -> None:
        with self._lock:
            self._sub_queues.pop(sub, None)


class Subscription:
    """A stream of events for one app. Iterate it (``for ev in sub``); iteration ends when it is closed or
    the connection is lost. Use as a context manager to unsubscribe on exit."""

    def __init__(self, client: "Client", sub_id: str, conn: _Connection, q: "queue.Queue[Optional[Event]]") -> None:
        self.id = sub_id
        self._client, self._conn, self._q = client, conn, q
        self._closed = False
        self._ended = False

    @property
    def closed(self) -> bool:
        return self._closed or self._ended

    def next_event(self, timeout: Optional[float] = None) -> Optional[Event]:
        """The next event, or None if none arrived within ``timeout`` seconds or the stream has ended."""
        if self._ended:
            return None
        try:
            item = self._q.get(timeout=timeout)
        except queue.Empty:
            return None
        if item is None:
            self._ended = True
        return item

    def events(self, idle_timeout: Optional[float] = None) -> Iterator[Event]:
        """Yield events until the stream ends (or ``idle_timeout`` seconds pass with none)."""
        while True:
            ev = self.next_event(idle_timeout)
            if ev is None:
                return
            yield ev

    def __iter__(self) -> Iterator[Event]:
        return self.events()

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        self._conn.unregister_subscription(self.id)
        self._client._forget(self)
        if not self._conn.closed.is_set():
            try:
                self._client._unsubscribe_on(self._conn, self.id)
            except DeskhandError:
                pass
        self._q.put(None)

    def _end_local(self) -> None:
        # the connection is going away: nothing to tell the daemon
        self._closed = True
        self._conn.unregister_subscription(self.id)
        self._q.put(None)

    def __enter__(self) -> "Subscription":
        return self

    def __exit__(self, *exc: Any) -> None:
        self.close()


class Client:
    """Connect to a daemon, hold a session, take leases for you, and offer typed helpers.

    ``allow``/``deny`` narrow this session below the daemon's own policy (they can never widen it).
    ``auto_reconnect``: if the connection dies, the next call opens a new one and a new session. Leases and
    subscriptions do not survive that, and element ids from before it are refused until the app is read
    again (``tree``), exactly like the Rust client.
    """

    def __init__(
        self,
        path: Optional[str] = None,
        *,
        name: str = "python-sdk",
        allow: Optional[Sequence[str]] = None,
        deny: Sequence[str] = (),
        call_timeout: float = DEFAULT_CALL_TIMEOUT,
        connect_timeout: float = 5.0,
        auto_reconnect: bool = True,
        lease_ttl_ms: Optional[int] = None,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self.path = path or default_socket_path()
        self.name = name
        self.allow = list(allow) if allow is not None else None
        self.deny = list(deny)
        self.call_timeout = call_timeout
        self.connect_timeout = connect_timeout
        self.auto_reconnect = auto_reconnect
        self.lease_ttl_ms = lease_ttl_ms
        self._clock = clock
        self._lock = threading.RLock()
        self._conn: Optional[_Connection] = None
        self._next_id = 1
        self._user_closed = False
        self.server: Optional[ServerInfo] = None
        self.session: Optional[str] = None
        # app -> (deadline in clock seconds, granted ttl in ms)
        self._leases: Dict[str, Tuple[float, int]] = {}
        self._reconnected = False
        self._read_since_reconnect: Set[str] = set()
        self._subs: List[Subscription] = []

    # -- connection ------------------------------------------------------------------------------------
    @classmethod
    def connect(cls, path: Optional[str] = None, **kw: Any) -> "Client":
        """Create a client and connect it (handshake plus ``session.open``)."""
        c = cls(path, **kw)
        c.open()
        return c

    def open(self) -> "Client":
        with self._lock:
            if self._conn is None or self._conn.closed.is_set():
                self._user_closed = False
                self._conn = self._new_connection()
        return self

    def _new_connection(self) -> _Connection:
        conn = _Connection(self.path, self.connect_timeout)
        try:
            hello = self._rpc(conn, "hello", {"protocol_version": PROTOCOL_VERSION}, hello=True)
            info = ServerInfo.from_dict(hello if isinstance(hello, dict) else {})
            if _major(info.protocol_version) != _major(PROTOCOL_VERSION):
                raise ProtocolVersionError(
                    f"daemon speaks protocol {info.protocol_version!r}; this SDK speaks {PROTOCOL_VERSION} (major versions must match)",
                    supported=[info.protocol_version],
                )
            params: Dict[str, Any] = {"name": self.name, "deny": self.deny}
            if self.allow is not None:
                params["allow"] = self.allow
            opened = self._rpc(conn, "session.open", params)
            if not isinstance(opened, dict) or not isinstance(opened.get("session"), str):
                raise ProtocolError("session.open returned no session id")
        except BaseException:
            conn.close()
            raise
        self.server, self.session = info, opened["session"]
        return conn

    def close(self) -> None:
        with self._lock:
            self._user_closed = True
            for s in list(self._subs):
                s._end_local()
            self._subs.clear()
            if self._conn is not None:
                self._conn.close()
            self._conn = None
            self._leases.clear()

    def __enter__(self) -> "Client":
        return self.open()

    def __exit__(self, *exc: Any) -> None:
        self.close()

    def _reconnect(self) -> None:
        if self._conn is not None:
            self._conn.close()
        self._conn = None
        self._conn = self._new_connection()
        self._leases.clear()
        self._reconnected = True
        self._read_since_reconnect.clear()

    def _ensure_connected(self) -> _Connection:
        if self._user_closed:
            raise UnavailableError("the client is closed")
        if self._conn is None:
            raise UnavailableError("the client is not connected (use `with Client(...)` or Client.connect())")
        if self._conn.closed.is_set():
            if not self.auto_reconnect:
                raise UnavailableError("the connection to the daemon was lost")
            self._reconnect()
        assert self._conn is not None
        return self._conn

    # -- raw calls -------------------------------------------------------------------------------------
    def _rpc(self, conn: _Connection, method: str, params: Optional[Dict[str, Any]], hello: bool = False) -> Any:
        rid = self._next_id
        self._next_id += 1
        req: Dict[str, Any] = {"jsonrpc": "2.0", "id": rid, "method": method}
        if params is not None:
            req["params"] = params
        line = json.dumps(req, separators=(",", ":"), ensure_ascii=False).encode("utf-8") + b"\n"
        if len(line) > MAX_LINE:
            raise InvalidInputError(f"request is {len(line)} bytes; the daemon accepts at most {MAX_LINE}")
        try:
            resp = conn.request(rid, line, self.call_timeout)
        except _NotSent:
            raise UnavailableError("the connection to the daemon was lost before the request was sent") from None
        if "error" in resp:
            err = error_from_rpc(resp["error"])
            if hello and err.code_name == "unsupported":
                raise ProtocolVersionError(err.message, supported=err.data.get("supported"), code_name=err.code_name,
                                           rpc_code=err.rpc_code, data=err.data)
            raise err
        if "result" not in resp:
            raise ProtocolError("response has neither result nor error")
        return resp["result"]

    def call(self, method: str, params: Optional[Dict[str, Any]] = None) -> Any:
        """Send any method and return its raw ``result``. If the connection had broken before anything was
        sent, a new one is opened and the call is sent once more."""
        with self._lock:
            conn = self._ensure_connected()
            try:
                return self._rpc_retry(conn, method, params)
            except _NotSent:  # pragma: no cover (translated in _rpc)
                raise UnavailableError("the connection to the daemon was lost")

    def _rpc_retry(self, conn: _Connection, method: str, params: Optional[Dict[str, Any]]) -> Any:
        try:
            return self._rpc_send(conn, method, params)
        except _NotSent:
            if not self.auto_reconnect or self._user_closed:
                raise UnavailableError("the connection to the daemon was lost before the request was sent") from None
            self._reconnect()
            assert self._conn is not None
            try:
                return self._rpc_send(self._conn, method, params)
            except _NotSent:
                raise UnavailableError("the connection to the daemon was lost before the request was sent") from None

    def _rpc_send(self, conn: _Connection, method: str, params: Optional[Dict[str, Any]]) -> Any:
        # like _rpc, but lets _NotSent through so the caller can retry on a fresh connection
        rid = self._next_id
        self._next_id += 1
        req: Dict[str, Any] = {"jsonrpc": "2.0", "id": rid, "method": method}
        if params is not None:
            req["params"] = params
        line = json.dumps(req, separators=(",", ":"), ensure_ascii=False).encode("utf-8") + b"\n"
        if len(line) > MAX_LINE:
            raise InvalidInputError(f"request is {len(line)} bytes; the daemon accepts at most {MAX_LINE}")
        resp = conn.request(rid, line, self.call_timeout)
        if "error" in resp:
            raise error_from_rpc(resp["error"])
        if "result" not in resp:
            raise ProtocolError("response has neither result nor error")
        return resp["result"]

    # -- reading ---------------------------------------------------------------------------------------
    def tree(self, app: str, *, menus: bool = True) -> Node:
        """The app's accessibility tree. ``menus=False`` closes menus on the daemon, so they are neither
        read nor sent."""
        with self._lock:
            node = Node.from_dict(self._dict(self.call("tree", {"app": app, "menus": menus})))
            self._read_since_reconnect.add(app)
            return node

    def apps(self) -> List[str]:
        """Running apps this session may touch."""
        r = self.call("apps")
        if not isinstance(r, list):
            raise ProtocolError("apps did not return a list")
        return [str(a) for a in r]

    def diagnostics(self) -> List[Check]:
        r = self.call("diagnostics")
        return [Check.from_dict(c) for c in r] if isinstance(r, list) else []

    def metrics(self) -> Metrics:
        return Metrics.from_dict(self._dict(self.call("metrics")))

    # -- leases ----------------------------------------------------------------------------------------
    def lease(self, app: str, ttl_ms: Optional[int] = None) -> int:
        """Take or renew the lease on ``app`` (the daemon clamps ``ttl_ms``). Returns the granted ttl in ms.
        Raises LockedError if another session holds it. ``act`` calls this for you."""
        with self._lock:
            params: Dict[str, Any] = {"app": app}
            ttl = ttl_ms if ttl_ms is not None else self.lease_ttl_ms
            if ttl is not None:
                params["ttl_ms"] = ttl
            r = self._dict(self.call("lease.acquire", params))
            granted = int(r.get("ttl_ms") or 0)
            self._leases[app] = (self._clock() + granted / 1000.0, granted)
            return granted

    def release(self, app: str) -> None:
        with self._lock:
            self._leases.pop(app, None)
            self.call("lease.release", {"app": app})

    def _ensure_lease(self, app: str) -> None:
        held = self._leases.get(app)
        if held is None:
            self.lease(app)
            return
        deadline, ttl_ms = held
        if self._clock() >= deadline - LEASE_RENEW_FRACTION * ttl_ms / 1000.0:
            self.lease(app, ttl_ms)

    def _touch_lease(self, app: str) -> None:
        # an action counts as activity, which extends the lease on the daemon by its ttl
        held = self._leases.get(app)
        if held is not None:
            self._leases[app] = (self._clock() + held[1] / 1000.0, held[1])

    # -- acting ----------------------------------------------------------------------------------------
    def act(self, app: str, action: Action) -> Outcome:
        """Run a raw wire action (``{"type": "click", "id": ...}``), taking or renewing the lease first and
        retaking it once if the daemon says it expired."""
        with self._lock:
            self._ensure_connected()
            self._guard_after_reconnect(app, action)
            self._ensure_lease(app)
            params = {"app": app, "action": action}
            try:
                r = self.call("act", params)
            except NoLeaseError:
                self._leases.pop(app, None)
                self._guard_after_reconnect(app, action)
                self.lease(app)
                r = self.call("act", params)
            self._touch_lease(app)
            return Outcome.from_dict(self._dict(r))

    def _guard_after_reconnect(self, app: str, action: Action) -> None:
        if self._reconnected and "id" in action and app not in self._read_since_reconnect:
            raise NotFoundError(
                f"the connection was re-made: read {app!r} again (tree) before acting on an element id, "
                "which may no longer mean what it did")

    def press(self, app: str, element_id: str) -> Outcome:
        """Click or press an element."""
        return self.act(app, {"type": "click", "id": element_id})

    def append_text(self, app: str, element_id: str, text: str) -> Outcome:
        return self.act(app, {"type": "append_text", "id": element_id, "text": text})

    def set_value(self, app: str, element_id: str, text: str) -> Outcome:
        return self.act(app, {"type": "set_value", "id": element_id, "text": text})

    def perform(self, app: str, element_id: str, verb: str) -> Outcome:
        """An accessibility verb: scroll_to_visible, focus, show_menu, increment, decrement, select:START:LEN."""
        return self.act(app, {"type": "perform", "id": element_id, "verb": verb})

    def type_text(self, app: str, text: str) -> Outcome:
        """Type at the caret of the app's focused control."""
        return self.act(app, {"type": "type_text", "text": text})

    def press_key(self, app: str, key: str) -> Outcome:
        """Press a key chord such as ``"cmd+s"`` or ``"return"``."""
        return self.act(app, {"type": "key", "key": key})

    def launch(self, app: str, activate: bool = False) -> Outcome:
        return self.act(app, {"type": "launch", "activate": activate})

    def activate(self, app: str) -> Outcome:
        return self.act(app, {"type": "activate"})

    # -- capabilities ----------------------------------------------------------------------------------
    def capability(self, request: Dict[str, Any]) -> Any:
        """The raw ``capability`` method: ``clipboard_read``, ``clipboard_write`` or ``screenshot``."""
        return self._dict(self.call("capability", request))

    def screenshot(self, app: str, max_side: Optional[int] = None) -> Image:
        """The app's main window as a PNG (policy applies to ``app``)."""
        req: Dict[str, Any] = {"type": "screenshot", "app": app}
        if max_side is not None:
            req["max_side"] = max_side
        r = self.capability(req)
        if r.get("type") != "image":
            raise ProtocolError(f"screenshot returned {r.get('type')!r}")
        return Image.from_dict(r)

    def clipboard_read(self) -> str:
        """Needs the daemon started with ``--clipboard read`` (or ``both``); otherwise PolicyBlockedError."""
        r = self.capability({"type": "clipboard_read"})
        if r.get("type") != "text":
            raise ProtocolError(f"clipboard_read returned {r.get('type')!r}")
        return str(r.get("text", ""))

    def clipboard_write(self, text: str) -> Done:
        r = self.capability({"type": "clipboard_write", "text": text})
        if r.get("type") != "done":
            raise ProtocolError(f"clipboard_write returned {r.get('type')!r}")
        return Done(str(r.get("summary", "")), bool(r.get("verified", False)))

    # -- events ----------------------------------------------------------------------------------------
    def subscribe(self, app: str, kinds: Optional[Iterable[Union[EventKind, str]]] = None) -> Subscription:
        """Stream ``app``'s change events (optionally only some kinds). No lease needed. The subscription
        does not survive a reconnect (its iterator ends); subscribe again."""
        with self._lock:
            params: Dict[str, Any] = {"app": app}
            if kinds is not None:
                params["kinds"] = [k.value if isinstance(k, EventKind) else str(k) for k in kinds]
            r = self._dict(self.call("subscribe", params))
            sub_id = r.get("subscription")
            if not isinstance(sub_id, str):
                raise ProtocolError("subscribe returned no subscription id")
            conn = self._ensure_connected()
            sub = Subscription(self, sub_id, conn, conn.register_subscription(sub_id))
            self._subs.append(sub)
            return sub

    def unsubscribe(self, subscription: Union[str, Subscription]) -> None:
        if isinstance(subscription, Subscription):
            subscription.close()
            return
        with self._lock:
            self.call("unsubscribe", {"subscription": subscription})

    def _unsubscribe_on(self, conn: _Connection, sub_id: str) -> None:
        with self._lock:
            if self._conn is conn and not conn.closed.is_set():
                try:
                    self._rpc(conn, "unsubscribe", {"subscription": sub_id})
                except DeskhandError as e:
                    if not isinstance(e, (NotFoundError, UnavailableError)):
                        raise

    def _forget(self, sub: Subscription) -> None:
        with self._lock:
            if sub in self._subs:
                self._subs.remove(sub)

    @staticmethod
    def _dict(v: Any) -> Dict[str, Any]:
        if not isinstance(v, dict):
            raise ProtocolError(f"expected an object, got {type(v).__name__}")
        return v


def connect(path: Optional[str] = None, **kw: Any) -> Client:
    """Shorthand for :meth:`Client.connect`. Use as ``with deskhand.connect() as dh:``."""
    return Client.connect(path, **kw)
