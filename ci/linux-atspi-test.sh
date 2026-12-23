#!/bin/sh
# Drives a real GTK3 app through the real `deskhand` CLI over AT-SPI.
# Run inside:  dbus-run-session -- xvfb-run -a sh ci/linux-atspi-test.sh
set -u
DH=${DH:-./target/debug/deskhand}
APP=deskhand-fixture
fail=0

export NO_AT_BRIDGE=0 GNOME_ACCESSIBILITY=1 GTK_A11Y=atspi
# turn the accessibility stack on for this session (what a desktop's settings toggle does)
dbus-send --session --print-reply --dest=org.a11y.Bus /org/a11y/bus \
  org.freedesktop.DBus.Properties.Set string:org.a11y.Status string:IsEnabled variant:boolean:true >/dev/null 2>&1 || true

# a window manager, so a window can be "active" (without one nothing has focus and focus detection is blind)
openbox >/dev/null 2>&1 &
WM=$!
# the window must open after the manager is running, or it is never managed and never gets focus
for i in $(seq 1 20); do
  xprop -root _NET_SUPPORTING_WM_CHECK 2>/dev/null | grep -q "window id" && break
  sleep 0.5
done
python3 ci/linux/fixture.py &
FIX=$!
trap 'kill $FIX $WM 2>/dev/null || true' EXIT

up=0
for i in $(seq 1 40); do
  if $DH doctor 2>&1 | grep -q "$APP"; then up=1; break; fi
  sleep 1
done
echo "=== doctor"; $DH doctor 2>&1 || true
if [ "$up" != 1 ]; then echo "FAIL: the fixture never appeared on the accessibility bus"; exit 1; fi

check() { # name, condition-command...
  name=$1; shift
  if "$@" >/dev/null 2>&1; then echo "ok   $name"; else echo "FAIL $name"; fail=1; fi
}

# focus detection: the fixture's window should be the active one
DOC=""
for i in $(seq 1 10); do
  DOC=$($DH doctor 2>&1)
  echo "$DOC" | grep -q "active window belongs to $APP" && break
  sleep 1
done
echo "=== focus"; echo "$DOC" | grep -i "focus" || true
# informational: what doctor says about synthetic input in this session (no check: nothing here drives keys)
echo "=== input"; echo "$DOC" | grep -i "synthetic input" || true
# $DOC goes in as an argument, not spliced into the command: doctor lines may hold an apostrophe ("the person's idle time")
check "the active window is the fixture's"     sh -c 'printf "%s\n" "$1" | grep -q "active window belongs to $2"' _ "$DOC" "$APP"

# informational: what the toolkit itself calls each element (to keep roles.rs honest)
python3 - <<'PY' 2>&1 | sed 's/^/atspi: /' || true
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi
desktop = Atspi.get_desktop(0)
def walk(o, depth=0):
    if depth > 6:
        return
    print("  " * depth + repr(o.get_role_name()) + " name=" + repr(o.get_name()))
    for i in range(o.get_child_count()):
        walk(o.get_child_at_index(i), depth + 1)
for i in range(desktop.get_child_count()):
    app = desktop.get_child_at_index(i)
    if app.get_name() == "deskhand-fixture":
        walk(app)
PY
TREE=$($DH tree $APP 2>&1); echo "=== tree"; echo "$TREE"
has() { echo "$TREE" | grep -qF -- "$1"; }
check "a button named Save is found"           has 'AXButton "Save"'
check "the name field is a text field"         has 'AXTextField "Name"'
check "the notes view is a text area"          has 'AXTextArea "Notes"'
check "the label is static text"               has 'AXStaticText "idle"'
check "a never-shown widget is not listed"     sh -c "! echo '$TREE' | grep -qF Ghost"
check "the password is never read"             sh -c "! echo '$TREE' | grep -qF hunter2"

