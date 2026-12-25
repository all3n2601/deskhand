#!/bin/sh
# R2.10: the toolkit matrix on other toolkit versions than the CI runner's (ubuntu-latest, Ubuntu 26.04 in December 2026:
# GTK 4.22, Qt 6.10): GTK 4.18, Qt 6.8 and Qt 5.15.15 from Debian trixie, in a container on the runner, never on a person's
# desktop. Qt 5 never registers there either (the window never maps), so CI runs gtk4 and qt6 only. Same fixtures, same driver, same benchmark as
# ci/linux-atspi-toolkits.sh, which runs inside the container under its own Xvfb, D-Bus session and AT-SPI bus.
# The deskhand binary is the one the job built on the runner (Ubuntu 24.04, glibc 2.39; trixie has 2.41).
# Usage, from the repository root after `cargo build -p deskhand-cli`:  sh ci/linux/trixie-toolkits.sh gtk3|gtk4|qt6|qt5
set -eu
TK=${1:?usage: trixie-toolkits.sh gtk3|gtk4|qt6|qt5}
# debian:trixie, the multi-arch index, pinned by digest: bump it deliberately (the registry's manifest for debian:trixie)
BASE=debian:trixie@sha256:db311a288aef4e4e0a3c2c1de9a948150774c7a16ac449fc117c899faff8902c
IMAGE=deskhand-trixie-toolkits:ci

# one image for every step of the job: the packages are installed once
if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
  docker build -q -t "$IMAGE" - <<EOF
FROM $BASE
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \\
      at-spi2-core dbus dbus-x11 xvfb xauth x11-utils openbox procps fonts-dejavu-core \\
      python3 python3-gi gir1.2-gtk-3.0 gir1.2-gtk-4.0 gir1.2-atspi-2.0 libatk-adaptor \\
      python3-pyqt6 python3-pyqt5 libxcb-cursor0 \\
    && rm -rf /var/lib/apt/lists/*
EOF
fi
docker run --rm -v "$PWD:/w" -w /w -e TOOLKIT_VARIANT=trixie -e CACHE_BENCH_SIZES -e CACHE_BENCH_PASSES "$IMAGE" \
  sh -c 'echo "=== image: $(. /etc/os-release; echo "$PRETTY_NAME")"; dbus-run-session -- xvfb-run -a -s "-screen 0 1280x1024x24" sh ci/linux-atspi-toolkits.sh "$1"' \
  sh "$TK"
