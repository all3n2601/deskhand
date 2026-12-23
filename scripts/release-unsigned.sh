#!/bin/bash
# Build and package the UNSIGNED Linux x86_64 and Windows x86_64 release files.
#
# Usage: scripts/release-unsigned.sh <linux|windows> <build|package>
#   build    compile for this machine and copy the two binaries into dist/stage (runs cargo; needs no secrets).
#            Run it on a Linux x86_64 host for `linux` and on a Windows x86_64 host (Git Bash) for `windows`.
#   package  check what is in dist/stage and pack it (runs no build tooling, needs no secrets, runs on any
#            Linux host with tar, gzip, zip, file and sha256sum, plus dpkg-deb for `linux`):
#              linux    dist/deskhand-<version>-linux-x86_64-unsigned.tar.gz and
#                       dist/deskhand-<version>-linux-amd64-unsigned.deb, each with a .sha256
#              windows  dist/deskhand-<version>-windows-x86_64-unsigned.zip, with a .sha256
#
# Nothing here signs anything. A Linux detached signature is made by the workflow's sign-linux job, beside these
# files, which are not changed; Windows signing (Authenticode) is the workflow's sign-windows job, which signs the
# two .exe files BEFORE this script packs them. Every file name says "unsigned" so it can never pass for a signed
# release (on macOS that is deskhand-<version>-macos.zip, scripts/release-macos.sh), with one exception:
#   DESKHAND_WINDOWS_SIGNED=1  (windows package only) says the .exe files in dist/stage were signed. The script
#            then refuses to pack unless both carry an Authenticode certificate table (checked in the PE header),
#            names the zip deskhand-<version>-windows-x86_64.zip and writes SIGNED.txt instead of UNSIGNED.txt.
#            It does not check that the signature is valid or trusted: signtool did that in sign-windows.
# See docs/releasing.md.
#
# CI runs build and package in separate jobs, so code from the build never runs where the packaging happens.
# What arrives from the build job is data: the version is read from the checked-out source and held to a
# strict pattern; only the two expected binaries may be in the staging folder, as plain files (no symlinks)
# that are real x86-64 executables of the right kind (ELF, or PE32+ for Windows); stale output is removed.
# The archives are made the same way every time (sorted names, owner 0, a fixed timestamp from the commit,
# gzip without a name or time), so the same binaries give the same archive.
set -euo pipefail
cd "$(dirname "$0")/.."
# zip stores local times; the archives must not depend on the machine's zone.
export TZ=UTC

PLATFORM="${1:-}"
MODE="${2:-}"
case "$PLATFORM" in linux|windows) ;; *) echo "usage: $0 <linux|windows> <build|package>" >&2; exit 2;; esac
case "$MODE" in build|package) ;; *) echo "usage: $0 <linux|windows> <build|package>" >&2; exit 2;; esac
SIGNED=""
case "${DESKHAND_WINDOWS_SIGNED:-}" in
  "") ;;
  1) [ "$PLATFORM" = windows ] || { echo "DESKHAND_WINDOWS_SIGNED applies to the windows package only" >&2; exit 2; }; SIGNED=1 ;;
  *) echo "DESKHAND_WINDOWS_SIGNED must be 1 or unset" >&2; exit 2 ;;
esac

EXT=""; [ "$PLATFORM" = windows ] && EXT=".exe"
BINS=(deskhand"$EXT" deskhand-browser-host"$EXT")
OUT="dist/stage"

build() {
  rm -rf dist && mkdir -p "$OUT"
  cargo build --release --locked -p deskhand-cli
  for b in "${BINS[@]}"; do cp "target/release/$b" "$OUT/$b"; done
}

die() { echo "refusing to package: $*" >&2; exit 1; }

