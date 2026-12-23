# The sandbox image: a computer in a box

A container image with a virtual desktop and `deskhand`, so an agent works in a sandbox and not on your machine. Nothing it does can touch your own desktop, your files or your signed-in apps: it sees one fake display, with the windows you put on it.

What is in the image (`docker/Dockerfile`):

| Piece | What it is |
| --- | --- |
| Display | Xvfb, a virtual X11 screen (1280x800 by default), no TCP listener |
| Window manager | openbox, so a window can be the active one |
| Buses | a session D-Bus and the AT-SPI accessibility bus, switched on as a desktop's screen-reader setting would |
| App | the GTK3 fixture CI already drives (`ci/linux/fixture.py`: a name field, a password field, a notes view, a Save button): one copy, shared with the `linux-atspi` job |
| deskhand | the `deskhand` binary built from the same checkout, with `Cargo.lock` as reviewed |
| User | `agent` (uid 10001), no login shell, never root |

The base images are pinned by digest. The image is about 770 MB. **Nothing is published:** no job in this repository pushes it to a registry, so you build it yourself.

## Build

From the repository root (the build context is the whole checkout; `.dockerignore` keeps `target/` and `.git` out):

```sh
docker build -f docker/Dockerfile -t deskhand-sandbox .
```

The first build compiles deskhand inside the image, which takes a few minutes. The same Dockerfile builds for amd64 and arm64.

## Run it

The recommended flags, once, then the three ways to use it:

```sh
RUN_FLAGS="--network none --read-only --tmpfs /tmp:rw,noexec,nosuid,nodev,mode=1777 \
  --cap-drop ALL --security-opt no-new-privileges --pids-limit 512 --memory 2g"
```

| Flag | What it does |
| --- | --- |
| `--network none` | the container has no network at all (the default of this page: deskhand needs only unix sockets) |
| `--read-only` and `--tmpfs /tmp` | the root file system cannot be written; everything the desktop writes (sockets, caches) goes to a memory-backed `/tmp` that is gone with the container |
| `--cap-drop ALL`, `--security-opt no-new-privileges` | no Linux capabilities, and no way to gain any |
| `--pids-limit`, `--memory` | a runaway app cannot exhaust the host |

The audit log is in a volume (`/var/lib/deskhand`), so it stays writable with a read-only root. With `--rm` the volume goes with the container; mount a named one (`-v deskhand-audit:/var/lib/deskhand`) to keep it.

**1. An MCP server on stdio**, the way an MCP client starts a server (`-i` keeps stdin open; the container exits when the client disconnects):

```sh
docker run -i --rm $RUN_FLAGS deskhand-sandbox
```

```json
{
  "mcpServers": {
    "deskhand-sandbox": {
      "command": "docker",
      "args": ["run", "-i", "--rm", "--network", "none", "--read-only",
               "--tmpfs", "/tmp:rw,noexec,nosuid,nodev,mode=1777",
               "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
               "deskhand-sandbox"]
    }
  }
}
```

**2. A long-lived container with a daemon**, and clients that attach to it (sessions, leases and the audit log, as with a daemon on a real machine):

```sh
docker run -d --name box $RUN_FLAGS deskhand-sandbox daemon
docker exec -i box deskhand mcp --daemon          # an MCP server attached to the daemon
docker exec box deskhand tree deskhand-fixture --daemon
docker exec box deskhand audit --verify           # checks the audit log's hash chain
docker rm -f box
```

**3. A shell on the same desktop**, to look around or try things:

```sh
docker run -it --rm $RUN_FLAGS deskhand-sandbox bash
```

Run `deskhand-sandbox smoke` as the command to run the self-test (below).

## The default policy

The entrypoint (`docker/entrypoint.sh`) starts `deskhand mcp` or `deskhand daemon` with:

- `--allow deskhand-fixture`: only the fixture app. Any other window is `policy_blocked`, even one that is on the display.
- `--risky deny`: a press, perform, pointer click or menu choice on a control labelled Send, Delete, Buy, Pay, Submit and so on is refused (`risky_blocked`). This is a heuristic on the label, not a boundary ([trust.md](trust.md)).
- The deskhand defaults otherwise: the clipboard is off, a pointer action on an app that is not in front is refused, no `ask` rule (nobody is there to approve one).

