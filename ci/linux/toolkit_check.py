#!/usr/bin/env python3
"""Checks one toolkit fixture (ci/linux/toolkits/*) through the real `deskhand` CLI over AT-SPI.

Usage: toolkit_check.py <label>      (run by ci/linux-atspi-toolkits.sh, inside a session with the fixture up)

What it asserts, for every toolkit, with the same names in every fixture:
  * the compact read lists the rows in view of a 300-row list and a 200-row table, leaves the rest out
    and counts them (`collapsed`, shown as `(+N hidden)`), while the full read has them (when the toolkit
    exposes them at all: a toolkit that builds only the visible rows has nothing to prune, and says so);
  * every element carries bounds, and nothing in the compact read lies outside the window;
  * after the fixture scrolls to the end, the rows read are the last ones;
  * press works (a button changes a label), `append` into a field is verified, a password is neither read
    nor writable, and a dialog opens, is read as a window with its button, and goes away when closed;
  * R2.2, dialog-first scoping: while that modal dialog is open the compact read lists only the dialog (and the
    path to it), counts what it left out, and says so; the full read still lists the window under it; ids are the
    same in both; and once the dialog is closed the compact read lists the window again.

Prints `ok`, `FAIL`, `skip` (with the reason, recorded in docs/conformance.md) and `info` lines; exits 1 on
any FAIL. Every check runs even after a failure, so one CI run shows everything that is wrong.
"""
import json
import os
import re
import subprocess
import sys
import time

DH = os.environ.get("DH", "./target/debug/deskhand")
APP = os.environ.get("FIXTURE_APP", "deskhand-fixture")
LABEL = sys.argv[1] if len(sys.argv) > 1 else "toolkit"
# set by ci/linux/trixie-toolkits.sh: the same toolkit on another image (newer versions); the checks are the toolkit's
VARIANT = os.environ.get("TOOLKIT_VARIANT") or ""
LIST_ROWS = 300
TABLE_ROWS = 200

# What a toolkit is known not to do, so a check that cannot hold says so (`skip`, with the reason) instead of failing.
# GTK4 4.14 answers screen coordinates with 0,0 for every element: deskhand folds rows by window coordinates and offers no bounds.
NO_SCREEN_POSITIONS = {"gtk4"}
# Toolkits that build only the rows near the view: an off-screen row of these does not exist, so there is nothing to count.
# WPF and WinUI virtualize both of their lists: only the rows near the view are in the UI Automation tree (a few more than in view, which are
# off screen and counted), the rest do not exist until they are scrolled to.
BUILDS_ONLY_VISIBLE_ROWS = {("gtk4", "table"), ("wpf", "list"), ("wpf", "table"), ("winui", "list"), ("winui", "table")}
# Toolkits whose modal dialog is a window of its own that says MODAL, so the compact read must narrow to it (seen in CI:
# GTK3 a `dialog`, GTK4 a plain `frame`, both with MODAL). Not asserted: Qt 6, whose `QDialog.open()` window is a `dialog` with
# MODAL false (its AT-SPI bridge does not send it, so a modal dialog cannot be told from a non-modal one and is not scoped),
# and Chromium's `<dialog>.showModal()`, which does reach AT-SPI as MODAL, as a top-level `dialog` beside the page window: that is the page's
# dialog and must NOT hide the application's own menus and windows, so for Electron the check is the opposite one (below).
# On Windows a ShowDialog window (WinForms, WPF) is a `Window` whose `WindowPattern.IsModal` is true (R2.2), and so is WinUI's ContentDialog
# (seen in CI: it is listed as a `Window` node inside the main window, and the compact read is scoped to it).
SCOPES_A_MODAL_DIALOG = {"gtk3", "gtk4", "winforms", "wpf", "winui"}
KEEPS_THE_WINDOW_FOR_A_PAGE_DIALOG = {"electron"}
# Chromium's text inputs have no EditableText interface (only Text), so AT-SPI cannot write to them.
NO_EDITABLE_TEXT = {"electron"}
# Toolkits whose modal dialog is not a window at all but a node of the page (Electron's <dialog>). WinUI's ContentDialog is not here: it is
# listed as a modal `Window` node inside the main window, so it is found by role like the others.
DIALOG_IN_PAGE = {"electron"}
# Windows toolkits (ci/windows-uia-toolkits.ps1). Their lists and tables are not inside a scroll-area node, so the rectangle of the nearest
# list or table above a row stands in for the scroll area: that is the viewport on Windows, and it is what the live clipping is checked against.
WINDOWS_TOOLKITS = {"winforms", "wpf", "winui"}
# On Windows the same driver runs (ci/windows-uia-toolkits.ps1): RAW_DUMP_CMD prints what the toolkit says through UI Automation,
# and the trees are also written under TOOLKIT_DUMP_DIR for the job to upload.
RAW_DUMP_CMD = os.environ.get("RAW_DUMP_CMD")
DUMP_DIR = os.environ.get("TOOLKIT_DUMP_DIR")

