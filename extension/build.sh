#!/bin/sh
# Assemble a deterministic extension directory and, when zip is installed, a zip archive:
#   extension/build.sh chrome|firefox [outdir]
# Load the unpacked directory (chrome://extensions > Developer mode > Load unpacked, or about:debugging)
# or upload <outdir>.zip (default: extension/dist/<target>.zip).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
target=${1:?usage: build.sh chrome|firefox [outdir]}
out=${2:-"$here/dist/$target"}
case "$target" in chrome|firefox) ;; *) echo "unknown target $target" >&2; exit 2 ;; esac

rm -rf "$out"
mkdir -p "$out"
cp "$here/manifest.$target.json" "$out/manifest.json"
cp "$here/background.js" "$here/content.js" "$here/prompt.html" "$here/prompt.js" "$out/"
if [ "$target" = chrome ]; then
  cp "$here/options.html" "$here/options.js" "$out/"
fi

# Normalize permissions and mtimes before packing so consecutive builds produce identical zip hashes.
chmod 0755 "$out"
chmod 0644 "$out"/*
TZ=UTC touch -t 202001010000 "$out" "$out"/*

out_abs=$(cd "$out" && pwd)
zip_abs="${out_abs}.zip"
rm -f "$zip_abs"

# The unpacked folder above is all "Load unpacked" (and extension/test/firefox.mjs) needs: without zip, say so and stop there.
if ! command -v zip >/dev/null 2>&1; then
  echo "warning: zip not found; skipped $zip_abs (install zip to build the archive)" >&2
  echo "$out"
  exit 0
fi

(
  cd "$out_abs"
  LC_ALL=C find . -type f | sed 's|^\./||' | LC_ALL=C sort | TZ=UTC zip -X -q -@ "$zip_abs"
)

if command -v sha256sum >/dev/null 2>&1; then
  sha=$(sha256sum "$zip_abs" | awk '{print $1}')
else
  sha=$(shasum -a 256 "$zip_abs" | awk '{print $1}')
fi

echo "$out"
echo "$zip_abs  sha256:$sha"
