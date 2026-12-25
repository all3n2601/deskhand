# syntax=docker/dockerfile:1
#
# "Computer in a box" (roadmap R7.5, R8.3): a virtual X display, a window manager, the session D-Bus and the
# AT-SPI accessibility bus, a GTK test app, and the `deskhand` binary built from this checkout, so an agent
# works in a sandbox and not on the person's machine. Linux and X11 only (see docs/sandbox.md).
#
# Build from the repository root:   docker build -f docker/Dockerfile -t deskhand-sandbox .
# Run:                              see docs/sandbox.md
#
# The base images are pinned by digest (the multi-arch index, so amd64 and arm64 both work). Bump both
# deliberately: `docker buildx imagetools inspect debian:bookworm-slim` shows the current digest.
ARG RUST_IMAGE=rust:1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d
ARG DEBIAN_IMAGE=debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c

# ---- build: the deskhand binary, from this repository, with Cargo.lock as reviewed ----
FROM ${RUST_IMAGE} AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p deskhand-cli --bin deskhand \
    && install -D -m 0755 target/release/deskhand /out/deskhand

# ---- runtime ----
FROM ${DEBIAN_IMAGE}

# Lets a registry that supports it tie the image to the MCP registry entry (npm/server.json). Nothing is
# published from this repository, so this is only a label until someone publishes an image.
LABEL io.modelcontextprotocol.server.name="io.github.all3n2601/deskhand" \
      org.opencontainers.image.title="deskhand sandbox" \
      org.opencontainers.image.description="deskhand with a virtual X display, a window manager, D-Bus, AT-SPI, tesseract and GTK fixture apps" \
      org.opencontainers.image.source="https://github.com/all3n2601/deskhand" \
      org.opencontainers.image.licenses="Apache-2.0"

# tini: PID 1 that reaps the display, bus and window-manager processes. xdotool: the synthetic input the Linux
# backend uses. libatk-adaptor and the Atspi typelib: the same accessibility stack as the `linux-atspi` CI job.
# fonts-dejavu-core: without a font a GTK window has no text to read. gir1.2-gtk-4.0: the second toolkit the smoke test
# drives (the GTK4 fixture of the `linux-atspi-toolkits` job). tesseract-ocr with its English data: what the `ocr` tool
# runs on Linux (an optional program, found on PATH; nothing is linked), pinned to the bookworm versions: bump them with
# the base image's digest (`apt-cache policy tesseract-ocr tesseract-ocr-eng tesseract-ocr-osd` in that image).
ARG TESSERACT_VERSION=5.3.0-2
ARG TESSDATA_VERSION=1:4.1.0-2
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        tini dbus at-spi2-core libatk-adaptor \
        xvfb x11-utils xdotool openbox \
        python3 python3-gi gir1.2-gtk-3.0 gir1.2-gtk-4.0 gir1.2-atspi-2.0 fonts-dejavu-core \
        "tesseract-ocr=${TESSERACT_VERSION}" "tesseract-ocr-eng=${TESSDATA_VERSION}" "tesseract-ocr-osd=${TESSDATA_VERSION}" \
    && rm -rf /var/lib/apt/lists/*

# A non-root user with no login shell and no password. The audit directory is a volume so it stays writable
# when the container runs with a read-only root file system.
# /etc/deskhand-sandbox/start.d: where an image FROM this one puts the scripts that start its own apps (entrypoint.sh,
# docs/sandbox.md); root's, so the agent cannot add one at run time.
RUN useradd --uid 10001 --user-group --no-create-home --home-dir /tmp/home --shell /usr/sbin/nologin agent \
    && install -d -o agent -g agent -m 0700 /var/lib/deskhand \
    && install -d -m 0755 /etc/deskhand-sandbox/start.d

COPY --from=build /out/deskhand /usr/local/bin/deskhand
# The fixture is the one CI already drives (.github/workflows/ci.yml, job linux-atspi): one copy, not two.
COPY --chmod=0755 ci/linux/fixture.py /opt/deskhand/fixture.py
# The GTK4 fixture of the toolkit matrix (ci/linux/toolkits/gtk4.py), the smoke test's second toolkit.
COPY --chmod=0755 ci/linux/toolkits/gtk4.py /opt/deskhand/fixture-gtk4.py
COPY --chmod=0755 docker/entrypoint.sh /usr/local/bin/deskhand-sandbox
COPY --chmod=0755 docker/smoke.sh /usr/local/lib/deskhand/smoke.sh
COPY --chmod=0755 docker/mcp_smoke.py /usr/local/lib/deskhand/mcp_smoke.py

# Everything that is written at run time goes under /tmp (a tmpfs with --read-only) or /var/lib/deskhand (the
# audit log). These are also what `docker exec <container> deskhand ...` needs to reach the same display, buses
# and daemon socket.
ENV HOME=/tmp/home \
    XDG_RUNTIME_DIR=/tmp/runtime \
    DISPLAY=:99 \
    DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/runtime/bus \
    DESKHAND_SOCKET=/tmp/runtime/deskhand.sock \
    DESKHAND_AUDIT=/var/lib/deskhand/audit.jsonl \
    NO_AT_BRIDGE=0 \
    GNOME_ACCESSIBILITY=1 \
    GTK_A11Y=atspi \
    GSETTINGS_BACKEND=memory

USER agent
VOLUME ["/var/lib/deskhand"]
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/deskhand-sandbox"]
# The MCP server on stdio, for `docker run -i`.
CMD ["mcp"]
