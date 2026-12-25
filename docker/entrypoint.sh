#!/bin/bash
# Starts the sandbox desktop (virtual display, session bus, accessibility bus, window manager, the GTK fixture
# app) and then runs one of:
#
#   mcp      (default) deskhand's MCP server on stdio, in this process. Use with `docker run -i`.
#   daemon   deskhand daemon on a socket inside the container, so the container stays up and clients attach
#            with `docker exec -i <container> deskhand mcp --daemon`.
#   smoke    the self-test (docker/smoke.sh); exits 0 only if every check passed.
#   config   checks the settings below and prints what the other modes would run, and starts nothing (no display,
#            no app, no deskhand): exits non-zero, naming the setting, when one is not valid.
#   <other>  the command you gave, with the desktop running (for example `bash`, or `deskhand tree deskhand-fixture`).
#
# The policy is the one decision this file makes for the agent, and it is the safe one:
#   --allow  only the fixture app (DESKHAND_SANDBOX_ALLOW, comma-separated app names, overrides it)
#   --risky deny   a press on Send, Delete, Buy ... is refused
# The clipboard stays off and a pointer action on an app that is not in front is refused (the defaults of
# `deskhand`), and nothing is "ask": nobody is there to answer.
#
# Your own app: an image `FROM deskhand-sandbox` puts an executable in /etc/deskhand-sandbox/start.d/ that starts it.
# Every executable regular file there is started in the background, in name order, once the desktop is up and before
# deskhand starts (its output goes to stderr, its stdin is /dev/null). DESKHAND_SANDBOX_WAIT names the apps (as
# `deskhand doctor` lists them, comma-separated) to wait for before deskhand starts; an app the agent should use must
# also be in DESKHAND_SANDBOX_ALLOW. See docs/sandbox.md.
#
# Every setting is checked before anything starts, and a setting that is not valid stops the container with its name.
#
# stdout belongs to the MCP protocol in `mcp` mode, so everything this script and the processes it starts say
# goes to stderr.
set -euo pipefail

log() { echo "[sandbox] $*" >&2; }
die() { log "error: $*"; exit 1; }

MODE=${1:-mcp}
if [ "$#" -gt 0 ]; then shift; fi
FIXTURE_APP=deskhand-fixture
ALLOW=${DESKHAND_SANDBOX_ALLOW:-$FIXTURE_APP}
SCREEN=${DESKHAND_SANDBOX_SCREEN:-1280x800x24}
FIXTURE=${DESKHAND_SANDBOX_FIXTURE:-1}
WAIT=${DESKHAND_SANDBOX_WAIT:-}
START_DIR=${DESKHAND_SANDBOX_START_DIR:-/etc/deskhand-sandbox/start.d}
# The smoke test opens more windows: one with a "Delete" button, one with large text for OCR, the GTK4 fixture (a second
# toolkit), and one that policy must hide. In that mode the first three are allowed as well. That is the only difference
# from the default policy.
if [ "$MODE" = smoke ]; then ALLOW="$ALLOW,smoke-risky,smoke-ocr,deskhand-fixture-gtk4"; fi

# A comma-separated list of app names: no empty entry, nothing that is not printable (a newline or a control character
# would make a name `deskhand doctor` never lists, and a wait that can only time out).
names_ok() { # setting, value
  local what=$1 v=$2 n parts
  [[ $v == *[[:cntrl:]]* ]] && die "$what has a control character in it"
  IFS=, read -r -a parts <<<"$v"
  [ "${#parts[@]}" -gt 0 ] || die "$what is empty"
  for n in "${parts[@]}"; do
    n=${n#"${n%%[![:space:]]*}"}; n=${n%"${n##*[![:space:]]}"}
    [ -n "$n" ] || die "$what has an empty entry ('$v')"
  done
}
validate() {
  [[ $SCREEN =~ ^[1-9][0-9]{2,4}x[1-9][0-9]{2,4}x(8|16|24|32)$ ]] \
    || die "DESKHAND_SANDBOX_SCREEN must be WIDTHxHEIGHTxDEPTH (e.g. 1280x800x24, depth 8, 16, 24 or 32), not '$SCREEN'"
  case "$FIXTURE" in 0 | 1) ;; *) die "DESKHAND_SANDBOX_FIXTURE must be 0 or 1, not '$FIXTURE'" ;; esac
  names_ok DESKHAND_SANDBOX_ALLOW "$ALLOW"
  if [ -n "$WAIT" ]; then names_ok DESKHAND_SANDBOX_WAIT "$WAIT"; fi
  if [ -e "$START_DIR" ] && [ ! -d "$START_DIR" ]; then die "$START_DIR is not a directory"; fi
}

