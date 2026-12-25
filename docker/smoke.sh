#!/bin/bash
# The sandbox self-test: runs inside the image, started by `deskhand-sandbox smoke` (see entrypoint.sh), with the
# desktop up and a deskhand daemon running under the image's default policy (plus one extra allowed window, see
# entrypoint.sh). It lists the fixture app, reads its tree, performs a verified action through the daemon, and
# checks that the policy holds: an app that is not allowed is hidden and a risky press is refused. Then
# docker/mcp_smoke.py, through the MCP tools: screenshots (size, a change after the app changed, another app's window
# painted out), OCR of known text, press_key into a focused field, and a second toolkit (the GTK4 fixture).
#
#   docker run --rm --network none --read-only --tmpfs /tmp:rw,noexec,nosuid,nodev,mode=1777 -e DESKHAND_SMOKE_HARDENED=1 deskhand-sandbox smoke
#
# With DESKHAND_SMOKE_HARDENED=1 it also checks that the container really runs the way docs/sandbox.md says to run
# it: not as root, a read-only root file system, no network interface up but loopback and no route, no Linux
# capabilities and no way to gain any, /tmp not executable, nothing listening on TCP, the daemon's socket, its folder
# and the audit log private to the agent's user, and the process and memory limits in force.
#
# With DESKHAND_SMOKE_OWN_APP=<name> it also checks an app that a derived image started through
# /etc/deskhand-sandbox/start.d (docker/test/own-app): listed, and read through the daemon with a button named
# "Own button". The name must be in DESKHAND_SANDBOX_ALLOW.
#
# Exit 0 only if every check passed. Output goes to stdout; the process is not an MCP server.
set -u
DH=${DH:-deskhand}
APP=deskhand-fixture
RISKY=smoke-risky
OTHER=smoke-other
SOCK=${DESKHAND_SOCKET:?DESKHAND_SOCKET is not set}
fail=0

check() { # name, command...
  local name=$1; shift
  if "$@" >/dev/null 2>&1; then echo "ok   $name"; else echo "FAIL $name"; fail=1; fi
}
# (`not`, `holds` and `up` are called through `check`, which shellcheck does not follow: SC2329)
# shellcheck disable=SC2329
not() { ! "$@"; }
# Whether the shell variable named $1 contains the text $2 (a variable, not a pipe, so quotes in the output are harmless).
# shellcheck disable=SC2329
holds() { grep -qF -- "$2" <<<"${!1}"; }

# Two more windows: one with a button labelled "Delete", and one the policy does not allow at all.
cat >/tmp/smoke-window.py <<'PY'
import sys
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk
prog, label = sys.argv[1], sys.argv[2]
big = sys.argv[3] if len(sys.argv) > 3 else None
GLib.set_prgname(prog)
GLib.set_application_name(prog)
win = Gtk.Window(title=prog)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
status = Gtk.Label(label="untouched")
button = Gtk.Button(label=label)
button.connect("clicked", lambda _b: status.set_text("pressed"))
box.pack_start(status, False, False, 0)
box.pack_start(button, False, False, 0)
if big:  # large known text for the OCR check
    text = Gtk.Label()
    text.set_markup('<span font_desc="DejaVu Sans Bold 28">' + GLib.markup_escape_text(big) + "</span>")
    box.pack_start(text, False, False, 12)
win.add(box)
win.connect("destroy", Gtk.main_quit)
win.show_all()
Gtk.main()
PY
python3 /tmp/smoke-window.py "$RISKY" Delete >/dev/null 2>&1 </dev/null &
python3 /tmp/smoke-window.py "$OTHER" Hello >/dev/null 2>&1 </dev/null &
python3 /tmp/smoke-window.py smoke-ocr Hello "DESKHAND SANDBOX" >/dev/null 2>&1 </dev/null &

# `doctor` reads the accessibility bus in this process (no policy), so it shows every window that is there.
for _ in $(seq 1 60); do
  DOC=$($DH doctor 2>&1)
  if echo "$DOC" | grep -q "$APP" && echo "$DOC" | grep -q "$RISKY" && echo "$DOC" | grep -q "$OTHER" && echo "$DOC" | grep -q smoke-ocr; then break; fi
  sleep 0.5
done
echo "=== doctor"; echo "$DOC"
check "the fixture app is listed"                     holds DOC "$APP"
check "the other windows are on the bus too"          holds DOC "$RISKY"

# ---- read, through the daemon ----
TREE=$($DH tree $APP --socket "$SOCK" 2>&1); echo "=== tree $APP"; echo "$TREE"
check "a button named Save is found"                  holds TREE 'AXButton "Save"'
check "the name field is a text field"                holds TREE 'AXTextField "Name"'
check "the password is never read"                    not holds TREE hunter2

# ---- one verified action, through the daemon ----
OUT=$($DH append $APP --role AXTextField "Ada" --socket "$SOCK" 2>&1); echo "=== append: $OUT"
check "typing into the name field is verified"        holds OUT verified
TREE=$($DH tree $APP --socket "$SOCK" 2>&1)
check "and the field now holds what was typed"        holds TREE '"Name" = "Ada"'

# ---- the policy holds ----
OUT=$($DH tree $OTHER --socket "$SOCK" 2>&1); echo "=== tree $OTHER (not allowed): $OUT"
check "an app that is not allowed is refused"         holds OUT policy_blocked

