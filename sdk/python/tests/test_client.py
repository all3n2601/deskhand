"""Unit tests against an in-process mock daemon. No real daemon, no real apps."""
import os
import json
import shutil
import socket
import stat
import tempfile
import time
import unittest
from unittest import mock

import deskhand
from deskhand import (
    CallTimeoutError, Client, ErrorCode, EventKind, InvalidInputError, LockedError, NoLeaseError, NotFoundError,
    PolicyBlockedError, ProtocolError, ProtocolVersionError, UnavailableError,
)
from tests.mockdaemon import Hang, MockDaemon, Raw, Rpc, app_error


def make(daemon, **kw):
    kw.setdefault("call_timeout", 3.0)
    c = Client(daemon.path, **kw)
    c.open()
    return c


class Base(unittest.TestCase):
    def setUp(self):
        self.d = MockDaemon()
        self.addCleanup(self.d.close)

    def client(self, **kw):
        c = make(self.d, **kw)
        self.addCleanup(c.close)
        return c


class Framing(Base):
    def test_requests_are_single_lines_with_increasing_ids(self):
        c = self.client()
        c.apps()
        c.apps()
        for line in self.d.conns[0].lines:
            self.assertNotIn(b"\n", line)
            self.assertEqual(json.loads(line)["jsonrpc"], "2.0")
        ids = [r["id"] for _, r in self.d.requests]
        self.assertEqual(ids, sorted(set(ids)))
        self.assertEqual(self.d.methods(), ["hello", "session.open", "apps", "apps"])

    def test_response_split_across_many_tiny_chunks(self):
        c = self.client()
        body = lambda rid: json.dumps({"jsonrpc": "2.0", "id": rid, "result": ["Ünïcode ✓", "B"]}, ensure_ascii=False).encode() + b"\n"
        self.d.on("apps", lambda m, p, conn: Raw(lambda rid: [body(rid)[i:i + 3] for i in range(0, len(body(rid)), 3)]))
        self.assertEqual(c.apps(), ["Ünïcode ✓", "B"])

    def test_two_messages_in_one_chunk_and_event_before_response(self):
        c = self.client()
        sub = c.subscribe("TextEdit")
        ev = {"jsonrpc": "2.0", "method": "event", "params": {"subscription": sub.id, "event": {"app": "TextEdit", "kind": "value_changed", "value": "hi"}}}

        def both(rid):
            return [json.dumps(ev).encode() + b"\n" + json.dumps({"jsonrpc": "2.0", "id": rid, "result": ["TextEdit"]}).encode() + b"\n"]

        self.d.on("apps", lambda m, p, conn: Raw(both))
        self.assertEqual(c.apps(), ["TextEdit"])
        got = sub.next_event(2)
        self.assertEqual(got.value, "hi")

    def test_large_response_and_junk_lines_are_tolerated(self):
        c = self.client()
        big = ["x" * 1000] * 500  # about 500 KB

        def reply(rid):
            payload = json.dumps({"jsonrpc": "2.0", "id": rid, "result": big}).encode() + b"\n"
            return [b"\n", b"this is not json\n", b'{"id": 999, "result": 1}\n', b"[1,2]\n", payload]

        self.d.on("apps", lambda m, p, conn: Raw(reply))
        self.assertEqual(len(c.apps()), 500)

    def test_a_request_over_the_daemon_limit_is_refused_locally(self):
        c = self.client()
        with self.assertRaises(InvalidInputError):
            c.set_value("TextEdit", "0.1", "x" * (deskhand.MAX_LINE + 1))
        self.assertEqual(self.d.count("act"), 0)

    def test_non_ascii_text_goes_out_as_one_utf8_line(self):
        c = self.client()
        c.append_text("TextEdit", "0.1", "naïve\nline ✓")
        act = json.loads(self.d.conns[0].lines[-1])
        self.assertEqual(act["params"]["action"]["text"], "naïve\nline ✓")


