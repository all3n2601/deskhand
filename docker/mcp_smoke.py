#!/usr/bin/env python3
"""The sandbox's pixel, key and second-app checks, through the MCP tools an agent uses (R7.5).

Run by docker/smoke.sh inside the image, with the desktop up, a deskhand daemon on $DESKHAND_SOCKET and these windows open:
the GTK3 fixture (`deskhand-fixture`, already holding "Ada" in its Name field), `smoke-risky`, `smoke-other` (an app the
policy does not allow) and `smoke-ocr` (large known text). It speaks MCP (JSON-RPC on stdio) to `deskhand mcp --socket`,
the same path `docker exec -i <container> deskhand mcp --daemon` gives a client, and checks:

  * `screenshot` returns a non-empty PNG whose size is the window's (as the tool reports it and as the X server does);
    two pictures in a row are the same, and a picture after the fixture changed (a press on Save) is not (SHA-256 of
    the PNG, never pixels by eye);
  * a window the policy does not allow, moved over the fixture, is painted black in the fixture's picture;
  * `ocr` reads known text from a window's pixels with the tesseract in the image;
  * `press_key` into the focused Name field changes its value, as `read_tree` reads it back;
  * a second toolkit (the GTK4 fixture from CI, ci/linux/toolkits/gtk4.py) is listed, its window read and pictured; its
    content (Save, the list, the dialog) is reported, not required: bookworm's GTK 4.8 publishes only the window here.

Everything here happens inside the container's own Xvfb display: the keyboard focus and the windows are the container's.
Prints `ok`/`FAIL` lines like smoke.sh, plus `info` lines; exits 1 on any FAIL, after running every check.
"""
import base64
import hashlib
import json
import os
import re
import struct
import subprocess
import sys
import time
import zlib

DH = os.environ.get("DH", "deskhand")
SOCK = os.environ["DESKHAND_SOCKET"]
APP = "deskhand-fixture"
OTHER = "smoke-other"
OCR_APP = "smoke-ocr"
OCR_WORD = os.environ.get("SMOKE_OCR_WORD", "SANDBOX")
GTK4_APP = "deskhand-fixture-gtk4"
GTK4_FIXTURE = os.environ.get("GTK4_FIXTURE", "/opt/deskhand/fixture-gtk4.py")
failed = False


def check(name, ok, why=""):
    global failed
    print(f"ok   {name}" if ok else f"FAIL {name}" + (f": {why}" if why else ""), flush=True)
    failed |= not ok


def info(text):
    print(f"info {text}", flush=True)


class Mcp:
    """One MCP session over stdio, attached to the daemon (so the daemon's policy holds)."""

    def __init__(self):
        self.p = subprocess.Popen([DH, "mcp", "--socket", SOCK], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True, bufsize=1)
        self.n = 0
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "sandbox-smoke", "version": "0"}})
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        self.p.stdin.flush()

    def rpc(self, method, params):
        self.n += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n")
        self.p.stdin.flush()
        while True:  # skip notifications until the answer to this request
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError(f"the MCP server closed during {method}")
            m = json.loads(line)
            if m.get("id") == self.n:
                return m

    def call(self, tool, **args):
        """`(is_error, text, images)` of one tool call; images are `(mime type, bytes)`."""
        m = self.rpc("tools/call", {"name": tool, "arguments": args})
        if "error" in m:
            return True, json.dumps(m["error"]), []
        r = m["result"]
        text = "".join(c.get("text", "") for c in r.get("content", []) if c.get("type") == "text")
        images = [(c.get("mimeType", ""), base64.b64decode(c["data"])) for c in r.get("content", []) if c.get("type") == "image"]
        return bool(r.get("isError")), text, images

    def close(self):
        self.p.stdin.close()
        self.p.wait(timeout=10)


def png_size(png):
    if png[:8] != b"\x89PNG\r\n\x1a\n" or png[12:16] != b"IHDR":
        return None
    return struct.unpack(">II", png[16:24])


def png_rgb(png):
    """`(width, height, rows of RGB bytes)` of an 8-bit RGB PNG with filter 0 on every row (what deskhand writes)."""
    w, h = png_size(png)
    pos, idat = 8, b""
    while pos < len(png):
        (n,) = struct.unpack(">I", png[pos:pos + 4])
        kind = png[pos + 4:pos + 8]
        if kind == b"IDAT":
            idat += png[pos + 8:pos + 8 + n]
        pos += 12 + n
    raw = zlib.decompress(idat)
    stride = w * 3 + 1
    rows = []
    for y in range(h):
        row = raw[y * stride:(y + 1) * stride]
        if row[0] != 0:
            raise ValueError("a PNG row with a filter")
        rows.append(row[1:])
    return w, h, rows


def block_is_black(rows, x0, y0, x1, y1):
    return all(rows[y][x * 3:x * 3 + 3] == b"\x00\x00\x00" for y in range(y0, y1) for x in range(x0, x1))