# Sets VERSION and EPOCH, and checks dist/stage before anything is packed.
check_stage() {
  # Read (not executed) from the checked-out source, as scripts/release-macos.sh does: X.Y.Z with an optional
  # pre-release (-rc.1); the same pattern as scripts/check-versions.mjs and npm/lib/targets.js.
  VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' crates/cli/Cargo.toml | head -1)"
  local version_re='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$'
  [[ "$VERSION" =~ $version_re ]] || die "version '$VERSION' is not a plain version number"
  [ ! -L dist ] || die "dist must not be a symlink"
  [ ! -L "$OUT" ] || die "$OUT must not be a symlink"
  [ -d "$OUT" ] || die "nothing to package: run the build step first"
  local expected extra
  expected=(-name "${BINS[0]}" -o -name "${BINS[1]}")
  extra="$(find "$OUT" -mindepth 1 ! \( "${expected[@]}" \) | head -3)"
  [ -z "$extra" ] || die "unexpected files in $OUT: $extra"
  local want
  if [ "$PLATFORM" = linux ]; then want='ELF 64-bit LSB.*x86-64'; else want='PE32\+ executable.*x86-64'; fi
  for b in "${BINS[@]}"; do
    [ -f "$OUT/$b" ] && [ ! -L "$OUT/$b" ] || die "$b is missing or not a regular file"
    [ -s "$OUT/$b" ] || die "$b is empty"
    local kind
    kind="$(file -b "$OUT/$b")"
    [[ "$kind" =~ $want ]] || die "$b is not an x86-64 ${PLATFORM} executable (file says: $kind)"
  done
  # The commit time stamps every file in the archives, so they do not depend on when the job ran. A pushed
  # tag, a branch and a dry run all have a commit; the checkout is the trusted one, not the build's output.
  EPOCH="$(git log -1 --format=%ct)"
  [[ "$EPOCH" =~ ^[0-9]+$ ]] || die "cannot read the commit time"
  if [ -n "$SIGNED" ]; then
    local b
    for b in "${BINS[@]}"; do has_certificate_table "$OUT/$b" || die "$b carries no Authenticode signature (no certificate table in its PE header), but DESKHAND_WINDOWS_SIGNED=1"; done
  fi
  # Remove only what an earlier run of this script made (either name); anything else in dist is left alone.
  find dist -maxdepth 1 -type f \( -name "deskhand-*-${PLATFORM}-*-unsigned.*" -o -name "deskhand-*-${PLATFORM}-x86_64.zip*" \) -delete
}

# True when a PE32+ file has a non-empty certificate table (data directory 4): where Authenticode puts its
# signature. Reads the header with od; no tools beyond coreutils.
has_certificate_table() {
  local f="$1" pe size
  pe=$(( $(od -An -t u4 -j 60 -N 4 "$f" | tr -d ' ') ))
  [ "$(od -An -t x1 -j "$pe" -N 4 "$f" | tr -d ' \n')" = 50450000 ] || return 1   # "PE\0\0"
  # optional header starts 24 bytes into the PE header; PE32+ data directories start 112 bytes into it; entry 4,
  # 8 bytes each, is 4 bytes of file offset then 4 bytes of size.
  size=$(( $(od -An -t u4 -j $(( pe + 24 + 112 + 4 * 8 + 4 )) -N 4 "$f" | tr -d ' ') ))
  [ "$size" -gt 0 ]
}

