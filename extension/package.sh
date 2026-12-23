#!/bin/sh
# Build reproducible Chrome, Chrome Web Store (no pinned key) and Firefox extension packages, verify manifest versions match
# the workspace version and two consecutive builds give identical SHA-256 hashes, and print
# the SHA-256 of each zip in extension/dist/.
set -eu
here=$(cd "$(dirname "$0")" && pwd)

node "$here/test/package.mjs"
"$here/build.sh" chrome >/dev/null
"$here/build.sh" chrome-store >/dev/null
"$here/build.sh" firefox >/dev/null

hash_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

echo "chrome  $here/dist/chrome.zip  sha256:$(hash_of "$here/dist/chrome.zip")"
echo "chrome-store $here/dist/chrome-store.zip sha256:$(hash_of "$here/dist/chrome-store.zip")"
echo "firefox $here/dist/firefox.zip sha256:$(hash_of "$here/dist/firefox.zip")"
