#!/bin/sh
# The live check kit, in one sitting: builds deskhand (and the browser host), finds Chrome for Testing in Playwright's cache,
# then runs `deskhand selftest`, which does the rest (docs/live-checks.md).
#
#   scripts/live-check.sh                      every check; asks before each step that takes the front
#   scripts/live-check.sh --no-foreground      everything but the pointer steps
#   scripts/live-check.sh --only R1.2,R4.3     just these (check ids or roadmap rows)
#   scripts/live-check.sh --list               what it would run, and the roadmap row of each
#
# Any argument goes to `deskhand selftest` as it is. Environment:
#   DESKHAND_RESULTS   where the evidence and summary.md go (default ./deskhand-selftest-results; resumable)
#   DESKHAND_CHROME    a Chrome for Testing binary (default: the newest in ~/Library/Caches/ms-playwright)
#   DESKHAND_NO_BUILD  set to 1 to use target/debug/deskhand as it is
#
# Safety, in short: a scratch TextEdit document and a scratch Finder folder in a temp directory the kit makes and removes, a
# private daemon on its own socket and audit log (never your daemon or your MCP registrations), a throwaway headless Chrome
# for Testing profile for the browser checks (never your Chrome, Zen or Firefox, and never extension/test/firefox.mjs), a
# refusal to start while TextEdit runs or while the front app is not your terminal, the front app read before and after
# every check, and a question before every step that moves the pointer. It prints the cleanup it did.
set -eu

here="$(cd "$(dirname "$0")/.." && pwd)"
cd "$here"

if [ "$(uname -s)" != "Darwin" ]; then
  echo "the live check kit runs on macOS only" >&2
  exit 2
fi

if [ "${DESKHAND_NO_BUILD:-0}" != "1" ]; then
  echo "building deskhand and the browser host (cargo build -p deskhand-cli)..." >&2
  cargo build -p deskhand-cli >&2
fi
bin="$here/target/debug/deskhand"
if [ ! -x "$bin" ]; then
  echo "no $bin: build it first (cargo build -p deskhand-cli)" >&2
  exit 2
fi

# Chrome for Testing from Playwright's cache, for the browser checks (they skip themselves without it)
if [ -z "${DESKHAND_CHROME:-}" ]; then
  cache="$HOME/Library/Caches/ms-playwright"
  # a glob, never `ls` in a $(...): paths with spaces stay whole. The glob comes sorted, so the last match is the newest build
  found=""
  for d in "$cache"/chromium-[0-9]*; do
    [ -e "$d" ] || continue
    for arch in chrome-mac-arm64 chrome-mac chrome-mac-x64; do
      c="$d/$arch/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
      if [ -x "$c" ]; then found="$c"; break; fi
    done
  done
  if [ -n "$found" ]; then DESKHAND_CHROME="$found"; fi
fi
if [ -n "${DESKHAND_CHROME:-}" ]; then
  export DESKHAND_CHROME
  # the in-page scripts (run.mjs, captcha.mjs) take a Chromium from this one
  export DESKHAND_CHROMIUM="${DESKHAND_CHROMIUM:-$DESKHAND_CHROME}"
  echo "browser checks: $DESKHAND_CHROME (headless, throwaway profile)" >&2
else
  echo "no Chrome for Testing found (npx playwright install chromium, or set DESKHAND_CHROME): the browser checks will be skipped" >&2
fi
export DESKHAND_BIN="$bin"

results="${DESKHAND_RESULTS:-$here/deskhand-selftest-results}"
exec "$bin" selftest --results "$results" --repo "$here" "$@"