failed = 0


def check(name, cond, detail=""):
    global failed
    if cond:
        print(f"ok   {name}", flush=True)
    else:
        failed = 1
        print(f"FAIL {name}" + (f": {detail}" if detail else ""), flush=True)
    return bool(cond)


def skip(name, why):
    print(f"skip {name}: {why}", flush=True)


def info(msg):
    print(f"info {msg}", flush=True)


def dh(*args, timeout=120):
    p = subprocess.run([DH, *args], capture_output=True, text=True, timeout=timeout)
    return p.returncode, p.stdout, p.stderr


def parse_metrics(stderr):
    for line in stderr.splitlines():
        if line.startswith("metrics: "):
            try:
                return json.loads(line[len("metrics: ") :])
            except ValueError:
                return {}
    return {}


def read_tree(full=False, with_metrics=False):
    t0 = time.time()
    args = ["tree", APP, "--json", *(["--full"] if full else []), *(["--metrics"] if with_metrics else [])]
    rc, out, err = dh(*args)
    try:
        t = json.loads(out)
    except ValueError:
        # not a FAIL by itself: the app can have no window for a moment (Windows, as a modal dialog closes); the caller decides
        print(f"info could not read the tree (exit {rc}): {out[:300]!r} {err[:300]!r}", flush=True)
        return (None, time.time() - t0, {}) if with_metrics else (None, time.time() - t0)
    if with_metrics:
        return t, time.time() - t0, parse_metrics(err)
    return t, time.time() - t0


def walk(n, parents=()):
    yield n, parents
    for c in n.get("children", []):
        yield from walk(c, parents + (n,))


def text_of(n):
    return n.get("title") or n.get("value") or ""


def texts_of(n):
    """Every text a node shows: its title and its value (a WinForms DataGridView cell is titled 'Name Row 3, Not sorted.' and holds its text as its value)."""
    return [t for t in (n.get("title"), n.get("value")) if t]


def find(t, role=None, title=None, pattern=None, outside=None):
    """Nodes by role, title and a pattern their title or value matches; `outside`: not under a node of that role (a WinForms DataGridView names its own rows 'Row 3')."""
    out = []
    for n, parents in walk(t):
        if outside and any(p.get("role") == outside for p in parents):
            continue
        if role and n.get("role") != role:
            continue
        if title is not None and n.get("title") != title:
            continue
        if pattern is not None and not any(re.fullmatch(pattern, t) for t in texts_of(n)):
            continue
        out.append((n, parents))
    return out


def area(b):
    return bool(b) and b.get("w", 0) > 0 and b.get("h", 0) > 0


def overlaps(a, b):
    return a["x"] < b["x"] + b["w"] and b["x"] < a["x"] + a["w"] and a["y"] < b["y"] + b["h"] and b["y"] < a["y"] + a["h"]


def wait_for(fn, secs=8.0):
    end = time.time() + secs
    while True:
        v = fn()
        if v:
            return v
        if time.time() > end:
            return None
        time.sleep(0.5)


