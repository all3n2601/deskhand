#!/bin/sh
# Drives one real toolkit's fixture (ci/linux/toolkits/) through the real `deskhand` CLI over AT-SPI and
# runs ci/linux/toolkit_check.py on it: the same checks for every toolkit (R2.10, docs/conformance.md).
# Run inside:  dbus-run-session -- xvfb-run -a -s "-screen 0 1280x1024x24" sh ci/linux-atspi-toolkits.sh gtk3|gtk4|qt6|qt5|electron
# TOOLKIT_VARIANT (optional, e.g. `trixie`) names a second run of a toolkit on another image (ci/linux/trixie-toolkits.sh): it goes
# into the log and the benchmark's file names; the checks are the toolkit's.
set -u
TOOLKIT=${1:?usage: linux-atspi-toolkits.sh gtk3|gtk4|qt6|qt5|electron}
VARIANT=${TOOLKIT_VARIANT:-}
TAG=$TOOLKIT${VARIANT:+-$VARIANT}
export TOOLKIT_VARIANT=$VARIANT
DH=${DH:-./target/debug/deskhand}
APP=deskhand-fixture
export DH

export NO_AT_BRIDGE=0 GNOME_ACCESSIBILITY=1 GTK_A11Y=atspi
export QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1 QT_ACCESSIBILITY=1 QT_QPA_PLATFORM=xcb
# turn the accessibility stack on for this session (what a desktop's settings toggle does)
dbus-send --session --print-reply --dest=org.a11y.Bus /org/a11y/bus \
  org.freedesktop.DBus.Properties.Set string:org.a11y.Status string:IsEnabled variant:boolean:true >/dev/null 2>&1 || true

# a window manager, so a window can be "active"; the fixture must open after it is running
openbox >/dev/null 2>&1 &
WM=$!
for i in $(seq 1 20); do
  xprop -root _NET_SUPPORTING_WM_CHECK 2>/dev/null | grep -q "window id" && break
  sleep 0.5
done

case "$TOOLKIT" in
  gtk3) SPAWN="python3 ci/linux/toolkits/gtk3.py" ;;
  gtk4) SPAWN="python3 ci/linux/toolkits/gtk4.py" ;;
  qt6)  SPAWN="python3 ci/linux/toolkits/qt.py" ;;
  # Qt 5 never registered on the bus on Ubuntu 24.04 (docs/conformance.md); kept runnable to try it on other images
  qt5)  SPAWN="env QT_API=pyqt5 python3 ci/linux/toolkits/qt.py" ;;
  # Electron has no setuid sandbox on a CI runner; the page runs in the renderer sandbox regardless
  electron) SPAWN="ci/linux/toolkits/electron/node_modules/.bin/electron --no-sandbox ci/linux/toolkits/electron" ;;
  *) echo "unknown toolkit $TOOLKIT"; exit 2 ;;
esac
$SPAWN &
FIX=$!
trap 'kill $FIX $WM 2>/dev/null || true' EXIT

# the app's name on the bus; Electron picks its own, so it is read from what doctor lists
APPS_RE="$APP"
[ "$TOOLKIT" = electron ] && APPS_RE="deskhand-fixture|[Ee]lectron"
up=0
for i in $(seq 1 40); do
  if $DH doctor 2>&1 | grep -Eq "applications visible: [1-9][0-9]*: .*($APPS_RE)"; then up=1; break; fi
  kill -0 $FIX 2>/dev/null || { echo "FAIL [$TOOLKIT] the fixture exited"; break; }
  sleep 1
done
echo "=== doctor"; $DH doctor 2>&1 || true
if [ "$up" != 1 ]; then
  echo "=== why: processes and windows"
  ps -eo pid,etime,args | grep -E "python3|electron|Xvfb|openbox|at-spi" | grep -v grep || true
  xwininfo -root -tree 2>&1 | head -20 || true
  echo "FAIL [$TOOLKIT] the fixture never appeared on the accessibility bus"; exit 1; fi
FIXTURE_APP=$($DH doctor 2>&1 | sed -n 's/.*applications visible: [0-9]*: //p' | tr ',' '\n' | sed 's/^ *//' | grep -E "^($APPS_RE)" | head -1)
export FIXTURE_APP
echo "=== the app is called '$FIXTURE_APP' on the bus"
if [ "$TOOLKIT" = gtk3 ]; then
  python3 - <<'PY' || true
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi
for name in ("COLUMN_HEADER", "ROW_HEADER", "TABLE_CELL", "TABLE_COLUMN_HEADER", "TABLE_ROW_HEADER", "TABLE_ROW", "TREE_ITEM", "FILLER", "PANEL"):
    val = getattr(Atspi.Role, name, None)
    print(f"atspi-role-id: {name}={int(val) if val is not None else 'missing'}")
PY
fi
sleep 2  # let the window map and lay out before the first read

echo "=== cache trace probe [$TAG]"
DESKHAND_CACHE_TRACE=1 $DH tree "$FIXTURE_APP" --metrics >/dev/null || true

python3 -u ci/linux/toolkit_check.py "$TOOLKIT"
rc=$?

# Stop the toolkit_check fixture before running the multi-size cache timing harness.
kill $FIX 2>/dev/null || true
wait $FIX 2>/dev/null || true
sleep 1

echo "=== cache timing benchmark [$TAG] (R5.3, R2.11)"
mkdir -p artifacts
# None of these toolkits gives a usable bulk cache on the CI image (run 51413736214): GTK3 and Electron (atk-bridge)
# have no Cache.GetItems, Qt 6 answers the legacy signature, GTK4 answers a partial one. So calls grow with rows on
# Linux by nature (state + role of every row decide what is showing) and the guard is a fixed per-row cost, not a
# sub-linear ratio: it catches one more call per row creeping in. GTK4 reads states and roles from its cache.
# Measured on CI (run 51417642523): exactly 2 calls a row (1 on GTK4) plus 40 to 190 for the rest of the fixture window.
# GTK4's one GetItems answer grows faster than its list, and at 5,000 rows its cost swings from run to run (cached
# 0.96x of uncached in run 51444056957, 1.27x in run 51447281634; 1,000->5,000 rows 9.8x to 16x): its wall-time guards
# stop at 1,000 rows, and the call-count guard (deterministic) holds at every size.
case "$TOOLKIT" in
  gtk4) PER_ROW=1.1; WALL_MAX=1000 ;;
  *) PER_ROW=2.1; WALL_MAX=5000 ;;
esac
DESKHAND_CACHE_TRACE=1 python3 -u bench/cache_bench.py \
  --label "$TAG" \
  --dh "$DH" \
  --app-regex "^($APPS_RE)\$" \
  --spawn "$SPAWN" \
  --sizes "${CACHE_BENCH_SIZES:-100,300,1000,5000}" \
  --passes "${CACHE_BENCH_PASSES:-5}" \
  --table-rows 0 \
  --settle-s 2 \
  --settle-large-s 5 \
  --wait-for-text "Row 0" \
  --max-call-growth-ratio 0 \
  --max-calls-per-row "$PER_ROW" \
  --min-call-limit 250 \
  --wall-guards-max-rows "$WALL_MAX" \
  --out "artifacts/cache-bench-$TAG.json" \
  --md "artifacts/cache-bench-$TAG.md"
brc=$?

if [ "$rc" -ne 0 ]; then exit "$rc"; fi
exit "$brc"