# The start scripts that will run: executable regular files, in name order (the glob sorts). Anything else in the
# folder is named on stderr and skipped, so a script that lost its executable bit is not silently ignored.
start_scripts() {
  local f
  [ -d "$START_DIR" ] || return 0
  for f in "$START_DIR"/*; do
    [ -e "$f" ] || continue
    if [ -f "$f" ] && [ -x "$f" ]; then echo "$f"; else log "skipped $f (not an executable file)"; fi
  done
}

# The wait list, one name a line, trimmed.
wait_names() {
  local n parts
  [ -n "$WAIT" ] || return 0
  IFS=, read -r -a parts <<<"$WAIT"
  for n in "${parts[@]}"; do
    n=${n#"${n%%[![:space:]]*}"}; n=${n%"${n##*[![:space:]]}"}
    echo "$n"
  done
}

# Whether `deskhand doctor` (which reads the accessibility bus with no policy) lists the app named $1, as text.
# (not a pipe: under pipefail, `grep -q` leaving early could fail the pipeline on a name it found)
listed() { grep -qF -- "$1" <<<"$(deskhand doctor 2>&1)"; }

wait_for() { # description, tries, command...  (a try is 0.25 s)
  local what=$1 tries=$2; shift 2
  local i
  for ((i = 0; i < tries; i++)); do
    if "$@" >/dev/null 2>&1; then return 0; fi
    sleep 0.25
  done
  die "$what did not come up"
}

start_desktop() {
  mkdir -p "$HOME"
  # No blinking text cursor: a picture of a window then changes only when the window does (an agent comparing two
  # screenshots, and the smoke test, rely on that). In $HOME, which is under /tmp.
  local v
  for v in gtk-3.0 gtk-4.0; do
    mkdir -p "$HOME/.config/$v"
    printf '[Settings]\ngtk-cursor-blink=false\n' >"$HOME/.config/$v/settings.ini"
  done
  # private whether or not it was there before (`mkdir -p -m` leaves an existing folder's mode alone)
  mkdir -p "$XDG_RUNTIME_DIR"
  chmod 0700 "$XDG_RUNTIME_DIR"
  mkdir -p /tmp/.X11-unix
  chmod 1777 /tmp/.X11-unix 2>/dev/null || true
  rm -f "/tmp/.X${DISPLAY#:}-lock" "$XDG_RUNTIME_DIR/bus"

  # No TCP: the display is reachable only through its unix socket, inside this container.
  Xvfb "$DISPLAY" -screen 0 "$SCREEN" -nolisten tcp >&2 </dev/null &
  wait_for "the X display $DISPLAY" 80 xdpyinfo -display "$DISPLAY"

  # The display is up before the bus, so the accessibility bus that the bus launcher starts on demand can publish
  # its address on the display's root window, as it does on a desktop.
  dbus-daemon --session --nofork --nopidfile --address="$DBUS_SESSION_BUS_ADDRESS" >&2 </dev/null &
  wait_for "the session bus" 80 test -S "$XDG_RUNTIME_DIR/bus"

  # Asking for the accessibility bus starts it (D-Bus activation), so this is also the wait.
  wait_for "the accessibility bus" 80 dbus-send --session --print-reply --dest=org.a11y.Bus /org/a11y/bus org.a11y.Bus.GetAddress
  # What a desktop's "screen reader" switch does: toolkits only expose their widgets when this is on.
  dbus-send --session --print-reply --dest=org.a11y.Bus /org/a11y/bus \
    org.freedesktop.DBus.Properties.Set string:org.a11y.Status string:IsEnabled variant:boolean:true >/dev/null 2>&1 || true

  # A window manager, so a window can be the active one (without one nothing has focus). Windows must open
  # after it is running, or they are never managed.
  openbox --sm-disable >&2 </dev/null &
  wait_for "the window manager" 80 sh -c 'xprop -root _NET_SUPPORTING_WM_CHECK | grep -q "window id"'
}

start_fixture() {
  if [ "$FIXTURE" = 0 ]; then return 0; fi
  python3 /opt/deskhand/fixture.py >&2 </dev/null &
  # Ready when the accessibility bus lists it, which is what an agent's first read needs.
  wait_for "the fixture app" 160 listed "$FIXTURE_APP"
}

start_own_apps() {
  local f n
  while IFS= read -r f; do
    log "starting $f"
    "$f" >&2 </dev/null &
  done < <(start_scripts)
  while IFS= read -r n; do
    wait_for "the app '$n' (DESKHAND_SANDBOX_WAIT)" 160 listed "$n"
    log "listed: $n"
  done < <(wait_names)
}

# The daemon's policy. A client of a daemon cannot loosen it.
policy=(--allow "$ALLOW" --risky deny)

stop_children() { local p; for p in $(jobs -p); do kill "$p" 2>/dev/null || true; done; }
trap stop_children EXIT

validate

if [ "$MODE" = config ]; then
  # what the other modes would run; nothing is started
  echo "screen: $SCREEN"
  echo "fixture: $([ "$FIXTURE" = 1 ] && echo started || echo "not started")"
  echo "policy: --allow $ALLOW --risky deny"
  echo "start scripts ($START_DIR):"
  start_scripts | sed 's/^/  /'
  echo "wait for:"
  wait_names | sed 's/^/  /'
  exit 0
fi

log "starting the desktop ($DISPLAY, $SCREEN); policy: allow=$ALLOW, risky=deny"
start_desktop
start_fixture
start_own_apps

case "$MODE" in
  mcp)
    log "ready: deskhand mcp on stdio"
    exec deskhand mcp "${policy[@]}"
    ;;
  daemon)
    log "ready: deskhand daemon on $DESKHAND_SOCKET (attach with: docker exec -i <container> deskhand mcp --daemon)"
    exec deskhand daemon --socket "$DESKHAND_SOCKET" --audit "$DESKHAND_AUDIT" "${policy[@]}"
    ;;
  smoke)
    deskhand daemon --socket "$DESKHAND_SOCKET" --audit "$DESKHAND_AUDIT" "${policy[@]}" >&2 </dev/null &
    wait_for "the deskhand daemon" 80 test -S "$DESKHAND_SOCKET"
    /usr/local/lib/deskhand/smoke.sh
    ;;
  *)
    log "ready: running $MODE"
    exec "$MODE" "$@"
    ;;
esac