def save_dump(name, text):
    if DUMP_DIR:
        os.makedirs(DUMP_DIR, exist_ok=True)
        with open(os.path.join(DUMP_DIR, name), "w", encoding="utf-8") as f:
            f.write(text)


def dump_atspi(tag):
    """What the toolkit itself reports, to read next to deskhand's view (informational)."""
    if RAW_DUMP_CMD:
        p = subprocess.run(RAW_DUMP_CMD + " " + subprocess.list2cmdline([tag]), capture_output=True, text=True, shell=True, timeout=300)
        print(p.stdout + p.stderr, flush=True)
        save_dump("raw-uia-" + re.sub(r"\W+", "-", tag) + ".txt", p.stdout + p.stderr)
        return
    try:
        import gi

        gi.require_version("Atspi", "2.0")
        from gi.repository import Atspi
    except Exception as e:  # noqa: BLE001
        info(f"no python Atspi to dump the raw tree: {e}")
        return
    print(f"=== raw AT-SPI {tag} (a long list shows its first 3 and last 2 children and up to 10 that are showing)", flush=True)

    def line(o, depth):
        try:
            showing = o.get_state_set().contains(Atspi.StateType.SHOWING)
            comp = o.get_component_iface()
            box = "no-component"
            if comp:
                e = comp.get_extents(Atspi.CoordType.SCREEN)
                box = f"@{e.x},{e.y} {e.width}x{e.height}"
                if e.x == 0 and e.y == 0 and depth > 1:  # a toolkit that cannot say where: ask the other ways
                    w = comp.get_extents(Atspi.CoordType.WINDOW)
                    pa = comp.get_extents(Atspi.CoordType.PARENT)
                    box += f" window@{w.x},{w.y} parent@{pa.x},{pa.y}"
            ifaces = ",".join(i for i in o.get_interfaces() if i in ("Action", "Text", "EditableText", "Value", "Selection", "Table", "Component"))
            extra = ""
            role = o.get_role_name()
            if role in ("text", "entry", "password text"):
                try:
                    extra = f" text={Atspi.Text.get_text(o, 0, 12)!r}"
                    extra += f" attrs={dict(o.get_attributes() or {})}"
                except Exception as e:  # noqa: BLE001
                    extra = f" text=<{e}>"
            modal = o.get_state_set().contains(Atspi.StateType.MODAL)
            return f"{'  ' * depth}{role!r} name={o.get_name()!r} showing={showing} modal={modal} {box} [{ifaces}]{extra}"
        except Exception as e:  # noqa: BLE001
            return f"{'  ' * depth}<{e}>"

    def showing(o):
        try:
            return o.get_state_set().contains(Atspi.StateType.SHOWING)
        except Exception:  # noqa: BLE001
            return False

    def go(o, depth):
        if depth > 16:
            return
        print("atspi: " + line(o, depth), flush=True)
        n = o.get_child_count()
        if n <= 14:
            idx = list(range(n))
        else:
            kids = [o.get_child_at_index(i) for i in range(n)]
            idx = sorted(set(range(3)) | {n - 2, n - 1} | set([i for i, k in enumerate(kids) if k is not None and showing(k)][:10]))
        last = -1
        for i in idx:
            if i != last + 1:
                print(f"atspi: {'  ' * (depth + 1)}... (children {last + 1} to {i - 1} of {n} left out)", flush=True)
            c = o.get_child_at_index(i)
            if c is not None:
                go(c, depth + 1)
            last = i

    desktop = Atspi.get_desktop(0)
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        if app is not None and app.get_name() == APP:
            go(app, 0)