RTREE=$($DH tree $RISKY --socket "$SOCK" 2>&1); echo "=== tree $RISKY"; echo "$RTREE"
ID=$(echo "$RTREE" | grep -F 'AXButton "Delete"' | sed 's/^ *\[\([0-9.]*\)\].*/\1/')
check "the Delete button is found"                    test -n "$ID"
OUT=$($DH press $RISKY "$ID" --socket "$SOCK" 2>&1); echo "=== press Delete ($ID): $OUT"
check "a press on Delete is refused as risky"         holds OUT risky_blocked
sleep 1
RTREE=$($DH tree $RISKY --socket "$SOCK" 2>&1)
check "and the window did not change"                 holds RTREE 'AXStaticText "untouched"'

# ---- the daemon wrote an audit log without the typed text ----
check "the daemon wrote an audit log"                 sh -c "grep -q act.request '$DESKHAND_AUDIT'"
check "and it never recorded the text"                sh -c "! grep -q Ada '$DESKHAND_AUDIT'"

# ---- an app of your own, started by a derived image through start.d ----
if [ -n "${DESKHAND_SMOKE_OWN_APP:-}" ]; then
  OWN=$DESKHAND_SMOKE_OWN_APP
  echo "=== your own app ($OWN, started from /etc/deskhand-sandbox/start.d)"
  ls -l /etc/deskhand-sandbox/start.d 2>&1
  check "the app a start script started is listed"    holds DOC "$OWN"
  OTREE=$($DH tree "$OWN" --socket "$SOCK" 2>&1); echo "$OTREE"
  check "and read through the daemon"                 holds OTREE 'AXButton "Own button"'
fi

# ---- pixels, OCR, keys and a second toolkit, through the MCP tools (docker/mcp_smoke.py) ----
echo "=== MCP: screenshot, ocr, press_key, GTK4"
if python3 -u /usr/local/lib/deskhand/mcp_smoke.py; then echo "ok   the MCP checks"; else echo "FAIL the MCP checks"; fail=1; fi

# ---- the container runs the way docs/sandbox.md says ----
if [ "${DESKHAND_SMOKE_HARDENED:-0}" = 1 ]; then
  # shellcheck disable=SC2329
  up() { local i; for i in /sys/class/net/*; do [ "$(basename "$i")" != lo ] && [ "$(cat "$i/operstate" 2>/dev/null)" = up ] && return 0; done; return 1; }
  echo "=== hardening: uid $(id -u); routes: $(($(wc -l </proc/net/route) - 1))"
  check "it does not run as root"                     sh -c '[ "$(id -u)" != 0 ]'
  check "the root file system is mounted read-only"   sh -c 'awk '"'"'$2 == "/" { print $4 }'"'"' /proc/mounts | tr , "\n" | grep -qx ro'
  check "no network interface is up but loopback"    not up
  check "and there is no route out"                   test "$(wc -l </proc/net/route)" = 1
  # --cap-drop ALL and --security-opt no-new-privileges, as the process sees them
  caps() { awk -v k="$1:" '$1 == k { print $2 }' /proc/self/status; }
  echo "=== capabilities: effective $(caps CapEff), bounding $(caps CapBnd), ambient $(caps CapAmb); $(grep NoNewPrivs /proc/self/status)"
  check "it has no capabilities"                      test "$(caps CapEff)$(caps CapPrm)" = 00000000000000000000000000000000
  check "and cannot be given any"                     test "$(caps CapBnd)" = 0000000000000000
  check "no new privileges (setuid does nothing)"     grep -qE '^NoNewPrivs:[[:space:]]+1$' /proc/self/status
  # --tmpfs /tmp:...,noexec: nothing written at run time can be run
  check "/tmp is not executable"                      sh -c 'awk '"'"'$2 == "/tmp" { print $4 }'"'"' /proc/mounts | tr , "\n" | grep -qx noexec'
  # Xvfb -nolisten tcp, and nothing else listens either (state 0A is LISTEN in /proc/net/tcp and tcp6)
  listeners() { cat /proc/net/tcp /proc/net/tcp6 2>/dev/null | awk '$4 == "0A"' | wc -l; }
  echo "=== TCP listeners: $(listeners)"
  check "nothing listens on TCP"                      test "$(listeners)" = 0
  # the daemon's socket, its folder and the audit log: the agent's user only
  mode() { stat -c %a "$1" 2>/dev/null; }
  echo "=== modes: socket $(mode "$SOCK"), $(dirname "$SOCK") $(mode "$(dirname "$SOCK")"), audit log $(mode "$DESKHAND_AUDIT")"
  check "the daemon's socket is 0600"                 test "$(mode "$SOCK")" = 600
  check "in a 0700 folder"                            test "$(mode "$(dirname "$SOCK")")" = 700
  check "the audit log is 0600"                       test "$(mode "$DESKHAND_AUDIT")" = 600
  # --pids-limit and --memory, where the container sees its own cgroup (cgroup v2); else said, not checked
  for lim in pids.max memory.max; do
    if [ -r "/sys/fs/cgroup/$lim" ]; then
      echo "=== $lim: $(cat "/sys/fs/cgroup/$lim")"
      check "a $lim limit is set"                     not grep -qx max "/sys/fs/cgroup/$lim"
    else
      echo "info /sys/fs/cgroup/$lim cannot be read here: the limit is not checked"
    fi
  done
fi

if [ "$fail" = 0 ]; then echo "ALL SANDBOX CHECKS PASSED"; else echo "SOME SANDBOX CHECKS FAILED"; fi
exit $fail
