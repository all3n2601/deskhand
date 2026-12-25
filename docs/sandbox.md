# The sandbox image: a computer in a box

A container image with a virtual desktop and `deskhand`, so an agent works in a sandbox and not on your machine. Nothing it does can touch your own desktop, your files or your signed-in apps: it sees one fake display, with the windows you put on it.

What is in the image (`docker/Dockerfile`):

| Piece | What it is |
| --- | --- |
| Display | Xvfb, a virtual X11 screen (1280x800 by default), no TCP listener |
| Window manager | openbox, so a window can be the active one |
| Buses | a session D-Bus and the AT-SPI accessibility bus, switched on as a desktop's screen-reader setting would |
| App | the GTK3 fixture CI already drives (`ci/linux/fixture.py`: a name field, a password field, a notes view, a Save button): one copy, shared with the `linux-atspi` job |
| Second app | the GTK4 fixture of the toolkit matrix (`ci/linux/toolkits/gtk4.py`: a 300-row list, a dialog), shared with the `linux-atspi-toolkits` job; the smoke test starts it, the default entrypoint does not. With bookworm's GTK 4.8 only its window is published over AT-SPI (see the smoke test) |
| OCR | `tesseract-ocr` 5.3.0 with its English data, pinned to the bookworm package versions: the program the `ocr` tool runs on Linux |
| deskhand | the `deskhand` binary built from the same checkout, with `Cargo.lock` as reviewed |
| User | `agent` (uid 10001), no login shell, never root |