OUT=$($DH append $APP --role AXTextField "Ada" 2>&1); echo "=== append name: $OUT"
check "append to the name field is verified"   sh -c "echo '$OUT' | grep -q verified"
OUT=$($DH append $APP --role AXTextArea "line one" 2>&1); echo "=== append notes: $OUT"
check "append to the notes view is verified"   sh -c "echo '$OUT' | grep -q verified"
TREE=$($DH tree $APP 2>&1)
check "the name field now holds Ada"           has '"Name" = "Ada"'
check "the notes view now holds the text"      has '"Notes" = "line one"'

ID=$(echo "$TREE" | grep -F 'AXButton "Save"' | sed 's/^ *\[\([0-9.]*\)\].*/\1/')
OUT=$($DH press $APP "$ID" 2>&1); echo "=== press Save ($ID): $OUT"
check "pressing Save is accepted"              sh -c "echo '$OUT' | grep -q 'not read back'"
sleep 1
TREE=$($DH tree $APP 2>&1)
check "the click changed the label"            has 'AXStaticText "clicked"'

# R2.2: while a modal dialog is open the compact read lists only it (and the path to it), counts the rest as hidden and says so;
# the full read lists everything; ids are the same in both; once it is closed the window is listed again
OPENID=$(echo "$TREE" | grep -F 'AXButton "Open dialog"' | sed 's/^ *\[\([0-9.]*\)\].*/\1/')
OUT=$($DH press $APP "$OPENID" 2>&1); echo "=== press Open dialog ($OPENID): $OUT"
SCOPED=""
for i in 1 2 3 4 5 6 7 8; do
  SCOPED=$($DH tree $APP 2>&1)
  echo "$SCOPED" | grep -qF 'AXButton "OK"' && break
  sleep 1
done
echo "=== tree with the dialog open (compact)"; echo "$SCOPED"
FULLTREE=$($DH tree $APP --full 2>&1)
hasin() { printf '%s\n' "$1" | grep -qF -- "$2"; }
check "dialog open: the compact read lists the dialog's OK button"    hasin "$SCOPED" 'AXButton "OK"'
check "dialog open: and says a dialog is open"                         hasin "$SCOPED" 'dialog open'
check "dialog open: and counts what it left out"                       hasin "$SCOPED" 'hidden)'
check "dialog open: the window under it is not listed (no Save)"       sh -c '! printf "%s\n" "$1" | grep -qF "AXButton \"Save\""' _ "$SCOPED"
check "dialog open: nor its fields"                                    sh -c '! printf "%s\n" "$1" | grep -qF "AXTextField \"Name\""' _ "$SCOPED"
check "dialog open: the full read still lists the window (Save)"       hasin "$FULLTREE" 'AXButton "Save"'
check "dialog open: and the dialog's OK button"                        hasin "$FULLTREE" 'AXButton "OK"'
check "dialog open: the full read carries no dialog note"              sh -c '! printf "%s\n" "$1" | grep -qF "dialog open"' _ "$FULLTREE"
OKID=$(echo "$SCOPED" | grep -F 'AXButton "OK"' | sed 's/^ *\[\([0-9.]*\)\].*/\1/')
FULLOKID=$(echo "$FULLTREE" | grep -F 'AXButton "OK"' | sed 's/^ *\[\([0-9.]*\)\].*/\1/')
check "dialog open: the OK button has the same id in both reads"       test -n "$OKID" -a "$OKID" = "$FULLOKID"
OUT=$($DH press $APP "$OKID" 2>&1); echo "=== press OK ($OKID): $OUT"
for i in 1 2 3 4 5 6 7 8; do
  TREE=$($DH tree $APP 2>&1)
  echo "$TREE" | grep -qF 'AXButton "Save"' && break
  sleep 1
done
check "dialog closed: the window is listed again"                      has 'AXButton "Save"'
check "dialog closed: with no dialog note"                             sh -c '! printf "%s\n" "$1" | grep -qF "dialog open"' _ "$TREE"

