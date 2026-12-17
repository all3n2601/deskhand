"""An in-process fake of the daemon's wire protocol: a unix socket server that speaks newline-delimited
JSON-RPC 2.0, records every request, and lets a test script the replies."""
from __future__ import annotations

import json
import os
import shutil
import socket
import tempfile
import threading
import time
from typing import Any, Callable, Dict, List, Optional, Tuple

PROTOCOL = "0.12.0"


class Rpc(Exception):
    """Raise from a handler to reply with a JSON-RPC error."""

    def __init__(self, code: int = -32000, message: str = "boom", data: Optional[Dict[str, Any]] = None) -> None:
        super().__init__(message)
        self.code, self.message, self.data = code, message, data


def app_error(code: str, message: str = "") -> Rpc:
    return Rpc(-32000, message or code, {"code": code})


class Raw:
    """Return from a handler to write these bytes chunks verbatim instead of a normal reply."""

    def __init__(self, chunks_for: Callable[[int], List[bytes]]) -> None:
        self.chunks_for = chunks_for


class Hang:
    """Return from a handler to never reply."""


class MockConn:
    def __init__(self, daemon: "MockDaemon", sock: socket.socket, index: int) -> None:
        self.daemon, self.sock, self.index = daemon, sock, index
        self.session: Optional[str] = None
        self.lines: List[bytes] = []
        self._send_lock = threading.Lock()

    def send_raw(self, data: bytes) -> None:
        with self._send_lock:
            try:
                self.sock.sendall(data)
            except OSError:
                pass

    def send_event(self, subscription: str, event: Dict[str, Any]) -> None:
        self.send_raw(json.dumps({"jsonrpc": "2.0", "method": "event", "params": {"subscription": subscription, "event": event}}).encode() + b"\n")

    def drop(self) -> None:
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.sock.close()


Handler = Callable[[str, Any, MockConn], Any]


class MockDaemon:
    def __init__(self, server_version: str = PROTOCOL) -> None:
        self.dir = tempfile.mkdtemp(prefix="dh", dir="/tmp")
        self.path = os.path.join(self.dir, "s.sock")
        self.server_version = server_version
        self.requests: List[Tuple[int, Dict[str, Any]]] = []
        self.conns: List[MockConn] = []
        self.handlers: Dict[str, Handler] = {}
        self.cv = threading.Condition()
        self._sessions = 0
        self._subs = 0
        self._listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._listener.bind(self.path)
        self._listener.listen(8)
        self._stop = False
        threading.Thread(target=self._accept, daemon=True).start()

    # -- scripting -------------------------------------------------------------------------------------
    def on(self, method: str, handler: Handler) -> None:
        self.handlers[method] = handler

    def methods(self, conn: Optional[int] = None) -> List[str]:
        return [r["method"] for i, r in list(self.requests) if conn is None or i == conn]

    def params(self, method: str, nth: int = 0) -> Any:
        return [r.get("params") for _, r in list(self.requests) if r["method"] == method][nth]

    def count(self, method: str) -> int:
        return self.methods().count(method)

    def wait_for(self, pred: Callable[[], bool], timeout: float = 3.0) -> bool:
        end = time.time() + timeout
        while time.time() < end:
            if pred():
                return True
            time.sleep(0.005)
        return False

    # -- default behaviour -----------------------------------------------------------------------------
    def _default(self, method: str, params: Any, conn: MockConn) -> Any:
        if method == "hello":
            return {"protocol_version": self.server_version, "server": "deskhand", "version": "test"}
        if method == "session.open":
            self._sessions += 1
            conn.session = f"s{self._sessions}"
            return {"session": conn.session}
        if method == "lease.acquire":
            return {"ttl_ms": (params or {}).get("ttl_ms") or 30000}
        if method in ("lease.release", "unsubscribe"):
            return {}
        if method == "subscribe":
            self._subs += 1
            return {"subscription": f"sub-{self._subs}"}
        if method == "apps":
            return ["TextEdit"]
        if method == "act":
            return {"summary": "ok", "verified": True}
        raise Rpc(-32601, f"unknown method {method}")

    # -- plumbing --------------------------------------------------------------------------------------
    def _accept(self) -> None:
        while not self._stop:
            try:
                s, _ = self._listener.accept()
            except OSError:
                return
            with self.cv:
                c = MockConn(self, s, len(self.conns))
                self.conns.append(c)
                self.cv.notify_all()
            threading.Thread(target=self._serve, args=(c,), daemon=True).start()

    def _serve(self, c: MockConn) -> None:
        buf = b""
        try:
            while True:
                chunk = c.sock.recv(65536)
                if not chunk:
                    return
                buf += chunk
                while b"\n" in buf:
                    line, buf = buf.split(b"\n", 1)
                    if line.strip():
                        c.lines.append(line)
                        self._handle(c, line)
        except OSError:
            return

    def _handle(self, c: MockConn, line: bytes) -> None:
        req = json.loads(line)
        self.requests.append((c.index, req))
        with self.cv:
            self.cv.notify_all()
        rid, method, params = req.get("id"), req["method"], req.get("params")
        try:
            handler = self.handlers.get(method, self._default)
            result = handler(method, params, c) if handler is not self._default else self._default(method, params, c)
        except Rpc as e:
            err: Dict[str, Any] = {"code": e.code, "message": e.message}
            if e.data is not None:
                err["data"] = e.data
            c.send_raw(json.dumps({"jsonrpc": "2.0", "id": rid, "error": err}).encode() + b"\n")
            return
        if isinstance(result, Hang):
            return
        if isinstance(result, Raw):
            for chunk in result.chunks_for(rid):
                c.send_raw(chunk)
                time.sleep(0.002)
            return
        if rid is None:
            return
        c.send_raw(json.dumps({"jsonrpc": "2.0", "id": rid, "result": result}, ensure_ascii=False).encode() + b"\n")

    def close(self) -> None:
        self._stop = True
        try:
            self._listener.close()
        except OSError:
            pass
        for c in list(self.conns):
            c.drop()
        shutil.rmtree(self.dir, ignore_errors=True)