The base images are pinned by digest. The `docker-sandbox` job prints its size on every run (the size `docker image inspect` reports, and the size of `docker save`, the image's uncompressed layers). **Nothing is published yet:** the release workflow can push it, but only for a pushed `v*` tag with a repository variable the owner has not set (see the end of this page), so today you build it yourself.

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

Run `deskhand-sandbox smoke` as the command to run the self-test (below), and `config` to check your settings: it prints the screen, the policy, the start scripts and the apps it would wait for, and starts nothing (no display, no app, no deskhand), exiting non-zero with the name of a setting that is not valid:

```sh
docker run --rm -e DESKHAND_SANDBOX_ALLOW=deskhand-fixture,myapp deskhand-sandbox config
```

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
| `DESKHAND_SANDBOX_SCREEN` | `1280x800x24` | the virtual screen, `WxHxDepth` (width and height of 3 to 5 digits, depth 8, 16, 24 or 32) |
| `DESKHAND_SANDBOX_WAIT` | (none) | apps, by the names `deskhand doctor` lists, to wait for (up to 40 s each) before deskhand starts |
| `DESKHAND_SANDBOX_START_DIR` | `/etc/deskhand-sandbox/start.d` | where the start scripts are (below); changed only by the entrypoint's own test |

Every setting is checked before anything starts: a screen that is not `WxHxDepth`, a fixture switch other than `0` or `1`, an empty entry or a control character in a list, or a start folder that is a file stops the container with the setting's name (`docker/test/entrypoint_test.sh` checks each, without Docker).

### Your own app

An image `FROM deskhand-sandbox` installs the app and puts a script that starts it in `/etc/deskhand-sandbox/start.d/`. Once the desktop is up, and before deskhand starts, the entrypoint starts every executable regular file there in the background, in name order (its output goes to the container's stderr, its stdin is `/dev/null`); a file there that is not executable, or a folder, is named on stderr and skipped. Name the app in `DESKHAND_SANDBOX_ALLOW` (or the agent cannot use it) and in `DESKHAND_SANDBOX_WAIT` (so the agent's first read finds it):

```dockerfile
FROM deskhand-sandbox
USER root
RUN apt-get update && apt-get install -y --no-install-recommends myapp && rm -rf /var/lib/apt/lists/*
USER agent
COPY --chmod=0755 start-myapp.sh /etc/deskhand-sandbox/start.d/50-myapp
```

```sh
#!/bin/sh
# start-myapp.sh: started by the sandbox's entrypoint once the desktop is up
exec myapp
```

```sh
docker run -i --rm $RUN_FLAGS -e DESKHAND_SANDBOX_ALLOW=deskhand-fixture,myapp -e DESKHAND_SANDBOX_WAIT=myapp my-sandbox
```

The folder is root's in the image, so the agent cannot add a script to it at run time (and with `--read-only` nothing can). The app must publish AT-SPI for deskhand to read it (see the limits below). `docker/test/own-app` is this, as a test: a GTK3 window started from `start.d`, which the `docker-sandbox` job builds on top of the image it just built and smoke-tests with `DESKHAND_SMOKE_OWN_APP` (below). Only that GTK3 window has run this way; no packaged app has been installed and tried.

## The smoke test

```sh
docker run --rm $RUN_FLAGS -e DESKHAND_SMOKE_HARDENED=1 deskhand-sandbox smoke
```

`docker/smoke.sh` runs inside the container, through a deskhand daemon under the default policy. It lists the fixture app (`doctor`), reads its tree, types into a field and checks the write is verified, checks that a window the policy does not allow is `policy_blocked`, that a press on a button labelled Delete is `risky_blocked` and changes nothing, and that the audit log exists and holds no typed text.

Then `docker/mcp_smoke.py` speaks MCP to `deskhand mcp --socket` (the path a client of the daemon takes) and checks, through the tools an agent calls:

| Check | How it is proved |
| --- | --- |
| `screenshot` | a PNG comes back, as large as the tool says, one pixel to a point, and as large as the X server says the window's client area is (`xwininfo`) |
| the picture follows the window | two pictures in a row have the same SHA-256; after `press` on Save (the fixture's status label changes) the SHA-256 differs and the size does not. The text cursor does not blink in the box (`gtk-cursor-blink=false`), so nothing else changes the picture |
| a window over the target is painted out | `smoke-other`, which the policy does not allow, is moved over the fixture; in the fixture's picture that rectangle is black (and was not before), and a `screenshot` or `ocr` of `smoke-other` itself is `policy_blocked` |
| `ocr` | what tesseract in the image reads from a test window that shows `DESKHAND SANDBOX` in 28-point type contains `SANDBOX` (a case-insensitive substring check, not an exact match), as `AXPixelText` entries. What it reads from the fixture's own 13-pixel text is printed, not checked |
| `press_key` | `activate_app` and `perform focus` on the Name field (which holds `Ada`), then `End`, `BackSpace` and `z`: `read_tree` reads `Adz` back. The keys go to the container's own Xvfb, through XTEST |
| a second toolkit | the GTK4 fixture is listed, its window is read and pictured. **Known gap:** Debian bookworm's GTK 4.8 publishes only the window over AT-SPI in the box (no children, even in a full read; seen in the `docker-sandbox` job), so its Save button, list and dialog are printed as `info` lines, not checked. The GTK 4.14 of the `linux-atspi-toolkits` job (Ubuntu) publishes the whole fixture. A newer GTK4 in the image (a later Debian base) should close this |

With `DESKHAND_SMOKE_HARDENED=1` it also checks that the container runs the way the flags above say:

| Check | Read from |
| --- | --- |
| not root | `id -u` |
| the root file system is read-only, `/tmp` is not executable | `/proc/mounts` |
| no network interface up but loopback, and no route | `/sys/class/net`, `/proc/net/route` |
| no capabilities (effective, permitted) and none that can be gained (bounding set) | `CapEff`, `CapPrm`, `CapBnd` in `/proc/self/status` |
| no new privileges | `NoNewPrivs: 1` in `/proc/self/status` |
| nothing listens on TCP (Xvfb has `-nolisten tcp`) | `/proc/net/tcp`, `/proc/net/tcp6` |
| the daemon's socket is `0600`, its folder `0700`, the audit log `0600` | `stat` |
| a process and a memory limit are set | `pids.max`, `memory.max` in `/sys/fs/cgroup` (cgroup v2); where the container cannot read them it says so and does not check |

With `DESKHAND_SMOKE_OWN_APP=<name>` it also checks an app a derived image started from `start.d`: listed, and read through the daemon with its button. It prints `ALL SANDBOX CHECKS PASSED` and exits 0, or names what failed. The `docker-sandbox` job in `.github/workflows/ci.yml` first checks the scripts without Docker (shellcheck, the entrypoint's settings through `config`), then builds the image and runs exactly this, with these flags, then again in the `docker/test/own-app` image. In `smoke` mode, and only there, three extra test windows are allowed: `smoke-risky` (so the risky gate can be seen), `smoke-ocr` and `deskhand-fixture-gtk4`.

## What this does and does not give you

- **It protects your machine from the agent, not the agent from a hostile app.** The container shares the host's kernel; it is not a virtual machine. The flags above close the common holes, but a kernel or runtime bug is out of reach of anything here. For code you do not trust at all, run the container inside a VM or a runtime such as gVisor.
- **The policy is deskhand's, in the container.** A client attached to the daemon cannot loosen it. Anyone who can `docker exec` into the container can run `deskhand` without the daemon, and so without the daemon's policy (the one-shot commands take their own flags). Whoever has Docker access to the container is its operator.
- **There is no network, so the agent cannot send anything out of the container, and an app inside cannot fetch anything.** If you turn the network on, the sandbox no longer stops what an app inside it does online.
- **Linux and X11 only.** The image runs on Linux hosts and in Docker Desktop's Linux VM on macOS and Windows, but the desktop in it is always X11 with the AT-SPI backend. **Wayland is not covered.** Windows and macOS apps cannot run in it; a Windows VM is not part of this image.
- **Only apps that publish AT-SPI.** The fixtures (GTK3 and GTK4) do. A Qt, Electron, Java or Flutter app has to switch its accessibility on, and none of those was tried in the image (Qt 6 and Electron are tried by the `linux-atspi-toolkits` job on the runner, not here).
- **Pictures on X11 come from the screen.** Linux has no way to read a covered window on its own without a compositing manager, so `screenshot` and `ocr` read the window's place on the screen. Windows stacked over it, and whatever lies outside the window's own frame and SHAPE region, are painted black, and the checks and the read run under a server grab. **Limit:** pixels the window has not painted yet are whatever was on the screen there before, which can be another app's: just after the window opened, or just after a window over it went away. deskhand gives a window it has not pictured before 400 ms from its first sighting, asks the window to repaint (`ClearArea` with exposures) and waits 150 ms before every read; an app that does not paint in that time (hung, slow) can still show stale pixels, so take pictures once the window has settled. The repaint request is visible: a window with a background of its own (xterm, Tk) is cleared and redrawn, which can flicker. With a compositing manager that sets `_NET_WM_CM_Sn` (GNOME or KDE on X11, picom), `screenshot` and `ocr` are refused (`unsupported`, and `ocr` says why); one that does not set it is not detected. The app a window belongs to is the process the X server knows for the window's client (X-Resource); only on a server without X-Resource is the window's own `_NET_WM_PID` taken, which any app can set to another's number. Reading the window's own pixmap through the Composite extension would lift the compositor refusal and the stale-pixel limit, and is not built. `zoom` is not built on Linux.
- **No browser, no browser extension** (decided, not forgotten; see below).
- **Not run:** zoom and the stop key in the container; `type_text` through keys (the fixture's fields take the accessibility route); arm64 and amd64 hosts other than the ones named below.
- **Nothing is pushed anywhere.** The MCP registry entry (`npm/server.json`) carries an OCI package for `ghcr.io/all3n2601/deskhand-sandbox:<version>`, but no image is behind it: the release workflow builds and smoke-tests the image on every run and pushes it only for a pushed `v*` tag when the repository variable `DESKHAND_PUSH_IMAGE` is `true` (unset, so off). Do not publish the registry entry before the image is public; the owner steps are in [releasing.md](releasing.md#the-sandbox-image-and-its-registry-entry-r83). The image carries the `io.modelcontextprotocol.server.name` label the registry checks (roadmap R8.3).

### Why there is no browser in this image

The `browser_*` tools work through deskhand's extension in a browser, a native-messaging host and the daemon's bridge. Putting that in the box would need: a browser (Debian's `chromium` with its libraries is roughly 300 MB installed, and Chrome for Testing is about as large and is not a Debian package, so it would need its own pinned download and checksum); the extension built (a Node build stage, or `extension/dist` copied in); the native-messaging manifest written into the agent's profile; the browser started with a throwaway `--user-data-dir`, the unpacked extension loaded (`--load-extension`, which Chromium honours and branded Chrome no longer does) and, for a headless run, `--headless=new`; a 127.0.0.1 fixture page; and `--browser-bridge` with `--allow-sites` naming only that page on the daemon. None of that needs a signed-in profile, but it would add roughly 300 MB to the image and a Node build stage to its build, for a path the `browser-e2e` job already drives end to end on every pull request (Chrome for Testing, the real extension, native host and daemon, 127.0.0.1 fixtures). So it is left out here. A browser image would be a separate `docker/Dockerfile.browser` `FROM deskhand-sandbox` with those pieces, its own smoke test (open a tab on the fixture page, `browser_read`, `browser_fill`, a `policy_blocked` site) and its own CI job, so the plain image stays small.

## Windows: notes for a sandbox VM (not built, not tested)

These are notes for whoever builds a Windows box. Nothing below exists in this repository or has been run.

A container cannot hold a Windows desktop with UI Automation the way this image holds an X11 one: Windows containers have no interactive session and no desktop. A Windows sandbox is a virtual machine. What it would need:

- **The VM.** Either *Windows Sandbox* (Windows 10/11 Pro or Enterprise; a throwaway VM started from a `.wsb` file, reset on every start) or a Hyper-V (or other hypervisor) VM made from a golden image. Windows Sandbox is the cheapest to start and is wiped by design; a Hyper-V VM allows a checkpoint to return to and runs on a server.
- **A golden image.** Windows with the apps the agent may use, `deskhand.exe` built from a reviewed checkout, the WinForms fixture the `windows-uia` job drives (`ci/windows`), a local non-administrator account that logs on automatically (UI Automation needs an interactive desktop session, so the agent's session must be logged on and unlocked, never on the secure desktop), and the OCR language capability (`Add-WindowsCapability -Online -Name 'Language.OCR~~~en-US~0.0.1.0'`, which `ocr` on Windows needs). Screen saver and lock screen off, so the desktop stays readable.
- **No host network.** In a `.wsb` file `<Networking>Disable</Networking>`; on Hyper-V no virtual switch, or an internal one with no route out. A client then reaches deskhand over a channel the hypervisor gives (Hyper-V sockets / `hvc`, or the Windows Sandbox mapped folder for files) rather than TCP; deskhand's daemon listens on an AF_UNIX socket inside the VM, so a small relay inside the VM would be needed. That relay is not written.
- **No host files.** No mapped folders other than one read-only folder for the agent's inputs, if any (`<MappedFolders>` with `<ReadOnly>true</ReadOnly>`); never the person's profile. Clipboard redirection off (`<ClipboardRedirection>Disable</ClipboardRedirection>`), audio and video input off, no vGPU unless an app needs it.
- **The same policy as here.** `deskhand daemon --allow <the fixture and the named apps> --risky deny`, started by a logon task in the agent's session, with the audit log on a disk that survives the session if it is to be kept.
- **The same smoke test, in PowerShell.** List the fixture, read it, a verified write, `policy_blocked` for an app that is not allowed, `risky_blocked` for Delete, `screenshot` and `ocr` of the fixture, `press_key` into a focused field, and a check that the VM has no route out.

Whether a person's own Windows machine needs this at all is the owner's call: the Windows backend already runs in the background without taking the front (R5.2), and a VM is about isolation from the person's files and accounts, not about input.

## What was run

The image was built and smoke-tested on Docker Desktop (arm64 Linux VM), with the flags above, and the MCP stdio mode and the daemon mode with `docker exec` were driven by hand. CI runs the build and the smoke test on `ubuntu-latest` (amd64) on every pull request. The screenshot, OCR, key and GTK4 checks were added later and have run only in that CI job (amd64), not on arm64 and not by hand. So have the `start.d` hook, the `config` mode and the hardening checks of `/proc/self/status`, TCP listeners, modes and cgroup limits (the entrypoint's settings also ran through `docker/test/entrypoint_test.sh` on macOS, which needs no Docker). See the pull requests that added and extended this page for anything that was not run.