def region(compact, full, label, pattern, total, first, last):
    """Checks for one scrolling region (the list or the table)."""
    outside = "AXTable" if label == "list" else None
    vis = find(compact, pattern=pattern, outside=outside)
    all_ = find(full, pattern=pattern, outside=outside)
    titles = [t for n, _ in vis for t in texts_of(n) if re.fullmatch(pattern, t)]
    info(f"{label}: compact read has {len(vis)} matching nodes, full read {len(all_)}; first {titles[:3]} last {titles[-2:]}")
    check(f"{label}: the rows in view are read", 1 <= len(vis) <= 40, f"{len(vis)} rows read")
    check(f"{label}: the first row is read", first in titles, f"{titles[:6]}")
    check(f"{label}: the last row is not read", last not in titles)
    if (LABEL, label) in BUILDS_ONLY_VISIBLE_ROWS:
        skip(f"{label}: the rows left out are counted", f"{LABEL} builds only the rows near the view: the full read has {len(all_)} of {total}")
    else:
        hidden = 0
        has_note = False
        for n, parents in vis[:1]:
            hidden = max([p.get("collapsed", 0) for p in parents] + [n.get("collapsed", 0)])
            has_note = any("only visible rows were read" in (x.get("note") or "") for x in (n, *parents))
        check(f"{label}: the rows left out are counted (+N hidden)", hidden + len(vis) >= total * 0.9, f"{len(vis)} read, largest count above them: {hidden}")
        if hidden > 0:
            check(f"{label}: visible-rows note attached when rows are hidden", has_note)
    # bounds: each row read has some, and lies inside the scroll area it is in (or at least the window)
    if vis:
        n0, parents = vis[0]
        scroll = [p for p in parents if p.get("role") == "AXScrollArea" and area(p.get("bounds"))]
        box = scroll[-1]["bounds"] if scroll else None
        if box is None and LABEL in WINDOWS_TOOLKITS:
            holders = [p for p in parents if p.get("role") in ("AXList", "AXTable") and area(p.get("bounds"))]
            box = holders[-1]["bounds"] if holders else None
        no_bounds = [text_of(n) for n, _ in vis if not area(n.get("bounds"))]
        if LABEL in NO_SCREEN_POSITIONS:
            skip(f"{label}: every row read has bounds", f"{LABEL} cannot say where an element is on screen, so none is offered (rows are folded by window position)")
        else:
            check(f"{label}: every row read has bounds", not no_bounds, f"without: {no_bounds[:5]}")
        if LABEL in NO_SCREEN_POSITIONS:
            pass
        elif box:
            out = [text_of(n) for n, _ in vis if area(n.get("bounds")) and not overlaps(n["bounds"], box)]
            check(f"{label}: every row read is inside the scroll area", not out, f"outside {box}: {out[:5]}")
        else:
            skip(f"{label}: rows inside the scroll area", "no scroll area with bounds above the rows (roles: " + ",".join(p.get("role", "?") for p in parents) + ")")