notice() {
  if [ -n "$SIGNED" ]; then
    cat <<EOF
deskhand $VERSION for $PLATFORM x86_64: the .exe files are signed with Authenticode.

$1
Check the .sha256 file against the archive, and run \`deskhand doctor\`, before relying on it.
EOF
  else
    cat <<EOF
deskhand $VERSION for $PLATFORM x86_64: UNSIGNED build, not for distribution.

This was built and packaged by CI without any signing. $1
Check the .sha256 file against the archive, and run \`deskhand doctor\`, before relying on it.
EOF
  fi
}

# A clean working folder with the two binaries, the licence files and the notice, all stamped with $EPOCH.
# $1 = folder name, $2 = notice sentence about what is missing
assemble() {
  local name="$1"
  rm -rf "dist/work" && mkdir -p "dist/work/$name"
  for b in "${BINS[@]}"; do install -m 0755 "$OUT/$b" "dist/work/$name/$b"; done
  install -m 0644 LICENSE "dist/work/$name/LICENSE"
  install -m 0644 NOTICE "dist/work/$name/NOTICE"
  local notice_file=UNSIGNED.txt
  [ -z "$SIGNED" ] || notice_file=SIGNED.txt
  notice "$2" > "dist/work/$name/$notice_file"
  chmod 0644 "dist/work/$name/$notice_file"
  find "dist/work/$name" -exec touch -h -d "@$EPOCH" {} +
}

checksum() { ( cd dist && sha256sum "$1" > "$1.sha256" ); }

package_linux() {
  local name="deskhand-$VERSION-linux-x86_64-unsigned"
  assemble "$name" "Linux packages have no signature in this pipeline (a release would need its own, for example a signed apt repository)."
  local tgz="dist/$name.tar.gz"
  ( cd dist/work && tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$EPOCH" --format=gnu -cf - "$name" ) | gzip -n -9 > "$tgz"
  checksum "$(basename "$tgz")"
  echo "built $tgz (UNSIGNED: not for distribution)"

  # The .deb: both binaries in /usr/bin, because `deskhand browser install` looks for the browser host next
  # to the deskhand executable. dpkg-deb clamps file times to SOURCE_DATE_EPOCH and writes no timestamps of
  # its own; --root-owner-group makes every file root's; xz is fixed so the compressor default cannot change.
  local debver="${VERSION//-/\~}"   # 0.1.0-rc.1 sorts before 0.1.0 in Debian only as 0.1.0~rc.1
  local deb="dist/deskhand-$VERSION-linux-amd64-unsigned.deb"
  local root="dist/work/deb"
  rm -rf "$root" && mkdir -p "$root/DEBIAN" "$root/usr/bin" "$root/usr/share/doc/deskhand"
  for b in "${BINS[@]}"; do install -m 0755 "$OUT/$b" "$root/usr/bin/$b"; done
  install -m 0644 LICENSE "$root/usr/share/doc/deskhand/copyright"
  install -m 0644 NOTICE "$root/usr/share/doc/deskhand/NOTICE"
  notice "Linux packages have no signature in this pipeline." > "$root/usr/share/doc/deskhand/UNSIGNED.txt"
  chmod 0644 "$root/usr/share/doc/deskhand/UNSIGNED.txt"
  local size
  size="$(du -sk "$root/usr" | cut -f1)"
  cat > "$root/DEBIAN/control" <<EOF
Package: deskhand
Version: $debver
Architecture: amd64
Maintainer: deskhand contributors <noreply@users.noreply.github.com>
Section: utils
Priority: optional
Installed-Size: $size
Depends: libc6 (>= 2.35), libgcc-s1
Homepage: https://github.com/all3n2601/deskhand
Description: deskhand desktop-control server (UNSIGNED CI build, not for distribution)
 Lets an AI agent read and operate desktop apps through the accessibility tree.
 This package comes from an unsigned CI build; nothing about it is signed.
EOF
  chmod 0644 "$root/DEBIAN/control"
  find "$root" -exec touch -h -d "@$EPOCH" {} +
  SOURCE_DATE_EPOCH="$EPOCH" dpkg-deb --root-owner-group -Zxz --build "$root" "$deb" >/dev/null
  checksum "$(basename "$deb")"
  echo "built $deb (UNSIGNED: not for distribution)"
  dpkg-deb --info "$deb" | sed -n '1,/^ Description/p'
  dpkg-deb --contents "$deb"
}

package_windows() {
  local name="deskhand-$VERSION-windows-x86_64-unsigned" sentence="The .exe files carry no Authenticode signature, so Windows SmartScreen warns before running them. Windows signing needs a certificate that is not set up (docs/releasing.md)."
  if [ -n "$SIGNED" ]; then
    name="deskhand-$VERSION-windows-x86_64"
    sentence="Both were signed in the release workflow (signtool, SHA-256, RFC 3161 timestamp) before they were packed; the zip itself is not signed."
  fi
  assemble "$name" "$sentence"
  local zip="dist/$name.zip"
  # -X drops extra file attributes and times, -D adds no directory entries; the names are given in sorted order.
  ( cd dist/work && find "$name" -type f | LC_ALL=C sort | zip -X -D -q "../../$zip" -@ )
  checksum "$(basename "$zip")"
  if [ -n "$SIGNED" ]; then echo "built $zip (the .exe files carry an Authenticode signature)"; else echo "built $zip (UNSIGNED, no Authenticode signature: not for distribution)"; fi
  unzip -l "$zip"
}

package() {
  check_stage
  case "$PLATFORM" in linux) package_linux ;; windows) package_windows ;; esac
  rm -rf dist/work
  for b in "${BINS[@]}"; do echo "$b: $(file -b "$OUT/$b")"; done
}

case "$MODE" in
  build) build ;;
  package) package ;;
esac
