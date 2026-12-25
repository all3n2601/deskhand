#!/usr/bin/env python3
"""Checks real applications (not fixtures) through the real `deskhand` CLI over AT-SPI (R2.10).

Usage: real_apps_check.py [app ...]      (run by ci/linux-atspi-real-apps.sh, inside an Xvfb + AT-SPI session)

Each app is started here, read, checked and killed; nothing else is touched. What is asserted for every app:
  * it registers on the bus and a window is read;
  * the compact read lists no more than the full read;
  * the cached read (`Cache.GetItems` where the toolkit has one) and the per-node read (DESKHAND_NO_CACHE=1) give the same
    tree (R5.3: the cache must never change what is read), unless two cached reads already differ (the app changed itself);
  * where the toolkit offers screen positions: every window and every button read has bounds, and nothing read lies
    outside its window; where it does not (GTK4), no bounds are offered at all.
And per app, what that app is for: the calculator computes 7 + 8 through `press`; a GTK3 file chooser on a folder of
600 files reads the rows in view and counts the rest; the GTK3 widget factory switches to its second page and the read
follows.

Prints `ok`, `FAIL`, `skip` and `info` lines like ci/linux/toolkit_check.py; exits 1 on any FAIL.
"""
import json
import os
import re
import subprocess
import sys
import tempfile
import time

DH = os.environ.get("DH", "./target/debug/deskhand")
# the folder the file chooser opens: made here, so its size and names are known (FILES files, file-0000.txt ...)
CHOOSER_DIR = os.path.join(tempfile.gettempdir(), "dh-chooser")
FILES = 600

# key -> how to start it, its name on the bus (a regex over what `deskhand doctor` lists) and its toolkit
APPS = {
    "gnome-calculator": {"cmd": ["gnome-calculator"], "bus": r"gnome-calculator|[Cc]alculator", "toolkit": "gtk4"},
    "yad-file-chooser": {
        "cmd": ["yad", "--file", f"--filename={CHOOSER_DIR}/", "--title=files", "--width=640", "--height=520"],
        "bus": r"yad",
        "toolkit": "gtk3",
    },
    "gtk3-widget-factory": {"cmd": ["gtk3-widget-factory"], "bus": r"gtk3-widget-factory", "toolkit": "gtk3"},
}
# GTK4 answers screen coordinates with 0,0: deskhand offers no bounds there (docs/conformance.md)
NO_SCREEN_POSITIONS = {"gtk4"}

failed = 0
APP = None
LABEL = "?"


def check(name, cond, detail=""):
    global failed
    if cond:
        print(f"ok   [{LABEL}] {name}", flush=True)
    else:
        failed = 1
        print(f"FAIL [{LABEL}] {name}" + (f": {detail}" if detail else ""), flush=True)
    return bool(cond)


def skip(name, why):
    print(f"skip [{LABEL}] {name}: {why}", flush=True)


def info(msg):
    print(f"info [{LABEL}] {msg}", flush=True)


def dh(*args, env=None, timeout=120):
    e = os.environ.copy()
    e.pop("DESKHAND_NO_CACHE", None)
    if env:
        e.update(env)
    p = subprocess.run([DH, *args], capture_output=True, text=True, timeout=timeout, env=e)
    return p.returncode, p.stdout, p.stderr


def read_tree(full=False, no_cache=False):
    t0 = time.time()
    rc, out, err = dh("tree", APP, "--json", *(["--full"] if full else []), env={"DESKHAND_NO_CACHE": "1"} if no_cache else None)
    try:
        return json.loads(out), time.time() - t0
    except ValueError:
        info(f"could not read the tree (exit {rc}): {out[:300]!r} {err[:300]!r}")
        return None, time.time() - t0


def walk(n, parents=()):
    yield n, parents
    for c in n.get("children", []):
        yield from walk(c, parents + (n,))


def find(t, role=None, title=None, pattern=None):
    out = []
    for n, parents in walk(t):
        if role and n.get("role") != role:
            continue
        if title is not None and n.get("title") != title:
            continue
        if pattern is not None and not any(re.fullmatch(pattern, x) for x in (n.get("title"), n.get("value")) if x):
            continue
        out.append((n, parents))
    return out


def area(b):
    return bool(b) and b.get("w", 0) > 0 and b.get("h", 0) > 0


def overlaps(a, b):
    return a["x"] < b["x"] + b["w"] and b["x"] < a["x"] + a["w"] and a["y"] < b["y"] + b["h"] and b["y"] < a["y"] + a["h"]


def wait_for(fn, secs=10.0):
    end = time.time() + secs
    while True:
        v = fn()
        if v:
            return v
        if time.time() > end:
            return None
        time.sleep(0.5)


def shape(t):
    """What a read says, without the parts that move by themselves: ids, roles, titles and counts of what was left out."""
    return [(n.get("id"), n.get("role"), n.get("title"), n.get("collapsed", 0)) for n, _ in walk(t)] if t else None