def scoping():
    """R2.2, with the modal dialog open: the compact read is the dialog and the path to it, the full read is everything."""
    compact, _ = read_tree()
    full, _ = read_tree(full=True)
    if compact is None or full is None:
        check("R2.2: the compact and the full read were made with the dialog open", False)
        return
    notes = [n.get("note") for n, _ in walk(compact) if n.get("note")]
    save_in_compact = bool(find(compact, role="AXButton", title="Save"))
    info(f"[{LABEL}] dialog open: compact read scoped={bool(notes)} (notes {notes[:1]}), Save listed in compact={save_in_compact}")
    dump_atspi("with the dialog open (what the toolkit says about its roles and MODAL)")
    print("=== compact tree with the dialog open (text)\n" + "\n".join(dh("tree", APP)[1].splitlines()[:40]), flush=True)
    if LABEL in KEEPS_THE_WINDOW_FOR_A_PAGE_DIALOG:
        # a <dialog> inside the web document is the page's: the compact read still lists the rest of the app (and says nothing about a dialog)
        check("R2.2: a dialog inside a web page is still read (it is in the compact read)", find(compact, title="Confirm") and find(compact, role="AXButton", title="OK"))
        # (the page's own controls are not listed: Chromium makes the document behind a modal <dialog> inert, so they are not showing;
        # what must stay listed is the application's own chrome, which a scope to the dialog would have cut)
        check("R2.2: but does not narrow the read: the application's own menu buttons (File, Edit) are still listed", find(compact, role="AXButton", title="File") and find(compact, role="AXButton", title="Edit"))
        check("R2.2: and the read does not claim a dialog scoped it", not any("dialog open" in n for n in notes), f"notes: {notes}")
        return
    if LABEL not in SCOPES_A_MODAL_DIALOG:
        skip("R2.2: the compact read narrows to the dialog", f"{LABEL}: its dialog is reported MODAL false over AT-SPI (Qt), so it cannot be told from a non-modal one; the dump above shows what this run did")
        return
    check("R2.2: the compact read says a dialog is open", any("dialog open" in n for n in notes), f"notes: {notes}")
    check("R2.2: the compact read lists the dialog's OK button", find(compact, role="AXButton", title="OK"))
    check("R2.2: the compact read does not list the window under the dialog (its Save button)", not save_in_compact)
    check("R2.2: nor its fields and rows", not find(compact, role="AXTextField", title="Name") and not find(compact, pattern=r"Row \d+"))
    dialog_nodes = find(compact, title="Confirm")
    counted = [p.get("collapsed", 0) for _, parents in dialog_nodes[:1] for p in parents]
    check("R2.2: what was left out is counted as hidden above the dialog", counted and max(counted) > 0, f"collapsed above it: {counted}")
    check("R2.2: the full read still lists the window under the dialog", find(full, role="AXButton", title="Save") and find(full, role="AXTextField", title="Name"))
    check("R2.2: and carries no dialog note", not any("dialog open" in (n.get("note") or "") for n, _ in walk(full)))
    full_ok = [n for n, _ in find(full, role="AXButton", title="OK")]
    compact_ok = [n for n, _ in find(compact, role="AXButton", title="OK")]
    check("R2.2: ids are the same in both reads", full_ok and compact_ok and full_ok[0]["id"] == compact_ok[0]["id"], f"{[n['id'] for n in full_ok]} vs {[n['id'] for n in compact_ok]}")


