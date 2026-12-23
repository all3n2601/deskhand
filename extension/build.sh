#!/bin/sh
# Assemble a deterministic extension directory and, when zip is installed, a zip archive:
#   extension/build.sh chrome|chrome-store|firefox [outdir]
# `chrome-store` is `chrome` with the manifest's pinned `key` removed (the Chrome Web Store assigns the extension its own
# id and refuses an upload whose manifest carries a key); it needs node. `chrome` keeps the key so unpacked loads and the
# native-host manifest agree on one id.
# Load the unpacked directory (chrome://extensions > Developer mode > Load unpacked, or about:debugging)
# or upload <outdir>.zip (default: extension/dist/<target>.zip).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
target=${1:?usage: build.sh chrome|chrome-store|firefox [outdir]}
out=${2:-"$here/dist/$target"}
case "$target" in chrome|chrome-store|firefox) ;; *) echo "unknown target $target" >&2; exit 2 ;; esac

rm -rf "$out"
mkdir -p "$out"
family=${target%-store}
case "$target" in
  chrome-store)
    # Same bytes as the chrome manifest minus "key", written the same way every time.
    node -e 'const fs=require("fs");const m=JSON.parse(fs.readFileSync(process.argv[1],"utf8"));delete m.key;fs.writeFileSync(process.argv[2],JSON.stringify(m,null,2)+"\n")' "$here/manifest.chrome.json" "$out/manifest.json" ;;
  *) cp "$here/manifest.$target.json" "$out/manifest.json" ;;
esac
cp "$here/background.js" "$here/content.js" "$here/prompt.html" "$here/prompt.js" "$out/"
if [ "$family" = chrome ]; then
  cp "$here/options.html" "$here/options.js" "$out/"
  sizes="16 32 48 128"
else
  sizes="48 96"
fi
mkdir "$out/icons"
for size in $sizes; do cp "$here/icons/icon-$size.png" "$out/icons/"; done

# Normalize permissions and mtimes before packing so consecutive builds produce identical zip hashes.
find "$out" -type d -exec chmod 0755 {} +
find "$out" -type f -exec chmod 0644 {} +
find "$out" -exec env TZ=UTC touch -t 202001010000 {} +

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