class Handshake(Base):
    def test_hello_then_session_with_default_policy(self):
        c = self.client(name="agent-1")
        self.assertEqual(self.d.methods(), ["hello", "session.open"])
        self.assertEqual(self.d.params("hello"), {"protocol_version": deskhand.PROTOCOL_VERSION})
        self.assertEqual(self.d.params("session.open"), {"name": "agent-1", "deny": []})
        self.assertEqual(c.session, "s1")
        self.assertEqual(c.server.protocol_version, "0.12.0")

    def test_allow_and_deny_are_sent_as_given(self):
        self.client(name="n", allow=["Notes", "TextEdit"], deny=["Mail"])
        self.assertEqual(self.d.params("session.open"), {"name": "n", "allow": ["Notes", "TextEdit"], "deny": ["Mail"]})

    def test_empty_allow_list_is_not_dropped(self):
        # allow=[] means "nothing", which is different from "no allow list"
        self.client(allow=[])
        self.assertEqual(self.d.params("session.open")["allow"], [])

    def test_other_major_version_is_refused_and_no_session_is_opened(self):
        d = MockDaemon(server_version="1.0.0")
        self.addCleanup(d.close)
        with self.assertRaises(ProtocolVersionError):
            make(d)
        self.assertEqual(d.methods(), ["hello"])

    def test_newer_minor_version_is_fine(self):
        d = MockDaemon(server_version="0.99.0")
        self.addCleanup(d.close)
        c = make(d)
        self.addCleanup(c.close)
        self.assertEqual(c.server.protocol_version, "0.99.0")

    def test_daemon_that_rejects_hello_gives_supported_versions(self):
        self.d.on("hello", lambda m, p, c: (_ for _ in ()).throw(Rpc(-32000, "unsupported protocol", {"code": "unsupported", "supported": ["1.2.0"]})))
        with self.assertRaises(ProtocolVersionError) as cm:
            make(self.d)
        self.assertEqual(cm.exception.supported, ["1.2.0"])

    def test_no_daemon_is_unavailable(self):
        with self.assertRaises(UnavailableError):
            Client("/tmp/definitely-not-a-deskhand.sock").open()

    def test_default_socket_path_follows_the_env(self):
        import os
        old = os.environ.get("DESKHAND_SOCKET")
        os.environ["DESKHAND_SOCKET"] = "/x/y.sock"
        try:
            self.assertEqual(deskhand.default_socket_path(), "/x/y.sock")
        finally:
            if old is None:
                del os.environ["DESKHAND_SOCKET"]
            else:
                os.environ["DESKHAND_SOCKET"] = old


def _private_scratch(test):
    d = tempfile.mkdtemp(prefix="dhsdk")
    os.chmod(d, 0o700)
    test.addCleanup(shutil.rmtree, d, True)
    return d


def _dir(parent, name, mode):
    d = os.path.join(parent, name)
    os.mkdir(d)
    os.chmod(d, mode)
    return d


@unittest.skipIf(os.name == "nt", "the per-user directory rule is for platforms with uids")
class DefaultSocketDirectory(unittest.TestCase):
    """The same resolution as the daemon: XDG_RUNTIME_DIR, else (macOS) a private TMPDIR, else <tmp>/deskhand-<uid>."""

    def setUp(self):
        from deskhand import client
        self.rd = client._runtime_dir
        self.base = _private_scratch(self)
        self.uid = os.getuid()

    def test_xdg_runtime_dir_wins_and_is_used_as_given(self):
        self.assertEqual(self.rd({"XDG_RUNTIME_DIR": "/run/user/7"}, "linux", "/tmp", self.uid), "/run/user/7")
        self.assertEqual(self.rd({"XDG_RUNTIME_DIR": "/run/user/7", "TMPDIR": self.base}, "darwin", "/tmp", self.uid), "/run/user/7")

    def test_without_xdg_linux_gets_a_per_user_directory_never_the_bare_temp_dir(self):
        want = os.path.join("/tmp", f"deskhand-{self.uid}")
        self.assertEqual(self.rd({}, "linux", "/tmp", self.uid), want)
        self.assertEqual(self.rd({"XDG_RUNTIME_DIR": ""}, "linux", "/tmp", self.uid), want)
        # TMPDIR does not change the choice off macOS, even when it is private
        self.assertEqual(self.rd({"TMPDIR": self.base}, "linux", "/tmp", self.uid), want)

    def test_macos_keeps_a_user_private_tmpdir(self):
        # the usual shape: a real directory of ours, 0700, with the trailing slash $TMPDIR carries
        t = _dir(self.base, "T", 0o700)
        # the slash is only spelling: the directory comes back without it, and is accepted
        self.assertEqual(self.rd({"TMPDIR": t + "/"}, "darwin", t, self.uid), t)
        self.assertEqual(self.rd({"TMPDIR": t}, "darwin", t, self.uid), t)

    def test_macos_redirects_a_shared_or_unusable_tmpdir_to_the_per_user_directory(self):
        private = _dir(self.base, "T", 0o700)
        link = os.path.join(self.base, "link")
        os.symlink(private, link)
        for bad in (_dir(self.base, "shared", 0o1777), _dir(self.base, "open", 0o755), _dir(self.base, "setgid", 0o2700),
                    link, os.path.join(self.base, "missing"), ""):
            if bad and os.path.isdir(bad) and not os.path.islink(bad) and stat.S_IMODE(os.lstat(bad).st_mode) == 0o700:
                continue  # a chmod the platform did not honour left a private directory: nothing to redirect
            got = self.rd({"TMPDIR": bad}, "darwin", "/tmp", self.uid)
            self.assertEqual(got, os.path.join("/tmp", f"deskhand-{self.uid}"), bad)
        self.assertEqual(self.rd({}, "darwin", "/tmp", self.uid), os.path.join("/tmp", f"deskhand-{self.uid}"))

    def test_windows_uses_the_temp_dir(self):
        self.assertEqual(self.rd({}, "win32", "C:\\Temp", None), "C:\\Temp")

    def test_default_socket_path_is_that_directory_plus_the_name(self):
        env = {"XDG_RUNTIME_DIR": "/run/user/9"}
        with mock.patch.dict(os.environ, env, clear=True):
            self.assertEqual(deskhand.default_socket_path(), "/run/user/9/deskhand.sock")
        with mock.patch.dict(os.environ, {"DESKHAND_SOCKET": "/x/y.sock", **env}, clear=True):
            self.assertEqual(deskhand.default_socket_path(), "/x/y.sock")