To let the agent use another app, put it in the image and name it. The names are the ones `deskhand doctor` lists:

```sh
docker run -i --rm $RUN_FLAGS -e DESKHAND_SANDBOX_ALLOW=deskhand-fixture,myapp deskhand-sandbox
```

| Variable | Default | Effect |
| --- | --- | --- |
| `DESKHAND_SANDBOX_ALLOW` | `deskhand-fixture` | the `--allow` list |
| `DESKHAND_SANDBOX_FIXTURE` | `1` | `0` does not start the fixture app |
| `DESKHAND_SANDBOX_SCREEN` | `1280x800x24` | the virtual screen, `WxHxDepth` |

Starting your own app is yours to do (a `FROM deskhand-sandbox` image with the app installed and your own entrypoint that starts it after `deskhand-sandbox`'s desktop is up, or `docker exec -d`). That path is **not tested here**: only the fixture app is.

## The smoke test

```sh
docker run --rm $RUN_FLAGS -e DESKHAND_SMOKE_HARDENED=1 deskhand-sandbox smoke
```

`docker/smoke.sh` runs inside the container, through a deskhand daemon under the default policy. It lists the fixture app (`doctor`), reads its tree, types into a field and checks the write is verified, checks that a window the policy does not allow is `policy_blocked`, that a press on a button labelled Delete is `risky_blocked` and changes nothing, and that the audit log exists and holds no typed text. With `DESKHAND_SMOKE_HARDENED=1` it also checks that the container is not root, that its root is mounted read-only and that no network interface but loopback is up. It prints `ALL SANDBOX CHECKS PASSED` and exits 0, or names what failed. The `docker-sandbox` job in `.github/workflows/ci.yml` builds the image and runs exactly this, with these flags. In `smoke` mode, and only there, one extra test window (`smoke-risky`) is allowed so the risky gate can be seen.

## What this does and does not give you

- **It protects your machine from the agent, not the agent from a hostile app.** The container shares the host's kernel; it is not a virtual machine. The flags above close the common holes, but a kernel or runtime bug is out of reach of anything here. For code you do not trust at all, run the container inside a VM or a runtime such as gVisor.
- **The policy is deskhand's, in the container.** A client attached to the daemon cannot loosen it. Anyone who can `docker exec` into the container can run `deskhand` without the daemon, and so without the daemon's policy (the one-shot commands take their own flags). Whoever has Docker access to the container is its operator.
- **There is no network, so the agent cannot send anything out of the container, and an app inside cannot fetch anything.** If you turn the network on, the sandbox no longer stops what an app inside it does online.
- **Linux and X11 only.** The image runs on Linux hosts and in Docker Desktop's Linux VM on macOS and Windows, but the desktop in it is always X11 with the AT-SPI backend. **Wayland is not covered.** Windows and macOS apps cannot run in it; a Windows VM is not part of this image.
- **Only apps that publish AT-SPI.** The fixture (GTK3) does. A Qt, Electron, Java or Flutter app has to switch its accessibility on, and none of those was tried here.
- **No browser, no browser extension.** The `browser_*` tools need the extension in a real browser; the image has neither, so they are not available in it. Adding and testing one is future work.
- **Not run:** screenshots, OCR, zoom and the stop key in the container; synthetic input (`press_key`, `type_text`) beyond what the fixture check uses; arm64 and amd64 hosts other than the ones named below.
- **Nothing is pushed anywhere.** The MCP registry entry (`npm/server.json`) carries an OCI package for `ghcr.io/all3n2601/deskhand-sandbox:<version>`, but no image is behind it: the release workflow builds and smoke-tests the image on every run and pushes it only for a pushed `v*` tag when the repository variable `DESKHAND_PUSH_IMAGE` is `true` (unset, so off). Do not publish the registry entry before the image is public; the owner steps are in [releasing.md](releasing.md#the-sandbox-image-and-its-registry-entry-r83). The image carries the `io.modelcontextprotocol.server.name` label the registry checks (roadmap R8.3).

### What was run

The image was built and smoke-tested on Docker Desktop (arm64 Linux VM), with the flags above, and the MCP stdio mode and the daemon mode with `docker exec` were driven by hand. CI runs the build and the smoke test on `ubuntu-latest` (amd64) on every pull request. See the pull request that added this page for anything that was not run.