def bus_name(pattern, proc):
    pat = re.compile(rf"^({pattern})$")
    for _ in range(60):
        if proc.poll() is not None:
            return None
        _, out, err = dh("doctor", timeout=30)
        for line in (out + err).splitlines():
            m = re.search(r"applications visible: [1-9][0-9]*: (.+)", line)
            if m:
                for name in (x.strip() for x in m.group(1).split(",")):
                    if pat.match(name):
                        return name
        time.sleep(1)
    return None


# ---- what every app is checked for ------------------------------------------------------------------------------------
def generic(toolkit):
    compact, secs = read_tree()
    full, fsecs = read_tree(full=True)
    if compact is None or full is None:
        check("the compact and the full read succeed", False)
        return None, None
    nc, nf = sum(1 for _ in walk(compact)), sum(1 for _ in walk(full))
    info(f"compact read {secs:.1f}s, {nc} nodes; full read {fsecs:.1f}s, {nf} nodes")
    _, text, _ = dh("tree", APP)
    print(f"=== [{LABEL}] compact tree (text, first 120 lines)\n" + "\n".join(text.splitlines()[:120]), flush=True)
    wins = find(compact, role="AXWindow")
    check("a window is read", wins, f"top-level roles: {[c.get('role') for c in compact.get('children', [])]}")
    check("the compact read lists no more than the full read", nc <= nf, f"{nc} > {nf}")

    # R5.3 on a real app: the cached read and the per-node read are the same read
    again, _ = read_tree()
    uncached, _ = read_tree(no_cache=True)
    if shape(again) != shape(compact):
        skip("the cached read equals the uncached read", "two cached reads in a row already differ (the app changed by itself)")
    else:
        same = shape(uncached) == shape(compact)
        detail = ""
        if not same and uncached:
            a, b = shape(compact), shape(uncached)
            diff = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
            detail = f"first difference at node {diff}: cached {a[diff] if diff < len(a) else None} uncached {b[diff] if diff < len(b) else None} ({len(a)} vs {len(b)} nodes)"
        check("the cached read equals the uncached read (DESKHAND_NO_CACHE=1)", same, detail)

    if toolkit in NO_SCREEN_POSITIONS:
        anywhere = [n.get("title") or n.get("role") for n, _ in walk(compact) if n.get("bounds")]
        check("no bounds are offered (the toolkit has no screen positions)", not anywhere, f"{anywhere[:5]}")
        return compact, full
    check("every window read has bounds", all(area(w.get("bounds")) for w, _ in wins), f"{[(w.get('title'), w.get('bounds')) for w, _ in wins]}")
    buttons = [n for n, _ in find(compact, role="AXButton")]
    unbounded = [n.get("title") for n in buttons if not area(n.get("bounds"))]
    check("every button read has bounds", buttons and not unbounded, f"{len(buttons)} buttons, without bounds: {unbounded[:8]}")
    for w, _ in wins:
        wb = w.get("bounds")
        if not area(wb):
            continue
        outside = [(n.get("role"), n.get("title")) for n, _ in walk(w) if n is not w and area(n.get("bounds")) and not overlaps(n["bounds"], wb)]
        check(f"nothing read in the window {w.get('title')!r} lies outside it", not outside, f"{len(outside)} outside {wb}: {outside[:6]}")
    return compact, full


# ---- per app ----------------------------------------------------------------------------------------------------------
def calculator(compact, _full):
    def press(title):
        t, _ = read_tree()
        hits = [n for n, _ in find(t, role="AXButton", title=title)] if t else []
        if not check(f"a button {title!r} is found", hits, f"buttons: {sorted({n.get('title') for n, _ in find(t, role='AXButton')} if t else [])[:60]}"):
            return False
        rc, out, err = dh("press", APP, hits[0]["id"])
        return check(f"pressing {title!r} is accepted", rc == 0, out + err)

    for b in ("7", "+", "8", "="):
        if not press(b):
            return
    shown = wait_for(lambda: (lambda t: t and find(t, pattern=r"\s*15\s*"))(read_tree()[0]), 10)
    if not check("the result 15 is read after 7 + 8 =", shown):
        print("=== compact tree after =\n" + "\n".join(dh("tree", APP)[1].splitlines()[:80]), flush=True)


def atspi_table(title):
    """What the toolkit itself says about a table (informational): its child count and its Table row count."""
    try:
        import gi

        gi.require_version("Atspi", "2.0")
        from gi.repository import Atspi
    except Exception as e:  # noqa: BLE001
        return f"no python Atspi: {e}"
    desktop = Atspi.get_desktop(0)

    def go(o, depth):
        if o is None or depth > 20:
            return None
        if o.get_role_name() == "table" and o.get_name() == title:
            return o
        for i in range(min(o.get_child_count(), 50)):
            r = go(o.get_child_at_index(i), depth + 1)
            if r:
                return r
        return None

    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        if app is not None and app.get_name() == APP:
            t = go(app, 0)
            if t is None:
                return "no table found"
            tbl = t.get_table_iface()
            return f"children={t.get_child_count()} table_rows={tbl.get_n_rows() if tbl else 'n/a'} table_columns={tbl.get_n_columns() if tbl else 'n/a'}"
    return "app not found"