@unittest.skipIf(os.name == "nt", "owner and symlink checks are for platforms with uids")
class ConnectChecks(unittest.TestCase):
    """The client looks at what it is about to connect to (lstat) and at the default directory it sits in."""

    def setUp(self):
        self.base = _private_scratch(self)
        self.listeners = []
        self.addCleanup(lambda: [l.close() for l in self.listeners])

    def listen(self, path):
        l = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        l.bind(path)
        l.listen(8)
        self.listeners.append(l)
        return path

    def refused(self, path, *needles):
        with self.assertRaises(UnavailableError) as cm:
            Client(path).open()
        for n in needles:
            self.assertIn(n, str(cm.exception))

    def test_a_symlink_to_a_live_socket_is_refused(self):
        real = self.listen(os.path.join(self.base, "real.sock"))
        link = os.path.join(self.base, "link.sock")
        os.symlink(real, link)
        self.refused(link, "symbolic link")

    def test_a_dangling_symlink_a_regular_file_and_a_directory_are_refused(self):
        dangling = os.path.join(self.base, "dangling.sock")
        os.symlink(os.path.join(self.base, "nowhere"), dangling)
        self.refused(dangling, "symbolic link")
        f = os.path.join(self.base, "file.sock")
        with open(f, "w") as fh:
            fh.write("x")
        self.refused(f, "not a socket")
        self.refused(self.base, "not a socket")

    def test_a_socket_owned_by_someone_else_is_refused(self):
        real = self.listen(os.path.join(self.base, "real.sock"))
        from deskhand import client
        with mock.patch.object(client, "_getuid", return_value=os.getuid() + 1):
            self.refused(real, "owned by another user")

    def test_a_missing_socket_is_just_unavailable(self):
        self.refused(os.path.join(self.base, "absent.sock"), "cannot connect")

    def test_the_per_user_fallback_directory_must_be_private(self):
        uid = os.getuid()
        fb = _dir(self.base, f"deskhand-{uid}", 0o755)
        sock = self.listen(os.path.join(fb, "deskhand.sock"))
        from deskhand import client
        with mock.patch.object(client, "_tmp_dir", return_value=self.base):
            self.refused(sock, "mode 755", "not 0700", "chmod 700")
            # the per-user directory is not $XDG_RUNTIME_DIR: the message must not say it is
            with self.assertRaises(UnavailableError) as cm:
                Client(sock).open()
            self.assertNotIn("XDG_RUNTIME_DIR", str(cm.exception))
            os.chmod(fb, 0o700)
            # (the mock-less listener never answers hello; getting past the checks is the point)
            with self.assertRaises(Exception) as cm:
                Client(sock, connect_timeout=0.2, call_timeout=0.2).open()
            self.assertNotIn("refusing", str(cm.exception))

    def test_a_bad_xdg_runtime_dir_fails_closed_and_aliases_do_not_bypass_it(self):
        bad = _dir(self.base, "xdg", 0o1777)
        sock = self.listen(os.path.join(bad, "deskhand.sock"))
        os.mkdir(os.path.join(bad, "sub"))
        alias = os.path.join(self.base, "alias")
        os.symlink(bad, alias)
        with mock.patch.dict(os.environ, {"XDG_RUNTIME_DIR": bad}):
            self.refused(sock, "mode 1777")
            # `dir/sub/..` and a symlink to the directory are the same directory
            self.refused(os.path.join(bad, "sub", "..", "deskhand.sock"), "XDG_RUNTIME_DIR")
            self.refused(os.path.join(alias, "deskhand.sock"), "mode 1777")
        # a symlink at XDG_RUNTIME_DIR itself is refused even when it leads to a private directory
        real = _dir(self.base, "xdgreal", 0o700)
        link = os.path.join(self.base, "xdglink")
        os.symlink(real, link)
        sock2 = self.listen(os.path.join(real, "deskhand.sock"))
        with mock.patch.dict(os.environ, {"XDG_RUNTIME_DIR": link}):
            self.refused(os.path.join(link, "deskhand.sock"), "symbolic link")