def main():
    t0 = time.time()
    if VARIANT:
        info(f"[{LABEL}] variant {VARIANT}: the {LABEL} checks on another image (versions in the fixture's first log lines)")
    # a toolkit may still be laying out when it first shows up on the bus: wait for the last widget created
    wait_for(lambda: (lambda t: t and find(t, role="AXTextField", title="Password"))(read_tree()[0]), 15)
    compact, secs, cm = read_tree(with_metrics=True)
    full, fsecs, fm = read_tree(full=True, with_metrics=True)
    info(f"[{LABEL}] compact read {secs:.1f}s (platform_calls={cm.get('platform_calls')}), full read {fsecs:.1f}s (platform_calls={fm.get('platform_calls')})")
    if cm.get("platform_calls") is not None:
        check("compact read reports platform_calls > 0", cm["platform_calls"] > 0, f"{cm}")
    _, text, _ = dh("tree", APP)
    print("=== compact tree (text)\n" + "\n".join(text.splitlines()[:150]), flush=True)
    save_dump("compact-tree.txt", text)
    save_dump("compact-tree.json", json.dumps(compact, indent=1))
    save_dump("full-tree.json", json.dumps(full, indent=1))
    dump_atspi("before any action")
    if compact is None or full is None:
        print(f"SOME [{LABEL}] CHECKS FAILED")
        return 1

    # ---- structure ---------------------------------------------------------------------------------
    wins = find(compact, role="AXWindow", title="fixture")
    check("the fixture window is read", wins, f"windows: {[(n.get('title')) for n, _ in find(compact, role='AXWindow')]}")
    win = wins[0][0] if wins else None
    if LABEL in NO_SCREEN_POSITIONS:
        anywhere = [text_of(n) or n.get("role") for n, _ in walk(compact) if n.get("bounds")]
        check("no bounds are offered (the toolkit has no screen positions)", not anywhere, f"{anywhere[:5]}")
    else:
        check("the window has bounds", win and area(win.get("bounds")))
    buttons = {n.get("title"): n for n, _ in find(compact, role="AXButton")}
    for b in ("Save", "Scroll to end", "Open dialog"):
        check(f"a button named {b} is found", b in buttons, f"buttons: {sorted(buttons)}")
    check("the status label is static text", find(compact, role="AXStaticText", title="idle"))
    check("the name field is a text field", find(compact, role="AXTextField", title="Name"))
    check("the password is never read", "hunter2" not in json.dumps(compact) and "hunter2" not in json.dumps(full))
    pw_nodes = [n for n, _ in find(compact, title="Password")]
    check("and the password field has no value at all (not even its bullets)", pw_nodes and all(n.get("value") is None for n in pw_nodes), f"{[(n.get('role'), n.get('value')) for n in pw_nodes]}")

    # ---- bounds and the visible area ----------------------------------------------------------------
    if win and area(win.get("bounds")) and LABEL not in NO_SCREEN_POSITIONS:
        wb = win["bounds"]
        inside = [(n.get("role"), text_of(n)) for n, _ in walk(win) if n is not win and area(n.get("bounds")) and not overlaps(n["bounds"], wb)]
        check("nothing read lies outside the window", not inside, f"{len(inside)} outside {wb}: {inside[:5]}")
    if LABEL not in NO_SCREEN_POSITIONS:
        for b in ("Save", "Open dialog"):
            check(f"the {b} button has bounds", b in buttons and area(buttons[b].get("bounds")))
        fields = [n for n, _ in find(compact, role="AXTextField")]
        check("every text field has bounds", fields and all(area(n.get("bounds")) for n in fields), f"{[(n.get('title'), n.get('bounds')) for n in fields]}")

    # ---- row folding --------------------------------------------------------------------------------
    region(compact, full, "list", r"Row \d+", LIST_ROWS, "Row 0", f"Row {LIST_ROWS - 1}")
    region(compact, full, "table", r"Table row \d+", TABLE_ROWS, "Table row 0", f"Table row {TABLE_ROWS - 1}")

    # ---- press, append, passwords ---------------------------------------------------------------------
    if "Save" in buttons:
        rc, out, err = dh("press", APP, buttons["Save"]["id"])
        info(f"press Save: {out.strip()} {err.strip()}")
        check("pressing Save is accepted", rc == 0, out + err)
        check("the click changed the label", wait_for(lambda: (lambda tt: tt and find(tt, role="AXStaticText", title="clicked"))(read_tree()[0])))
    names = find(compact, role="AXTextField", title="Name")
    if names and LABEL in NO_EDITABLE_TEXT:
        rc, out, err = dh("append", APP, names[0][0]["id"], "Ada")
        info(f"append Name: {out.strip()} {err.strip()}")
        skip("append to the name field is verified", f"{LABEL} text inputs have no EditableText interface")
        check("append is refused as unsupported, not pretended", rc != 0 and "unsupported" in (out + err), out + err)
    elif names:
        rc, out, err = dh("append", APP, names[0][0]["id"], "Ada")
        info(f"append Name: {out.strip()} {err.strip()}")
        check("append to the name field is verified", rc == 0 and "verified" in out and "NOT verified" not in out, out + err)
        t, _ = read_tree()
        check("the name field now holds Ada", t and any(n.get("value") == "Ada" for n, _ in find(t, role="AXTextField", title="Name")))
    pws = find(compact, role="AXTextField", title="Password")
    check("the password field is listed", pws, f"text fields: {[n.get('title') for n, _ in find(compact, role='AXTextField')]}")
    if pws:
        rc, out, err = dh("append", APP, pws[0][0]["id"], "x")
        check("typing into the password field is refused", rc != 0, out + err)
        t, _ = read_tree()
        check("and the password is still not read", t and "hunter2" not in json.dumps(t))

    # ---- scrolled to the end: the visible area follows the scroll position ------------------------------
    if "Scroll to end" in buttons:
        rc, out, err = dh("press", APP, buttons["Scroll to end"]["id"])
        check("pressing Scroll to end is accepted", rc == 0, out + err)

        def at_end():
            t, _ = read_tree()
            if not t:
                return None
            rows = {x for n, _ in find(t, pattern=r"Row \d+", outside="AXTable") for x in texts_of(n)}
            return t if f"Row {LIST_ROWS - 1}" in rows else None

        t = wait_for(at_end, 10)
        check("after scrolling, the last row of the list is read", t)
        time.sleep(1)
        dump_atspi("after Scroll to end")
        t2, _ = read_tree()
        if t2:
            t = t2
            after = dh("tree", APP)[1]
            print("=== compact tree after scrolling (text, first 60 lines)\n" + "\n".join(after.splitlines()[:60]), flush=True)
            save_dump("compact-tree-after-scroll.txt", after)
            save_dump("compact-tree-after-scroll.json", json.dumps(t2, indent=1))
        if t:
            rows = {x for n, _ in find(t, pattern=r"Row \d+", outside="AXTable") for x in texts_of(n)}
            trows = {x for n, _ in find(t, pattern=r"Table row \d+") for x in texts_of(n)}
            check("and the first row is no longer read", "Row 0" not in rows, f"{sorted(rows)[:5]}")
            check("the last row of the table is read too", f"Table row {TABLE_ROWS - 1}" in trows, f"{sorted(trows)[:5]}")
            check("and the table's first row is not", "Table row 0" not in trows)
            hidden = max([p.get("collapsed", 0) for n, ps in find(t, pattern=r"Row \d+", outside="AXTable")[:1] for p in ps] or [0])
            if (LABEL, "list") in BUILDS_ONLY_VISIBLE_ROWS:
                skip("the rows above are counted as hidden", f"{LABEL} builds only the rows near the view: {hidden} were built and are counted")
            else:
                check("the rows above are counted as hidden", hidden >= LIST_ROWS - 40, f"{hidden}")

    # ---- a dialog -----------------------------------------------------------------------------------------
    if "Open dialog" in buttons:
        rc, out, err = dh("press", APP, buttons["Open dialog"]["id"])
        check("pressing Open dialog is accepted", rc == 0, out + err)

        def dialog(t=None):
            t = t or read_tree()[0]
            # Electron's dialog is the page's own <dialog>, not a window; every other toolkit's (WinUI's included) is an AXWindow
            ws = (find(t, title="Confirm") if LABEL in DIALOG_IN_PAGE else find(t, role="AXWindow", title="Confirm")) if t else []
            return ws[0][0] if ws else None

        def gone():
            # gone means a tree was read and has no dialog: a failed read is no answer (an app can have no window for a moment)
            t = read_tree()[0]
            return t is not None and dialog(t) is None

        d = wait_for(dialog, 10)
        check("the dialog is read as a window", d)
        if d:
            ok = [n for n, _ in find(d, role="AXButton", title="OK")]
            check("the dialog's OK button is found", ok)
            if LABEL not in NO_SCREEN_POSITIONS:
                check("the dialog has bounds", area(d.get("bounds")))
            scoping()
            if ok:
                rc, out, err = dh("press", APP, ok[0]["id"])
                check("pressing OK is accepted", rc == 0, out + err)
                gone_ok = wait_for(gone, 10)
                check("the dialog is gone after OK", gone_ok)
                after = wait_for(lambda: (lambda t: t and find(t, role="AXButton", title="Save"))(read_tree()[0]), 10)
                check("R2.2: once the dialog is closed the compact read lists the window under it again", after)
                t, _ = read_tree()
                check("and carries no dialog note", t and not any("dialog open" in (n.get("note") or "") for n, _ in walk(t)))

    print(f"info [{LABEL}] checks took {time.time() - t0:.0f}s")
    print(f"ALL [{LABEL}] CHECKS PASSED" if not failed else f"SOME [{LABEL}] CHECKS FAILED", flush=True)
    return failed


if __name__ == "__main__":
    sys.exit(main())
