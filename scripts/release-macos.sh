#!/bin/bash
# Build, sign and (optionally) notarize the macOS binaries.
#
#   DESKHAND_SIGN_IDENTITY="Developer ID Application: Name (TEAMID)" \
#   DESKHAND_NOTARY_PROFILE=deskhand-notary \
#   scripts/release-macos.sh
#
# DESKHAND_SIGN_IDENTITY   what `security find-identity -v -p codesigning` prints. "-" signs ad hoc, which
#                          only proves the script works; such a build is not for distribution.
# DESKHAND_NOTARY_PROFILE  a keychain profile made once with `xcrun notarytool store-credentials`.
#                          Unset = sign but do not notarize.
# DESKHAND_UNIVERSAL=0     build only for this machine's architecture (default: arm64 + x86_64 in one file).
#
# Usage: scripts/release-macos.sh [build|sign|package|all]   (default: all)
#   build    compile and join the binaries into dist/stage (runs cargo; needs no secrets)
#   sign     sign, zip and notarize what is in dist/stage (runs no build tooling; needs the secrets)
#   package  zip what is in dist/stage WITHOUT signing it, after the same checks as sign (no secrets, no
#            build tooling); the name says unsigned, so it can never pass for the signed zip
# CI runs build and sign in separate jobs so code from the build never runs where the signing key is.
#
# Output: dist/deskhand-<version>-macos.zip and its .sha256 (sign), or
#         dist/deskhand-<version>-macos-unsigned.zip and its .sha256 (package). See docs/releasing.md.
set -euo pipefail
cd "$(dirname "$0")/.."

MODE="${1:-all}"
case "$MODE" in build|sign|package|all) ;; *) echo "usage: $0 [build|sign|package|all]" >&2; exit 2;; esac
BINS=(deskhand deskhand-browser-host)
OUT="dist/stage"

build() {
  rm -rf dist && mkdir -p "$OUT"
  if [ "${DESKHAND_UNIVERSAL:-1}" = "1" ]; then
    for t in aarch64-apple-darwin x86_64-apple-darwin; do
      rustup target add "$t" >/dev/null
      cargo build --release --locked -p deskhand-cli --target "$t"
    done
    for b in "${BINS[@]}"; do
      lipo -create -output "$OUT/$b" "target/aarch64-apple-darwin/release/$b" "target/x86_64-apple-darwin/release/$b"
    done
  else
    cargo build --release --locked -p deskhand-cli
    for b in "${BINS[@]}"; do cp "target/release/$b" "$OUT/$b"; done
  fi
}

# Sets VERSION and checks dist/stage before anything is signed or zipped.
check_stage() {
  local what="$1"  # sign or package, for the refusal message
  die() { echo "refusing to $what: $*" >&2; exit 1; }
  # What arrives from the build job is data, not instructions. The version comes from the checked-out
  # source (read, not executed) and is held to a strict pattern; only the two expected binaries may be in
  # the staging folder, as plain Mach-O files; leftovers from an earlier run are removed.
  VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' crates/cli/Cargo.toml | head -1)"
  # X.Y.Z with an optional pre-release (-rc.1); the same pattern as scripts/check-versions.mjs and npm/lib/targets.js.
  local version_re='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$'
  [[ "$VERSION" =~ $version_re ]] || die "version '$VERSION' is not a plain version number"
  [ ! -L "$OUT" ] || die "$OUT must not be a symlink"
  [ -d "$OUT" ] || die "nothing to $what: run the build step first"
  extra="$(find "$OUT" -mindepth 1 ! -name deskhand ! -name deskhand-browser-host | head -3)"
  [ -z "$extra" ] || die "unexpected files in $OUT: $extra"
  for b in "${BINS[@]}"; do
    [ -f "$OUT/$b" ] && [ ! -L "$OUT/$b" ] || die "$b is missing or not a regular file"
    lipo -archs "$OUT/$b" >/dev/null 2>&1 || die "$b is not a Mach-O executable"
  done
  find dist -maxdepth 1 \( -name '*.zip' -o -name '*.sha256' \) -delete
}

sign() {
  IDENTITY="${DESKHAND_SIGN_IDENTITY:?set DESKHAND_SIGN_IDENTITY (use - for an ad-hoc test signature)}"
  check_stage sign
  # Hardened runtime and a secure timestamp are what notarization requires. The identifier is fixed so the
  # Accessibility and Screen Recording permissions a person grants stay attached across updates.
  for b in "${BINS[@]}"; do
    codesign --force --timestamp --options runtime --identifier "dev.deskhand.$b" --sign "$IDENTITY" "$OUT/$b"
    codesign --verify --strict --verbose=2 "$OUT/$b"
  done
  ZIP="dist/deskhand-$VERSION-macos.zip"
  ditto -c -k --keepParent "$OUT" "$ZIP"
  if [ -n "${DESKHAND_NOTARY_PROFILE:-}" ]; then
    if [ "$IDENTITY" = "-" ]; then echo "refusing to notarize an ad-hoc signature" >&2; exit 1; fi
    xcrun notarytool submit "$ZIP" --keychain-profile "$DESKHAND_NOTARY_PROFILE" --wait
    # A bare executable cannot carry a stapled ticket; Gatekeeper finds it online. Check it is accepted:
    spctl --assess --type execute --verbose=2 "$OUT/deskhand" || true
  else
    echo "signed, NOT notarized (DESKHAND_NOTARY_PROFILE is unset)" >&2
  fi
  ( cd dist && shasum -a 256 "$(basename "$ZIP")" > "$(basename "$ZIP").sha256" )
  echo "built $ZIP"
  codesign -dv --verbose=2 "$OUT/deskhand" 2>&1 | grep -E "Identifier|Authority|TeamIdentifier|flags|Timestamp" || true
}

# An unsigned zip for a dry run or for a release made without the signing secrets (docs/releasing.md). The
# binaries carry only the linker's ad-hoc signature: macOS warns before running them, and their
# Accessibility and Screen Recording grants do not survive an update.
package() {
  check_stage package
  ZIP="dist/deskhand-$VERSION-macos-unsigned.zip"
  ditto -c -k --keepParent "$OUT" "$ZIP"
  ( cd dist && shasum -a 256 "$(basename "$ZIP")" > "$(basename "$ZIP").sha256" )
  echo "built $ZIP (UNSIGNED, not notarized: not for distribution)"
  for b in "${BINS[@]}"; do echo "$b: $(lipo -archs "$OUT/$b")"; done
}

case "$MODE" in
  build) build ;;
  sign) sign ;;
  package) package ;;
  all) build; sign ;;
esac