@unittest.skipIf(os.name == "nt", "symlink and uid rules are for platforms with uids")
class TrailingSlashCannotHideASymlink(unittest.TestCase):
    """POSIX ``lstat("link/")`` and ``lstat("link/.")`` follow the link, so a check on the raw spelling sees the
    private directory it points at. The path is cleaned before it is looked at, and connected to as cleaned."""

    def setUp(self):
        from deskhand import client
        self.client = client
        self.base = _private_scratch(self)
        self.real = _dir(self.base, "real", 0o700)
        self.link = os.path.join(self.base, "link")
        os.symlink(self.real, self.link)
        self.listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.listener.bind(os.path.join(self.real, "deskhand.sock"))
        self.listener.listen(8)
        self.addCleanup(self.listener.close)

    def test_clean_drops_trailing_slash_dot_and_repeats_but_keeps_dotdot_and_root(self):
        c = self.client._clean
        for raw, want in [
            ("link/", "link"), ("link/.", "link"), ("link//", "link"), ("link/./", "link"), ("a//b/", "a/b"),
            ("/", "/"), ("//", "/"), ("/.", "/"), ("/a/b/.", "/a/b"), ("./", "."), (".", "."), ("./link/", "link"),
            ("a/..", "a/.."), ("a/../", "a/.."), ("", ""),
        ]:
            self.assertEqual(c(raw), want, raw)

    def test_dir_problem_sees_the_link_through_every_spelling(self):
        for tail in ("", "/", "/.", "//", "/./"):
            self.assertIn("symbolic link", self.client._dir_problem(self.link + tail) or "", repr(tail))
            self.assertFalse(self.client._is_private_dir(self.link + tail), repr(tail))
        # and a real private directory is fine in every spelling (the usual macOS $TMPDIR ends in a slash)
        for tail in ("", "/", "/.", "//"):
            self.assertIsNone(self.client._dir_problem(self.real + tail), repr(tail))
            self.assertTrue(self.client._is_private_dir(self.real + tail), repr(tail))

    def test_xdg_runtime_dir_through_a_trailing_slash_is_refused_on_connect(self):
        for tail in ("", "/", "/.", "//", "/./"):
            with mock.patch.dict(os.environ, {"XDG_RUNTIME_DIR": self.link + tail}, clear=True):
                sock = deskhand.default_socket_path()
                self.assertEqual(sock, os.path.join(self.link, "deskhand.sock"), repr(tail))
                for path in (sock, os.path.join(self.link + tail, "deskhand.sock")):
                    with self.assertRaises(UnavailableError) as cm:
                        Client(path).open()
                    self.assertIn("symbolic link", str(cm.exception), repr(tail))
                    self.assertIn("XDG_RUNTIME_DIR", str(cm.exception), repr(tail))

    def test_a_real_xdg_runtime_dir_with_a_trailing_slash_gets_past_the_checks(self):
        for tail in ("/", "/.", "//"):
            with mock.patch.dict(os.environ, {"XDG_RUNTIME_DIR": self.real + tail}, clear=True):
                sock = deskhand.default_socket_path()
                self.assertEqual(sock, os.path.join(self.real, "deskhand.sock"))
                # (the bare listener never answers hello: getting past the checks is the point)
                with self.assertRaises(Exception) as cm:
                    Client(sock, connect_timeout=0.2, call_timeout=0.2).open()
                self.assertNotIn("refusing", str(cm.exception), repr(tail))

    def test_macos_tmpdir_with_a_trailing_slash_on_a_link_is_not_private(self):
        for tail in ("/", "/.", "//"):
            got = self.client._runtime_dir({"TMPDIR": self.link + tail}, "darwin", self.base, os.getuid())
            self.assertEqual(got, os.path.join(self.base, f"deskhand-{os.getuid()}"), repr(tail))

    def test_the_temp_dir_is_tmpdir_as_given_even_when_it_is_missing(self):
        missing = os.path.join(self.base, "nope")
        with mock.patch.dict(os.environ, {"TMPDIR": missing}, clear=True):
            self.assertEqual(self.client._tmp_dir(), missing)
            self.assertEqual(deskhand.default_socket_path(), os.path.join(missing, f"deskhand-{os.getuid()}", "deskhand.sock"))
        with mock.patch.dict(os.environ, {}, clear=True):
            self.assertEqual(self.client._tmp_dir(), "/tmp")
        with mock.patch.dict(os.environ, {"TMPDIR": ""}, clear=True):
            self.assertEqual(self.client._tmp_dir(), "/tmp")


def raiser(e):
    def h(m, p, c):
        raise e
    return h