def shot(mcp, app):
    """`(text, png)` of a screenshot, `png` None when there was no image."""
    err, text, images = mcp.call("screenshot", app=app)
    png = images[0][1] if images and images[0][0] == "image/png" and not err else None
    return text, png


def x(*args):
    return subprocess.run(["xdotool", *args], capture_output=True, text=True, timeout=10).stdout.strip()


def xwin(name):
    """The X window id of the window titled exactly `name` (the first, if several)."""
    # only a mapped window: GTK also makes an unmapped 10x10 leader window with the same name
    out = x("search", "--onlyvisible", "--name", f"^{re.escape(name)}$")
    return out.split()[0] if out else None


def client_size(win):
    out = subprocess.run(["xwininfo", "-id", win], capture_output=True, text=True, timeout=10).stdout
    w, h = re.search(r"Width: (\d+)", out), re.search(r"Height: (\d+)", out)
    return (int(w.group(1)), int(h.group(1))) if w and h else None


def tree(mcp, app, full=False):
    return mcp.call("read_tree", app=app, include_menus=full)[1]


def wait_tree(mcp, app, needle, seconds, full=False):
    end = time.time() + seconds
    t = ""
    while time.time() < end:
        t = tree(mcp, app, full)
        if needle in t:
            return t
        time.sleep(0.5)
    return t


