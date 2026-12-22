# Firefox Add-ons (AMO) Listing Draft

## Add-on Name
`deskhand browser bridge` (matches `extension/manifest.firefox.json`, ID `deskhand-bridge@deskhand.dev`)

## Summary (169 / 250 chars max)

```text
Connects your local deskhand daemon to web pages you allow via native messaging. Does nothing unless the local deskhand native host is installed and a daemon is running.
```

## Description

```text
deskhand browser bridge connects Firefox (and Firefox-based browsers such as Zen) to a local deskhand daemon running on your machine (https://github.com/all3n2601/deskhand).

It does nothing on its own and makes no outbound network requests. It communicates exclusively through Firefox Native Messaging with the locally installed `deskhand-browser-host` binary.

What it does:
- Lets a local deskhand daemon read accessible page trees, visible text, form metadata, and same-origin iframes on sites you explicitly allow (`--allow-sites`).
- Performs verified form fills, select choices, clicks, scrolling, and synthetic hover/key actions inside daemon-opened or selected tabs.
- Captures visible-tab screenshots on allowed sites when requested.
- Prompts you in an isolated extension popup (`prompt.html`) when a credential or sensitive field needs human entry—values you type go directly into the page and are never sent to the daemon or AI client.

Built-in safeguards:
- Fail-closed site policy: the daemon refuses to start the browser bridge without `--allow-sites` or `--allow-all-sites`, and `--deny-sites` always overrides allow rules. Only `http://` and `https://` pages are allowed.
- Secret protection: password fields, `autocomplete` secret fields (`one-time-code`, `current-password`, `new-password`, `cc-*`), hidden elements, and user-entered credential values are never read back to the daemon.
- Minimal permissions on Firefox: `manifest.firefox.json` requests only `nativeMessaging`, `scripting`, `tabs`, and `<all_urls>` (no `debugger`, no `storage`, and no options page).

Privacy:
- Zero network requests from the extension.
- Zero remote telemetry, analytics, or external data sharing.
- Plain, unminified JavaScript source (`background.js`, `content.js`, `prompt.js`) with zero external dependencies or build steps.
- See `docs/extension-privacy.md` and `docs/extension-permissions.md` in the repository for full details.
```

## Single-Purpose Statement

```text
Bridge page accessibility state, user-authorized page actions, and local credential prompts exclusively between web tabs allowed by the user's local site policy and the local deskhand-browser-host native messaging host.
```

## Permissions & Source Notes for AMO Reviewers

- **Requested permissions:** `nativeMessaging`, `scripting`, `tabs`, and `<all_urls>` (`host_permissions`). Firefox does not declare `debugger` or `storage`. See [`docs/extension-permissions.md`](../../docs/extension-permissions.md).
- **Source code:** All extension JavaScript (`extension/background.js`, `extension/content.js`, `extension/prompt.js`) is plain, unminified ES syntax with no bundler, transpiler, or third-party packages. `extension/build.sh firefox` copies the exact source files and writes a reproducible archive (`extension/dist/firefox.zip`).
- **Pre-submission manifest checks:** Before AMO upload, consider adding extension `icons` (`48×48`, `96×96`) and `browser_specific_settings.gecko.data_collection_permissions` (`required: ["none"]`) to `extension/manifest.firefox.json` per current AMO guidelines.

## Screenshots Checklist

- [ ] **Recommended 1280×800 (or 1000×750) PNG/JPG:**
  - [ ] Screenshot 1: Local fixture (`extension/test/page.html` served on `http://127.0.0.1`) alongside terminal output of `deskhand tree Firefox --daemon` showing accessible fields and redacted password/hidden controls.
  - [ ] Screenshot 2: Extension credential prompt (`prompt.html`) showing the verified local origin (`127.0.0.1`) and masked password input.
  - [ ] Screenshot 3: Output of `node extension/test/firefox.mjs` showing all 12 local end-to-end checks passing against the isolated headless profile.
- [ ] **Add-on icon:** `48×48` and `96×96` (or `128×128`) PNG.

## Reviewer Test Instructions (Local Fixtures Only — No Accounts or External Sites Required)

### Option A: Automated end-to-end test in an isolated headless browser (recommended)

`extension/test/firefox.mjs` uses a temporary profile with `--no-remote`, installs `extension/dist/firefox` temporarily over WebDriver BiDi, serves `extension/test/page.html` locally on `127.0.0.1`, and verifies all `browser_*` operations end to end:

```sh
cargo build -p deskhand-cli
extension/build.sh firefox
node extension/test/firefox.mjs /path/to/firefox   # or DESKHAND_FIREFOX=...
```

Unit/packaging checks without launching Firefox:

```sh
node extension/test/id.mjs
node extension/test/background.mjs
node extension/test/package.mjs
```

### Option B: Manual verification in `about:debugging` with local fixture

1. Build the Rust binaries and Firefox package:
   ```sh
   cargo build -p deskhand-cli
   extension/build.sh firefox
   ```
   Output directory: `extension/dist/firefox` (zip: `extension/dist/firefox.zip`).
2. Install the native-messaging manifest for Firefox:
   ```sh
   ./target/debug/deskhand browser install --browser firefox
   ```
3. Serve only the local fixture directory on loopback:
   ```sh
   python3 -m http.server 8765 --bind 127.0.0.1 --directory extension/test
   ```
4. Start the local daemon restricted to `127.0.0.1`:
   ```sh
   ./target/debug/deskhand daemon --browser-bridge --allow Firefox --allow-sites 127.0.0.1
   ```
5. In Firefox, open `about:debugging#/runtime/this-firefox` -> **Load Temporary Add-on...** -> select `extension/dist/firefox/manifest.json`.
6. Verify against `http://127.0.0.1:8765/page.html`:
   - `./target/debug/deskhand doctor --daemon` reports `browser bridge: ok (attached: Firefox)`.
   - Open `http://127.0.0.1:8765/page.html` and run `./target/debug/deskhand tree Firefox --daemon` to confirm form fields appear while the `Password` field (`hunter2-secret`) and hidden elements are omitted.
   - Open `http://localhost:8765/page.html` (outside `--allow-sites 127.0.0.1`) and confirm `deskhand tree Firefox --daemon` renders `[blocked by site policy]` and refuses actions.
7. Clean up native-host registration when finished:
   ```sh
   ./target/debug/deskhand browser uninstall --browser firefox
   ```