class Errors(Base):
    def test_every_code_maps_to_its_class_and_keeps_the_message(self):
        c = self.client()
        classes = {
            "policy_blocked": deskhand.PolicyBlockedError, "permission_denied": deskhand.PermissionDeniedError,
            "foreground_required": deskhand.ForegroundRequiredError, "not_found": deskhand.NotFoundError,
            "unsupported": deskhand.UnsupportedError, "verify_failed": deskhand.VerifyFailedError,
            "invalid_input": deskhand.InvalidInputError, "unavailable": deskhand.UnavailableError,
            "locked": deskhand.LockedError, "no_lease": deskhand.NoLeaseError, "no_session": deskhand.NoSessionError,
            "timeout": deskhand.CallTimeoutError, "user_active": deskhand.UserActiveError,
            "conflict": deskhand.ConflictError, "stopped": deskhand.StoppedError,
            "risky_blocked": deskhand.RiskyBlockedError, "rate_limited": deskhand.RateLimitedError,
        }
        self.assertEqual(set(classes), {e.value for e in ErrorCode})
        for code, cls in classes.items():
            self.d.on("apps", raiser(app_error(code, f"msg for {code}")))
            with self.assertRaises(cls) as cm:
                c.apps()
            e = cm.exception
            self.assertIsInstance(e, deskhand.DeskhandError)
            self.assertEqual(e.code, ErrorCode(code))
            self.assertEqual(e.code_name, code)
            self.assertEqual(e.message, f"msg for {code}")
            self.assertEqual(e.rpc_code, -32000)
            self.assertEqual(e.data["code"], code)

    def test_unknown_code_and_plain_json_rpc_errors(self):
        c = self.client()
        self.d.on("apps", raiser(Rpc(-32000, "new thing", {"code": "from_the_future"})))
        with self.assertRaises(ProtocolError) as cm:
            c.apps()
        self.assertIsNone(cm.exception.code)
        self.assertEqual(cm.exception.code_name, "from_the_future")
        self.d.on("apps", raiser(Rpc(-32601, "unknown method apps")))
        with self.assertRaises(ProtocolError) as cm:
            c.apps()
        self.assertEqual(cm.exception.rpc_code, -32601)
        self.d.on("apps", raiser(Rpc(-32602, "invalid params: x")))
        with self.assertRaises(InvalidInputError):
            c.apps()

    def test_session_policy_error_from_the_daemon_is_typed(self):
        c = self.client(allow=["Notes"])
        self.d.on("tree", raiser(app_error("policy_blocked")))
        with self.assertRaises(PolicyBlockedError):
            c.tree("TextEdit")

    def test_call_timeout_raises_and_the_client_stays_usable(self):
        c = self.client(call_timeout=0.2)
        self.d.on("apps", lambda m, p, conn: Hang())
        with self.assertRaises(CallTimeoutError):
            c.apps()
        self.d.on("apps", lambda m, p, conn: ["TextEdit"])
        self.assertEqual(c.apps(), ["TextEdit"])


class Leases(Base):
    def setUp(self):
        super().setUp()
        self.t = [1000.0]

    def client(self, **kw):
        return super().client(clock=lambda: self.t[0], **kw)

    def test_first_act_takes_the_lease_and_later_acts_reuse_it(self):
        c = self.client()
        c.press("TextEdit", "0.0")
        c.press("TextEdit", "0.0")
        self.assertEqual(self.d.methods()[2:], ["lease.acquire", "act", "act"])
        self.assertEqual(self.d.params("lease.acquire"), {"app": "TextEdit"})

    def test_lease_ttl_option_is_sent(self):
        c = self.client(lease_ttl_ms=60000)
        c.press("TextEdit", "0.0")
        self.assertEqual(self.d.params("lease.acquire"), {"app": "TextEdit", "ttl_ms": 60000})
        c.lease("Notes", 5000)
        self.assertEqual(self.d.params("lease.acquire", 1), {"app": "Notes", "ttl_ms": 5000})

    def test_lease_is_renewed_before_it_runs_out(self):
        c = self.client()
        c.press("TextEdit", "0.0")  # 30 s lease granted at t=1000
        self.t[0] += 20.0  # 10 s left of 30: still over a quarter, no renewal
        c.press("TextEdit", "0.0")
        self.assertEqual(self.d.count("lease.acquire"), 1)
        self.t[0] += 23.0  # the second act renewed on the daemon; 7 s left of 30 is under a quarter
        c.press("TextEdit", "0.0")
        self.assertEqual(self.d.count("lease.acquire"), 2)
        self.assertEqual(self.d.methods()[-2:], ["lease.acquire", "act"], "renewal comes before the action")

    def test_renewal_uses_the_granted_ttl_not_the_requested_one(self):
        self.d.on("lease.acquire", lambda m, p, c: {"ttl_ms": 4000})  # daemon clamps to 4 s
        c = self.client(lease_ttl_ms=600000)
        c.press("TextEdit", "0.0")
        self.t[0] += 3.5
        c.press("TextEdit", "0.0")
        self.assertEqual(self.d.count("lease.acquire"), 2)

    def test_expired_lease_is_retaken_once_after_no_lease(self):
        c = self.client()
        c.press("TextEdit", "0.0")
        calls = {"n": 0}

        def act(m, p, conn):
            calls["n"] += 1
            if calls["n"] == 1:
                raise app_error("no_lease")
            return {"summary": "ok", "verified": True}

        self.d.on("act", act)
        out = c.press("TextEdit", "0.0")
        self.assertTrue(out.verified)
        self.assertEqual(self.d.methods()[-3:], ["act", "lease.acquire", "act"])

    def test_no_lease_twice_is_raised_not_looped(self):
        c = self.client()
        self.d.on("act", raiser(app_error("no_lease")))
        with self.assertRaises(NoLeaseError):
            c.press("TextEdit", "0.0")
        self.assertEqual(self.d.count("act"), 2)
        self.assertEqual(self.d.count("lease.acquire"), 2)

    def test_locked_is_raised_and_nothing_is_acted(self):
        c = self.client()
        self.d.on("lease.acquire", raiser(app_error("locked")))
        with self.assertRaises(LockedError):
            c.press("TextEdit", "0.0")
        self.assertEqual(self.d.count("act"), 0)

    def test_release_forgets_the_lease(self):
        c = self.client()
        c.press("TextEdit", "0.0")
        c.release("TextEdit")
        c.press("TextEdit", "0.0")
        self.assertEqual(self.d.count("lease.release"), 1)
        self.assertEqual(self.d.count("lease.acquire"), 2)

    def test_action_helpers_put_the_right_action_on_the_wire(self):
        c = self.client()
        c.press("A", "1")
        c.append_text("A", "1", "t")
        c.set_value("A", "1", "v")
        c.perform("A", "1", "select:1:2")
        c.type_text("A", "typed")
        c.press_key("A", "cmd+s")
        c.launch("A", activate=True)
        c.activate("A")
        got = [p["action"] for p in [r.get("params") for _, r in self.d.requests if r["method"] == "act"]]
        self.assertEqual(got, [
            {"type": "click", "id": "1"}, {"type": "append_text", "id": "1", "text": "t"},
            {"type": "set_value", "id": "1", "text": "v"}, {"type": "perform", "id": "1", "verb": "select:1:2"},
            {"type": "type_text", "text": "typed"}, {"type": "key", "key": "cmd+s"},
            {"type": "launch", "activate": True}, {"type": "activate"},
        ])


