#!/bin/bash
# Checks docker/entrypoint.sh's settings without Docker: `config` mode validates the settings and prints what the
# container would run, and starts nothing. Runs on any machine with bash (CI runs it in the `docker-sandbox` job before
# the image is built):
#
#   bash docker/test/entrypoint_test.sh
#
# Exit 0 only if every check passed.
set -u
here=$(cd "$(dirname "$0")" && pwd)
ENTRY="$here/../entrypoint.sh"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fail=0

# run the entrypoint's config mode with the given settings (VAR=value ...); output and status in $OUT and $RC
config() {
  OUT=$(env -i PATH="$PATH" DESKHAND_SANDBOX_START_DIR="$tmp/none" "$@" bash "$ENTRY" config 2>&1)
  RC=$?
}
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; while IFS= read -r l; do echo "     | $l"; done <<<"$OUT"; fail=1; }
accepts() { # name, settings...
  local name=$1; shift
  config "$@"
  if [ "$RC" = 0 ]; then ok "$name"; else bad "$name (exit $RC)"; fi
}
refuses() { # name, the setting the error must name, settings...
  local name=$1 what=$2; shift 2
  config "$@"
  if [ "$RC" != 0 ] && grep -qF -- "$what" <<<"$OUT"; then ok "$name"; else bad "$name (exit $RC, must name $what)"; fi
}
says() { # name, text the last output must hold
  if grep -qF -- "$2" <<<"$OUT"; then ok "$1"; else bad "$1 (no '$2')"; fi
}

accepts "the defaults"
says "  the fixture only" "policy: --allow deskhand-fixture --risky deny"
says "  the default screen" "screen: 1280x800x24"
says "  the fixture is started" "fixture: started"
accepts "another screen" DESKHAND_SANDBOX_SCREEN=1920x1080x16
accepts "no fixture" DESKHAND_SANDBOX_FIXTURE=0
says "  and it says so" "fixture: not started"
accepts "two apps" "DESKHAND_SANDBOX_ALLOW=deskhand-fixture, myapp"
says "  as given" "--allow deskhand-fixture, myapp --risky deny"

refuses "a screen with no depth" DESKHAND_SANDBOX_SCREEN DESKHAND_SANDBOX_SCREEN=1280x800
refuses "a screen that is not numbers" DESKHAND_SANDBOX_SCREEN "DESKHAND_SANDBOX_SCREEN=1280x800x24 -ac"
refuses "a depth Xvfb has not" DESKHAND_SANDBOX_SCREEN DESKHAND_SANDBOX_SCREEN=1280x800x12
refuses "a tiny screen" DESKHAND_SANDBOX_SCREEN DESKHAND_SANDBOX_SCREEN=8x8x24
refuses "a fixture switch that is not 0 or 1" DESKHAND_SANDBOX_FIXTURE DESKHAND_SANDBOX_FIXTURE=no
refuses "an allow-list of blanks" DESKHAND_SANDBOX_ALLOW "DESKHAND_SANDBOX_ALLOW= "
refuses "an empty entry in the allow-list" DESKHAND_SANDBOX_ALLOW "DESKHAND_SANDBOX_ALLOW=deskhand-fixture,,myapp"
refuses "a control character in the allow-list" DESKHAND_SANDBOX_ALLOW "DESKHAND_SANDBOX_ALLOW=$(printf 'a\tb')"
refuses "an empty entry in the wait list" DESKHAND_SANDBOX_WAIT "DESKHAND_SANDBOX_WAIT=myapp, ,other"
refuses "a newline in the wait list" DESKHAND_SANDBOX_WAIT "DESKHAND_SANDBOX_WAIT=$(printf 'my\napp')"

# start scripts: executable regular files in name order; anything else is named and skipped
d="$tmp/start.d"
mkdir -p "$d/a-folder"
printf '#!/bin/sh\n' >"$d/20-second"; printf '#!/bin/sh\n' >"$d/10-first"; printf '#!/bin/sh\n' >"$d/30-not-executable"
chmod +x "$d/20-second" "$d/10-first"
OUT=$(env -i PATH="$PATH" DESKHAND_SANDBOX_START_DIR="$d" "DESKHAND_SANDBOX_WAIT= myapp ,other app" bash "$ENTRY" config 2>&1); RC=$?
if [ "$RC" = 0 ]; then ok "a start folder"; else bad "a start folder (exit $RC)"; fi
first=$(grep -n '10-first' <<<"$OUT" | head -1 | cut -d: -f1); second=$(grep -n '20-second' <<<"$OUT" | head -1 | cut -d: -f1)
if [ -n "$first" ] && [ -n "$second" ] && [ "$first" -lt "$second" ]; then ok "  its scripts, in name order"; else bad "  its scripts, in name order"; fi
says "  a file that is not executable is named as skipped" "skipped $d/30-not-executable"
says "  a folder is named as skipped" "skipped $d/a-folder"
if grep -q '^  .*30-not-executable' <<<"$OUT"; then bad "  and is not listed to start"; else ok "  and is not listed to start"; fi
says "  the wait list, trimmed" "$(printf 'wait for:\n  myapp\n  other app')"
printf 'x' >"$tmp/a-file"
refuses "a start folder that is a file" "is not a directory" DESKHAND_SANDBOX_START_DIR="$tmp/a-file"

# config starts nothing: no display, no deskhand (they are not on this PATH at all)
config
if [ "$RC" = 0 ] && ! grep -qiE 'starting the desktop|did not come up' <<<"$OUT"; then ok "config starts nothing"; else bad "config starts nothing"; fi

if [ "$fail" = 0 ]; then echo "ALL ENTRYPOINT CHECKS PASSED"; else echo "SOME ENTRYPOINT CHECKS FAILED"; fi
exit $fail