# change events: watch while a field is edited
NAMEID=$($DH tree $APP 2>&1 | grep -F 'AXTextField "Name"' | sed 's/^ *\[\([0-9.]*\)\].*/\1/')
echo "=== the Name field is [$NAMEID]"
EV=$(mktemp)
$DH watch $APP --json --for 6 >"$EV" 2>&1 &
W=$!
sleep 2
$DH append $APP --role AXTextField "Zed" >/dev/null 2>&1
wait $W
echo "=== events"; cat "$EV"
check "a value_changed event arrived"          grep -q '"kind":"value_changed"' "$EV"
check "it carries the field's new text"        grep -q 'Zed' "$EV"
check "and the id the tree uses"               grep -q "\"id\":\"$NAMEID\"" "$EV"

PWID=$(echo "$TREE" | grep -F 'AXTextField "Password"' | sed 's/^ *\[\([0-9.]*\)\].*/\1/')
check "typing into the password field is refused"  sh -c "! $DH append $APP $PWID x"
check "an unknown app is not_found"            sh -c "$DH tree NoSuchApp 2>&1 | grep -q not_found"
check "policy blocks a denied app"             sh -c "$DH tree $APP --deny $APP 2>&1 | grep -q policy_blocked"

# the same thing through the daemon: sessions, leases and the audit log
SOCK=$(mktemp -u)
AUDIT=$(mktemp -u)
$DH daemon --socket "$SOCK" --audit "$AUDIT" 2>/dev/null &
D=$!
sleep 1
OUT=$($DH append $APP --role AXTextArea " two" --socket "$SOCK" 2>&1); echo "=== via daemon: $OUT"
check "append through the daemon is verified"  sh -c "echo '$OUT' | grep -q verified"

# watching and stopping again and again must not leave a thread behind each time
$DH watch $APP --socket "$SOCK" --for 1 >/dev/null 2>&1
sleep 2
T0=$(ls /proc/$D/task | wc -l)
for i in 1 2 3 4 5 6; do $DH watch $APP --socket "$SOCK" --for 1 >/dev/null 2>&1; done
sleep 3
T1=$(ls /proc/$D/task | wc -l)
echo "=== daemon threads: $T0 after one watch, $T1 after six more"
check "stopped watches do not leak threads"    test "$T1" -le "$((T0 + 1))"
kill $D 2>/dev/null || true
check "the daemon wrote an audit log"          sh -c "grep -q act.request '$AUDIT'"
check "and it never recorded the text"         sh -c "! grep -q 'line one' '$AUDIT'"

# R5.2: the focus watch on real windows under a real window manager. First what doctor says, then the X11 calls against the
# server (_NET_ACTIVE_WINDOW read, idle counter), then a second app and a staged steal. The staged steal prints SKIPPED, with
# why, if the window manager will not let it be staged; read the log for which case this run was in.
echo "=== focus watch"
$DH doctor 2>&1 | grep -i "focus watch" || true
check "doctor says what the focus watch can do" sh -c "$DH doctor 2>&1 | grep -q 'focus watch: X11'"
check_rc() { if [ "$2" = 0 ]; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi; }
cargo test -p deskhand-platform-linux --locked --test x11_live -- --ignored --nocapture --test-threads=1
rc=$?
check_rc "the X11 calls work against the real server" $rc
DH_TARGET=$APP cargo test -p deskhand-platform-linux --locked --test focus_live -- --ignored --nocapture --test-threads=1
rc=$?
check_rc "the focus watch's statements match the real front" $rc

# R3.6: list_windows and manage_window on a real window under the real window manager (EWMH requests: move, resize, minimize,
# close asserted; restore, full screen and raise printed as RESULT lines, because what a window manager does with them is its own)
echo "=== window management"
cargo test -p deskhand-platform-linux --locked --test window_live -- --ignored --nocapture --test-threads=1
rc=$?
check_rc "windows are listed and managed through the window manager" $rc

if [ "$fail" = 0 ]; then echo "ALL LINUX CHECKS PASSED"; else echo "SOME LINUX CHECKS FAILED"; fi
exit $fail