class Reconnect(Base):
    def test_dropped_connection_gives_new_session_and_requires_a_new_read_before_ids(self):
        c = self.client()
        c.press("TextEdit", "0.0")
        self.d.on("tree", lambda m, p, conn: {"id": "", "role": "AXApplication"})
        self.d.conns[0].drop()
        self.d.wait_for(lambda: c._conn.closed.is_set())
        with self.assertRaises(NotFoundError):
            c.press("TextEdit", "0.0")  # an id from before the break must not be used blindly
        self.assertEqual(self.d.count("act"), 1)
        c.tree("TextEdit")
        c.press("TextEdit", "0.0")
        self.assertEqual(self.d.methods(conn=1), ["hello", "session.open", "tree", "lease.acquire", "act"])
        self.assertEqual(c.session, "s2")

    def test_actions_without_an_id_are_fine_right_after_a_reconnect(self):
        c = self.client()
        self.d.conns[0].drop()
        self.d.wait_for(lambda: c._conn.closed.is_set())
        c.type_text("TextEdit", "hi")
        self.assertEqual(self.d.methods(conn=1)[-1], "act")

    def test_reconnect_reuses_name_and_policy(self):
        c = self.client(name="nm", allow=["TextEdit"], deny=["Mail"])
        self.d.conns[0].drop()
        self.d.wait_for(lambda: c._conn.closed.is_set())
        c.apps()
        reopened = [r["params"] for i, r in self.d.requests if r["method"] == "session.open"]
        self.assertEqual(reopened[0], reopened[1])

    def test_no_reconnect_when_disabled(self):
        c = self.client(auto_reconnect=False)
        self.d.conns[0].drop()
        self.d.wait_for(lambda: c._conn.closed.is_set())
        with self.assertRaises(UnavailableError):
            c.apps()
        self.assertEqual(len(self.d.conns), 1)

    def test_connection_lost_while_waiting_is_unavailable_and_not_resent(self):
        c = self.client()
        self.d.on("act", lambda m, p, conn: (conn.drop(), Hang())[1])
        with self.assertRaises(UnavailableError):
            c.type_text("TextEdit", "once")
        self.assertEqual(self.d.count("act"), 1, "an unanswered action must not be repeated")
        self.d.handlers.pop("act")
        c.type_text("TextEdit", "again")  # but the next call opens a fresh connection
        self.assertEqual(len(self.d.conns), 2)

    def test_closed_client_is_unavailable(self):
        c = self.client()
        c.close()
        with self.assertRaises(UnavailableError):
            c.apps()


