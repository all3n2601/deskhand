#!/bin/sh
# Assemble a loadable extension directory:  extension/build.sh chrome|firefox  [outdir]
# then load it unpacked (chrome://extensions > Developer mode > Load unpacked, or about:debugging).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
target=${1:?usage: build.sh chrome|firefox [outdir]}
out=${2:-"$here/dist/$target"}
case "$target" in chrome|firefox) ;; *) echo "unknown target $target" >&2; exit 2 ;; esac
rm -rf "$out"; mkdir -p "$out"
cp "$here/manifest.$target.json" "$out/manifest.json"
cp "$here/background.js" "$here/content.js" "$here/prompt.html" "$here/prompt.js" "$out/"
if [ "$target" = chrome ]; then
  cp "$here/options.html" "$here/options.js" "$out/"
fi
echo "$out"