def file_chooser(_compact, _full):
    files = {f"file-{i:04d}.txt" for i in range(FILES)}
    last = f"file-{FILES - 1:04d}.txt"
    # the chooser loads the folder after it shows: wait for the last file in the full read
    full = wait_for(lambda: (lambda t: t if t and find(t, title=last) else None)(read_tree(full=True)[0]), 20)
    if not check(f"the full read has the last file {last!r}, far down the list", full):
        info(f"the toolkit's own view of the table 'Files': {atspi_table('Files')}")
        return
    compact, _ = read_tree()
    rows = [(n, ps) for n, ps in walk(compact) if n.get("title") in files and any(p.get("role") == "AXTable" for p in ps)]
    names = [n.get("title") for n, _ in rows]
    info(f"compact read: {len(rows)} file cells, first {names[:4]}")
    check("the rows in view of the file list are read", 1 <= len(rows) <= 80, f"{len(rows)} file cells read")
    check("the first file is read", "file-0000.txt" in names, f"{names[:6]}")
    check(f"the last file {last!r}, scrolled out, is not read", last not in names)
    hidden = max([p.get("collapsed", 0) for _, ps in rows[:1] for p in ps] + [0])
    check("the rows left out are counted (+N hidden)", hidden >= FILES // 2, f"largest count above the rows: {hidden} of {FILES} files")
    check("and the read says only the visible rows were read", any("only visible rows were read" in (n.get("note") or "") for n, _ in walk(compact)))
    scrolls = [p for _, ps in rows[:1] for p in ps if p.get("role") == "AXScrollArea" and area(p.get("bounds"))]
    if scrolls:
        box = scrolls[-1]["bounds"]
        out = [n.get("title") for n, _ in rows if area(n.get("bounds")) and not overlaps(n["bounds"], box)]
        check("every file row read is inside its scroll area", not out, f"outside {box}: {out[:5]}")
    else:
        skip("file rows inside the scroll area", "no scroll area with bounds above the rows")


def widget_factory(compact, _full):
    # GTK3 lists only the shown page of a stack (the full read has no more), so the check is that switching pages
    # changes what is read, and the read still holds where it should
    def titles(t):
        return {n.get("title") for n, _ in walk(t) if n.get("title")} if t else set()

    before = titles(compact)
    page2 = [n for n, _ in find(compact, role="AXRadioButton", title="Page 2")]
    if not check("a page switch 'Page 2' is found", page2):
        return
    rc, out, err = dh("press", APP, page2[0]["id"])
    check("pressing 'Page 2' is accepted", rc == 0, out + err)
    after = wait_for(lambda: (lambda t: t if t and titles(t) != before else None)(read_tree()[0]), 10)
    if not check("the read changes to the second page", after):
        return
    sel = [n.get("value") for n, _ in find(after, role="AXRadioButton", title="Page 2")]
    check("and 'Page 2' reads as selected", sel == ["true"], f"{sel}")
    info(f"titles only on page 2: {sorted(titles(after) - before)[:12]}; gone: {sorted(before - titles(after))[:12]}")
    full2, _ = read_tree(full=True)
    info(f"page 1's own titles still in the full read: {len((before - titles(after)) & titles(full2)) if full2 else '?'}")
    check("the compact read of page 2 lists no more than the full read", full2 and sum(1 for _ in walk(after)) <= sum(1 for _ in walk(full2)))


SPECIFIC = {"gnome-calculator": calculator, "yad-file-chooser": file_chooser, "gtk3-widget-factory": widget_factory}


def run(key):
    global APP, LABEL
    LABEL = key
    if key == "yad-file-chooser":
        os.makedirs(CHOOSER_DIR, exist_ok=True)
        for i in range(FILES):
            open(os.path.join(CHOOSER_DIR, f"file-{i:04d}.txt"), "w").close()
    spec = APPS[key]
    log = tempfile.NamedTemporaryFile(prefix=f"real-app-{key}-", suffix=".log", delete=False)
    env = os.environ.copy()
    try:
        proc = subprocess.Popen(spec["cmd"], stdout=log, stderr=subprocess.STDOUT, env=env)
    except OSError as e:
        check("the app starts", False, str(e))
        return
    try:
        APP = bus_name(spec["bus"], proc)
        if not check("the app registers on the accessibility bus", APP, f"exit code {proc.poll()}"):
            log.flush()
            print(open(log.name, encoding="utf-8", errors="replace").read()[-3000:], flush=True)
            return
        info(f"called {APP!r} on the bus")
        wait_for(lambda: (lambda t: t and find(t, role="AXWindow"))(read_tree()[0]), 15)
        time.sleep(1)
        compact, full = generic(spec["toolkit"])
        if compact is not None:
            SPECIFIC[key](compact, full)
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        os.unlink(log.name)


def main():
    keys = sys.argv[1:] or list(APPS)
    t0 = time.time()
    for key in keys:
        print(f"=== real app: {key}", flush=True)
        run(key)
    print(f"info real-app checks took {time.time() - t0:.0f}s")
    print("ALL REAL-APP CHECKS PASSED" if not failed else "SOME REAL-APP CHECKS FAILED", flush=True)
    return failed


if __name__ == "__main__":
    sys.exit(main())