class Events(Base):
    EV = {"app": "TextEdit", "kind": "value_changed", "id": "0.1", "role": "AXTextArea", "value": "hi"}

    def test_subscribe_params_and_iteration(self):
        c = self.client()
        sub = c.subscribe("TextEdit", kinds=[EventKind.VALUE_CHANGED, "title_changed"])
        self.assertEqual(self.d.params("subscribe"), {"app": "TextEdit", "kinds": ["value_changed", "title_changed"]})
        conn = self.d.conns[0]
        for i in range(3):
            conn.send_event(sub.id, dict(self.EV, value=str(i)))
        got = []
        for ev in sub:
            got.append(ev)
            if len(got) == 3:
                sub.close()
        self.assertEqual([e.value for e in got], ["0", "1", "2"])
        self.assertEqual(got[0].kind, EventKind.VALUE_CHANGED)
        self.assertEqual(got[0].subscription, sub.id)
        self.assertEqual(self.d.params("unsubscribe"), {"subscription": sub.id})

    def test_no_kinds_means_none_on_the_wire(self):
        c = self.client()
        c.subscribe("TextEdit")
        self.assertEqual(self.d.params("subscribe"), {"app": "TextEdit"})

    def test_events_are_routed_by_subscription(self):
        c = self.client()
        a, b = c.subscribe("TextEdit"), c.subscribe("TextEdit")
        self.d.conns[0].send_event(b.id, dict(self.EV, value="for b"))
        self.d.conns[0].send_event(a.id, dict(self.EV, value="for a"))
        self.assertEqual(a.next_event(2).value, "for a")
        self.assertEqual(b.next_event(2).value, "for b")
        self.assertIsNone(a.next_event(0.05))

    def test_event_that_beats_the_subscribe_reply_is_not_lost(self):
        c = self.client()

        def subscribe(m, p, conn):
            ev = {"jsonrpc": "2.0", "method": "event", "params": {"subscription": "sub-77", "event": dict(self.EV, value="early")}}
            return Raw(lambda rid: [json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"subscription": "sub-77"}}).encode() + b"\n",
                                    json.dumps(ev).encode() + b"\n"])

        self.d.on("subscribe", subscribe)
        sub = c.subscribe("TextEdit")
        self.assertEqual(sub.next_event(2).value, "early")

    def test_overflow_marker_reaches_every_subscription(self):
        c = self.client()
        a, b = c.subscribe("TextEdit"), c.subscribe("TextEdit")
        self.d.conns[0].send_event("", {"app": "", "kind": "overflow", "dropped": 7})
        for s in (a, b):
            ev = s.next_event(2)
            self.assertEqual(ev.kind, EventKind.OVERFLOW)
            self.assertEqual(ev.dropped, 7)

    def test_unknown_kind_survives_as_a_string(self):
        c = self.client()
        sub = c.subscribe("TextEdit")
        self.d.conns[0].send_event(sub.id, {"app": "TextEdit", "kind": "scroll_changed"})
        self.assertEqual(sub.next_event(2).kind, "scroll_changed")

    def test_losing_the_connection_ends_iteration(self):
        c = self.client()
        sub = c.subscribe("TextEdit")
        self.d.conns[0].send_event(sub.id, self.EV)
        self.d.conns[0].drop()
        self.assertEqual(len(list(sub)), 1)
        self.assertTrue(sub.closed)

    def test_idle_timeout_ends_events_and_next_event_returns_none(self):
        c = self.client()
        sub = c.subscribe("TextEdit")
        t0 = time.time()
        self.assertEqual(list(sub.events(idle_timeout=0.1)), [])
        self.assertLess(time.time() - t0, 2)
        self.assertIsNone(sub.next_event(0.01))

    def test_context_manager_unsubscribes_and_client_close_closes_subscriptions(self):
        c = self.client()
        with c.subscribe("TextEdit") as s:
            pass
        self.assertEqual(self.d.count("unsubscribe"), 1)
        self.assertTrue(s.closed)
        s2 = c.subscribe("TextEdit")
        c.close()
        self.assertTrue(s2.closed)
        self.assertIsNone(s2.next_event(0.01))