def main():
    mcp = Mcp()

    # ---- the windows in known places, none over another (the fixture first; the window manager decides, so it is read back)
    fix_win, other_win, ocr_win, risky_win = xwin("fixture"), xwin(OTHER), xwin(OCR_APP), xwin("smoke-risky")
    check("the fixture's X window is found", fix_win is not None)
    for win, (px, py) in ((fix_win, (20, 40)), (risky_win, (760, 40)), (other_win, (1000, 40)), (ocr_win, (640, 420))):
        if win:
            x("windowmove", win, str(px), str(py))
    time.sleep(1.0)

    # ---- screenshot: a PNG of the window's size ----
    text, png = shot(mcp, APP)
    info(f"screenshot: {text}")
    size = png_size(png) if png else None
    check("screenshot returns a PNG image", size is not None, text[:200])
    m = re.search(r"(\d+)x(\d+) pixels; the window is at \((-?\d+), (-?\d+)\) and (\d+)x(\d+) points", text)
    check("and says the window's size and place", m is not None, text[:200])
    if size and m:
        px_w, px_h, ox, oy, pt_w, pt_h = map(int, m.groups())
        check("the PNG is not empty", size[0] > 0 and size[1] > 0 and len(png) > 100, f"{size}, {len(png)} bytes")
        check("the PNG is as large as the tool says", size == (px_w, px_h), f"PNG {size}, text {px_w}x{px_h}")
        check("one pixel to a point (nothing shrunk)", (px_w, px_h) == (pt_w, pt_h), f"{px_w}x{px_h} px, {pt_w}x{pt_h} pt")
        xs = client_size(fix_win) if fix_win else None
        check("and as large as the X server says the window is", xs == size, f"xwininfo {xs}, PNG {size}")
    else:
        ox = oy = 0

    # ---- the picture follows the window's content ----
    _, png2 = shot(mcp, APP)
    h1 = hashlib.sha256(png or b"").hexdigest()
    h2 = hashlib.sha256(png2 or b"").hexdigest()
    info(f"sha256 before: {h1[:16]} and {h2[:16]}")
    check("two pictures in a row are the same", png is not None and h1 == h2)
    err, out, _ = mcp.call("press", app=APP, role="Button", title="Save")
    check("press Save", not err, out[:200])
    t = wait_tree(mcp, APP, '"clicked"', 5)
    check("and the fixture's status reads clicked", '"clicked"' in t, t[:400])
    time.sleep(0.5)
    _, png3 = shot(mcp, APP)
    h3 = hashlib.sha256(png3 or b"").hexdigest()
    info(f"sha256 after the press: {h3[:16]}")
    check("the picture after the change is different", png3 is not None and h3 != h2)
    check("and the same size", png3 is not None and png_size(png3) == size)

    # ---- a window the policy does not allow is refused, and painted out when stacked above ----
    err, out, _ = mcp.call("screenshot", app=OTHER)
    check("a screenshot of the app the policy does not allow is refused", err and "policy_blocked" in out, out[:200])
    if other_win and size:
        x("windowmove", other_win, str(ox + 10), str(oy + 10))
        time.sleep(1.0)
        _, covered = shot(mcp, APP)
        if covered:
            w, h, rows = png_rgb(covered)
            ow, oh = client_size(other_win) or (0, 0)
            bx1, by1 = min(w, 10 + max(ow, 1)), min(h, 10 + max(oh, 1))
            info(f"{OTHER} is {ow}x{oh}, over the fixture at (10, 10)")
            check(f"where {OTHER} lies over the fixture its picture is black", ow > 0 and block_is_black(rows, 10, 10, bx1, by1))
            _, _, rows_before = png_rgb(png3)
            check("and it was not black there before", not block_is_black(rows_before, 10, 10, bx1, by1))
        else:
            check("a screenshot with a window over the fixture", False)
        x("windowmove", other_win, "1000", "40")
        time.sleep(1.0)

    # ---- ocr: known text from pixels ----
    err, out, _ = mcp.call("ocr", app=OCR_APP)
    info("ocr of " + OCR_APP + ": " + " | ".join(out.splitlines()[:12]))
    check(f"ocr reads the text {OCR_WORD} from the window's pixels", not err and OCR_WORD.lower() in out.lower(), out[:300])
    check("as pixel texts with ids", "AXPixelText" in out or "PixelText" in out, out[:200])
    err, out, _ = mcp.call("ocr", app=APP)
    info("ocr of the fixture (not a check: 13-pixel text): " + " | ".join(out.splitlines()[:12]))
    err, out, _ = mcp.call("ocr", app=OTHER)
    check("ocr of the app the policy does not allow is refused", err and "policy_blocked" in out, out[:200])

    # ---- press_key into the focused Name field ----
    err, out, _ = mcp.call("activate_app", app=APP)
    check("activate_app brings the fixture forward (inside the box)", not err, out[:200])
    err, out, _ = mcp.call("perform", app=APP, verb="focus", role="TextField", title="Name")
    check("perform focus on the Name field", not err, out[:200])
    time.sleep(0.5)
    for key in ("End", "BackSpace", "z"):
        err, out, _ = mcp.call("press_key", app=APP, key=key)
        check(f"press_key {key}", not err, out[:200])
        time.sleep(0.4)
    t = wait_tree(mcp, APP, '"Name" = "Adz"', 5)
    check('and read_tree reads the field back as "Adz" (was "Ada")', '"Name" = "Adz"' in t, t[:400])

    # ---- a second toolkit: the GTK4 fixture from CI, with a list and a dialog ----
    env = dict(os.environ, DH_FIXTURE_NAME=GTK4_APP, GSK_RENDERER="cairo", LIST_ROWS="300", TABLE_ROWS="0")
    g = subprocess.Popen(["python3", GTK4_FIXTURE], env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    t = wait_tree(mcp, GTK4_APP, "Save", 40, full=True)
    print("=== read_tree " + GTK4_APP + " include_menus (first 40 lines)\n" + "\n".join(t.splitlines()[:40]), flush=True)
    compact = tree(mcp, GTK4_APP)
    print("=== read_tree " + GTK4_APP + " compact (first 20 lines)\n" + "\n".join(compact.splitlines()[:20]), flush=True)
    if 'Button "Save"' not in t:  # what the bus itself says, for the log
        raw = subprocess.run([DH, "tree", GTK4_APP, "--full"], capture_output=True, text=True, timeout=30)
        print("=== deskhand tree --full (in-process, first 30 lines)\n" + "\n".join((raw.stdout + raw.stderr).splitlines()[:30]), flush=True)
    check("the GTK4 fixture is listed and its window read", GTK4_APP in t and 'Window "fixture"' in t, t[:300])
    # Known gap, not a check: Debian bookworm's GTK 4.8 publishes only the window over AT-SPI here (no children, even in a full
    # in-process read), while the GTK 4.14 of the linux-atspi-toolkits job publishes the whole fixture. The content checks
    # below are reported, not required, until the image's GTK4 is newer (see docs/sandbox.md).
    def soft(name, ok, why=""):
        info(("seen:    " if ok else "not seen (GTK 4.8 gap): ") + name + ("" if ok or not why else ": " + why[:120].replace("\n", " ")))
    soft("its Save button and the list's first row", 'Button "Save"' in t and '"Row 0"' in t, t)
    if 'Button "Save"' in t:
        err, out, _ = mcp.call("press", app=GTK4_APP, role="Button", title="Open dialog")
        t = wait_tree(mcp, GTK4_APP, '"OK"', 8, full=True)
        soft("Open dialog shows the dialog with its OK button", not err and 'Button "OK"' in t and '"Really?"' in t, out)
        err, out, _ = mcp.call("press", app=GTK4_APP, role="Button", title="OK")
        end = time.time() + 8
        while time.time() < end and '"Really?"' in tree(mcp, GTK4_APP, True):
            time.sleep(0.5)
        soft("OK closes it", not err and '"Really?"' not in tree(mcp, GTK4_APP, True), out)
    text, png = shot(mcp, GTK4_APP)
    check("the GTK4 window is pictured too", png is not None and png_size(png) is not None and png_size(png)[0] > 0, text[:200])
    g.terminate()

    mcp.close()
    return 1 if failed else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as e:  # a crash is a failure, said as one
        print(f"FAIL the MCP checks stopped: {type(e).__name__}: {e}", flush=True)
        sys.exit(1)
