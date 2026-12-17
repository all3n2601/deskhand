"""Integration test against a real daemon on the *fake* backend (an in-memory TextEdit). Skipped unless
``target/debug/deskhand`` exists; build it with ``cargo build -p deskhand-cli`` at the repo root.

It starts ``deskhand daemon --fake --socket <tmp> --audit <tmp> --clipboard both`` itself and never touches
a real app. Run: ``python -m unittest tests.integration_test`` from ``sdk/python``."""
import os
import shutil
import subprocess
import tempfile
import time
import unittest

import deskhand

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))
BIN = os.environ.get("DESKHAND_BIN") or os.path.join(ROOT, "target", "debug", "deskhand")


@unittest.skipUnless(os.path.exists(BIN), f"{BIN} not built (cargo build -p deskhand-cli)")
class FakeDaemonIntegration(unittest.TestCase):
    def setUp(self):
        cls = self
        cls.dir = tempfile.mkdtemp(prefix="dhi", dir="/tmp")
        cls.sock = os.path.join(cls.dir, "d.sock")
        cls.proc = subprocess.Popen(
            [BIN, "daemon", "--fake", "--socket", cls.sock, "--audit", os.path.join(cls.dir, "audit.log"), "--clipboard", "both"],
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        for _ in range(200):
            if os.path.exists(cls.sock):
                break
            time.sleep(0.05)
        else:
            cls.proc.kill()
            raise RuntimeError("daemon did not start: " + cls.proc.stderr.read().decode())
        self.addCleanup(shutil.rmtree, cls.dir, True)

    def tearDown(self):
        cls = self
        cls.proc.terminate()
        cls.proc.wait(5)
        cls.proc.stderr.close()

    def test_round_trip(self):
        with deskhand.connect(self.sock, name="it") as dh:
            self.assertEqual(dh.server.server, "deskhand")
            self.assertEqual(dh.apps(), ["TextEdit"])
            tree = dh.tree("TextEdit", menus=False)
            area = tree.find(role="AXTextArea")
            self.assertIsNotNone(area)
            with dh.subscribe("TextEdit", kinds=[deskhand.EventKind.VALUE_CHANGED]) as sub:
                out = dh.append_text("TextEdit", area.id, "hello")
                self.assertTrue(out.verified)
                self.assertEqual(out.after, "hello")
                ev = sub.next_event(5)
                self.assertIsNotNone(ev)
                self.assertEqual(ev.kind, deskhand.EventKind.VALUE_CHANGED)
                self.assertEqual(ev.value, "hello")
            self.assertTrue(dh.set_value("TextEdit", area.id, "reset").verified)
            self.assertTrue(dh.type_text("TextEdit", "!").verified)
            self.assertEqual(dh.tree("TextEdit").find_by_id(area.id).value, "reset!")
            self.assertFalse(dh.press_key("TextEdit", "return").verified)
            self.assertTrue(dh.launch("TextEdit").verified)
            self.assertTrue(dh.activate("TextEdit").verified)
            self.assertEqual(dh.perform("TextEdit", area.id, "focus").delivery, "ax")
            img = dh.screenshot("TextEdit")
            self.assertTrue(img.png.startswith(b"\x89PNG"))
            dh.clipboard_write("copied")
            self.assertEqual(dh.clipboard_read(), "copied")
            self.assertGreaterEqual(dh.metrics().actions, 5)
            self.assertTrue(dh.diagnostics())

    def test_errors_and_policy_and_locking(self):
        with deskhand.connect(self.sock, name="a") as a, deskhand.connect(self.sock, name="narrow", allow=["Notes"]) as narrow:
            with self.assertRaises(deskhand.PolicyBlockedError):
                narrow.tree("TextEdit")
            with self.assertRaises(deskhand.NotFoundError):
                a.tree("NoSuchApp")
            self.assertEqual(narrow.apps(), [])
            a.lease("TextEdit")
            with deskhand.connect(self.sock, name="b") as b:
                with self.assertRaises(deskhand.LockedError):
                    b.activate("TextEdit")
            a.release("TextEdit")
            with deskhand.connect(self.sock, name="c") as c:
                self.assertTrue(c.activate("TextEdit").verified)

    def test_reconnect_after_the_daemon_drops_us(self):
        with deskhand.connect(self.sock, name="rc") as dh:
            dh.tree("TextEdit")
            dh._conn.sock.shutdown(2)  # the same as the daemon going away
            time.sleep(0.2)
            area = dh.tree("TextEdit").find(role="AXTextArea")
            self.assertTrue(dh.append_text("TextEdit", area.id, "x").verified)


if __name__ == "__main__":
    unittest.main()