class Results(Base):
    def test_tree_is_typed_and_menus_flag_is_sent(self):
        tree = {"id": "", "role": "AXApplication", "title": "TextEdit", "children": [
            {"id": "0", "role": "AXWindow", "title": "Untitled", "children": [
                {"id": "0.0", "role": "AXButton", "title": "Close", "bounds": {"x": 1, "y": 2, "w": 10, "h": 20}},
                {"id": "0.1", "role": "AXTextArea", "value": "hello", "collapsed": 3, "note": "n", "futurefield": 1}]}]}
        self.d.on("tree", lambda m, p, c: tree)
        c = self.client()
        n = c.tree("TextEdit", menus=False)
        self.assertEqual(self.d.params("tree"), {"app": "TextEdit", "menus": False})
        self.assertEqual(n.title, "TextEdit")
        btn = n.find(role="AXButton", title="Close")
        self.assertEqual(btn.id, "0.0")
        self.assertEqual(btn.bounds.center, (6, 12))
        area = n.find_by_id("0.1")
        self.assertEqual((area.value, area.collapsed, area.note, area.bounds), ("hello", 3, "n", None))
        self.assertEqual(len(n.find_all(role="AXWindow")), 1)
        self.assertEqual([x.id for x in n.walk()], ["", "0", "0.0", "0.1"])
        c.tree("TextEdit")
        self.assertEqual(self.d.params("tree", 1)["menus"], True)

    def test_outcome_fields(self):
        self.d.on("act", lambda m, p, c: {"summary": "appended", "verified": True, "before": "a", "after": "ab",
                                          "elapsed_ms": 12, "focus_stolen": True, "healed_from": "0.9", "delivery": "ax"})
        o = self.client().append_text("TextEdit", "0.1", "b")
        self.assertEqual((o.summary, o.verified, o.before, o.after, o.elapsed_ms, o.focus_stolen, o.healed_from, o.delivery),
                         ("appended", True, "a", "ab", 12, True, "0.9", "ax"))

    def test_outcome_defaults_when_optional_fields_are_absent(self):
        o = self.client().press("TextEdit", "0.0")
        self.assertEqual((o.before, o.after, o.elapsed_ms, o.focus_stolen, o.delivery), (None, None, 0, False, None))

    def test_screenshot_clipboard_metrics_diagnostics_apps(self):
        import base64
        png = base64.b64encode(b"\x89PNG-bytes").decode()

        def capability(m, p, c):
            t = p["type"]
            if t == "screenshot":
                return {"type": "image", "width_px": 2, "height_px": 3, "origin_x": 1.5, "origin_y": 2.5, "width_pt": 400.0,
                        "height_pt": 300.0, "scale": 2.0, "title": "w", "png_b64": png}
            if t == "clipboard_read":
                return {"type": "text", "text": "copied"}
            return {"type": "done", "summary": "copied 2 characters", "verified": True}

        self.d.on("capability", capability)
        self.d.on("metrics", lambda m, p, c: {"reads": 4, "actions": 2, "screenshots": 1, "new_counter": 9})
        self.d.on("diagnostics", lambda m, p, c: [{"name": "fake backend", "ok": True, "detail": "in-memory"}])
        c = self.client()
        img = c.screenshot("TextEdit", max_side=800)
        self.assertEqual(self.d.params("capability"), {"type": "screenshot", "app": "TextEdit", "max_side": 800})
        self.assertEqual((img.width_px, img.scale, img.png), (2, 2.0, b"\x89PNG-bytes"))
        c.screenshot("TextEdit")
        self.assertEqual(self.d.params("capability", 1), {"type": "screenshot", "app": "TextEdit"})
        self.assertEqual(c.clipboard_read(), "copied")
        self.assertEqual(c.clipboard_write("hi").summary, "copied 2 characters")
        self.assertEqual(self.d.params("capability", 3), {"type": "clipboard_write", "text": "hi"})
        m = c.metrics()
        self.assertEqual((m.reads, m.actions, m.screenshots, m.policy_blocks), (4, 2, 1, 0))
        self.assertEqual(c.diagnostics()[0].name, "fake backend")
        self.assertEqual(c.apps(), ["TextEdit"])

    def test_clipboard_off_is_a_policy_error(self):
        self.d.on("capability", raiser(app_error("policy_blocked")))
        with self.assertRaises(PolicyBlockedError):
            self.client().clipboard_read()

    def test_unexpected_shapes_are_protocol_errors(self):
        self.d.on("capability", lambda m, p, c: {"type": "text", "text": "?"})
        c = self.client()
        with self.assertRaises(ProtocolError):
            c.screenshot("TextEdit")
        self.d.on("tree", lambda m, p, c: [1])
        with self.assertRaises(ProtocolError):
            c.tree("TextEdit")


class ContextManager(Base):
    def test_with_connect_closes_the_socket(self):
        with deskhand.connect(self.d.path, name="cm", call_timeout=3) as dh:
            self.assertEqual(dh.apps(), ["TextEdit"])
        with self.assertRaises(UnavailableError):
            dh.apps()

    def test_with_client_connects_on_enter(self):
        with Client(self.d.path, call_timeout=3) as dh:
            self.assertEqual(dh.apps(), ["TextEdit"])


if __name__ == "__main__":
    unittest.main()


class SocketOwner(Base):
    """A socket another user owns is refused (the default path can be a shared temp directory)."""

    def test_a_socket_owned_by_someone_else_is_refused_before_connecting(self):
        from unittest import mock
        real = os.stat(self.d.path).st_uid
        with mock.patch("deskhand.client.os.getuid", return_value=real + 1):
            with self.assertRaises(deskhand.UnavailableError) as cm:
                deskhand.connect(self.d.path)
        self.assertIn("owned by another user", str(cm.exception))

    def test_our_own_socket_connects(self):
        c = make(self.d)
        self.assertIsNotNone(c)
