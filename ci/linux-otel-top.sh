#!/bin/sh
# R7.8 against real things: a real desktop daemon (the AT-SPI backend driving a real GTK3 app on a virtual display) is
# watched with `deskhand top` and exports its metrics to a real OpenTelemetry Collector, whose own file exporter
# writes back what it understood. Run inside:
#   dbus-run-session -- xvfb-run -a sh ci/linux-otel-top.sh
# with a collector already listening on OTEL_ENDPOINT and writing its file exporter output to OTEL_OUT (the CI job
# `observability-live` starts one; ci/otel-collector.yaml is its configuration).
set -u
DH=${DH:-./target/debug/deskhand}
APP=deskhand-fixture
OTEL_ENDPOINT=${OTEL_ENDPOINT:-http://127.0.0.1:4318}
OTEL_OUT=${OTEL_OUT:?set OTEL_OUT to the collector file exporter output}
# What the agent types: it must reach the app and must never reach top, the metrics or the collector.
MARK="otel-mark-7f3a"
WORK=$(mktemp -d)
SOCK="$WORK/d.sock"
fail=0

export NO_AT_BRIDGE=0 GNOME_ACCESSIBILITY=1 GTK_A11Y=atspi
dbus-send --session --print-reply --dest=org.a11y.Bus /org/a11y/bus \
  org.freedesktop.DBus.Properties.Set string:org.a11y.Status string:IsEnabled variant:boolean:true >/dev/null 2>&1 || true

openbox >/dev/null 2>&1 &
WM=$!
for _ in $(seq 1 20); do
  xprop -root _NET_SUPPORTING_WM_CHECK 2>/dev/null | grep -q "window id" && break
  sleep 0.5
done
python3 ci/linux/fixture.py &
FIX=$!
DAEMON=""
trap 'kill $DAEMON $FIX $WM 2>/dev/null || true; rm -rf "$WORK"' EXIT

up=0
for _ in $(seq 1 40); do
  if $DH doctor 2>&1 | grep -q "$APP"; then up=1; break; fi
  sleep 1
done
if [ "$up" != 1 ]; then echo "FAIL: the fixture never appeared on the accessibility bus"; exit 1; fi

check() { # name, condition-command...
  name=$1; shift
  if "$@" >/dev/null 2>&1; then echo "ok   $name"; else echo "FAIL $name"; fail=1; fi
}

# The real daemon (no --fake), exporting every second.
$DH daemon --no-indicator --socket "$SOCK" --audit "$WORK/audit.jsonl" \
  --otel-endpoint "$OTEL_ENDPOINT" --otel-interval 1 2>"$WORK/daemon.log" &
DAEMON=$!
for _ in $(seq 1 30); do
  grep -q listening "$WORK/daemon.log" 2>/dev/null && break
  sleep 0.5
done
echo "=== daemon"; cat "$WORK/daemon.log"
check "the real daemon is listening"            grep -q listening "$WORK/daemon.log"

# Work through the daemon: one read, one verified write into the fixture's name field.
TREE=$($DH tree $APP --socket "$SOCK" 2>&1); echo "=== tree (first lines)"; printf '%s\n' "$TREE" | head -8
check "the daemon reads the fixture"           sh -c 'printf "%s\n" "$1" | grep -qF "AXTextField \"Name\""' _ "$TREE"
OUT=$($DH append $APP --role AXTextField "$MARK" --socket "$SOCK" 2>&1); echo "=== append: $OUT"
check "the append through the daemon is verified" sh -c 'printf "%s\n" "$1" | grep -q verified' _ "$OUT"

# deskhand top against it: one frame, the JSON form, and a refreshing view piped (so no control codes).
TOP=$($DH top --once --socket "$SOCK" 2>&1); echo "=== top --once"; printf '%s\n' "$TOP"
check "top shows the last action and its outcome" sh -c 'printf "%s\n" "$1" | grep -E "^last action +append_text +outcome=ok"' _ "$TOP"
check "top shows one session"                  sh -c 'printf "%s\n" "$1" | grep -qE "sessions [1-9]"' _ "$TOP"
check "top --once has no control codes"        sh -c '! printf "%s" "$1" | grep -q "$(printf "\033")"' _ "$TOP"
check "top never shows the app or the text"    sh -c '! printf "%s\n" "$1" | grep -qE "$2|$3"' _ "$TOP" "$APP" "$MARK"
$DH top --once --json --socket "$SOCK" >"$WORK/top.json" 2>&1; echo "=== top --once --json"; cat "$WORK/top.json"
check "top --json counts the write and the reads" python3 - "$WORK/top.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
assert d["actions"] >= 1 and d["reads"] >= 1, d
assert d["last_action"] == "append_text" and d["last_outcome"] == "ok", d
assert d["active_sessions"] >= 1 and d["actions_per_minute"] > 0, d
PY
timeout 4 $DH top --interval 1 --socket "$SOCK" >"$WORK/frames.txt" 2>&1
FRAMES=$(grep -c '^deskhand top' "$WORK/frames.txt")
echo "=== top --interval 1 for 4 s, piped: $FRAMES frames"
check "top refreshes (at least 3 frames in 4 s)" test "$FRAMES" -ge 3
check "piped top has no control codes"         sh -c '! grep -q "$(printf "\033")" "$1"' _ "$WORK/frames.txt"

# What the collector understood. Its file exporter re-encodes what its OTLP receiver parsed, one JSON document per
# export, so anything it could not parse is absent here (and the receiver answers the daemon with an error).
got=0
for _ in $(seq 1 30); do
  if python3 ci/otel-collector-check.py "$OTEL_OUT" "$APP" "$MARK" >"$WORK/collector-check.txt" 2>&1; then got=1; break; fi
  sleep 1
done
echo "=== collector"; cat "$WORK/collector-check.txt"
check "the collector received and parsed the daemon's metrics" test "$got" = 1
echo "=== daemon log after the run"; cat "$WORK/daemon.log"
# The exporter warns on stderr when a send fails or the collector answers with anything but 2xx.
check "the daemon logged no export warning"    sh -c '! grep -q "otel exporter warning" "$1"' _ "$WORK/daemon.log"

exit $fail
