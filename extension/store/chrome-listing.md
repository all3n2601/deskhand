# Chrome Web Store Listing Draft

## Extension Name
`deskhand browser bridge` (matches `extension/manifest.chrome.json`)

## Short Description (127 / 132 chars max)
> Note: `extension/manifest.chrome.json` currently has a 153-character `description` field that will need to be shortened to <= 132 characters before CWS upload.

```text
Connects your local deskhand daemon to web pages you allow. Does nothing unless the local native host is installed and running.
```

## Long Description

```text
deskhand browser bridge connects your browser to a local deskhand daemon running on your machine (https://github.com/all3n2601/deskhand).

It does nothing on its own and makes no outbound network requests. It communicates exclusively over Chrome Native Messaging with the locally installed `deskhand-browser-host` binary.

What it does:
- Lets a local deskhand daemon inspect accessible page elements, visible text, form metadata, and same-origin iframes on sites you explicitly allow (`--allow-sites`).
- Performs verified form fills, option selection, clicks, scrolling, and synthetic hover/key actions inside daemon-owned or selected tabs.
- Captures visible-tab screenshots on allowed sites when requested.
- Prompts you in an isolated extension popup (`prompt.html`) whenever a credential or sensitive field needs human entry—what you type goes straight into the page and is never sent to the daemon or AI client.

Built-in safeguards:
- Fail-closed site policy: the daemon refuses to start the browser bridge without `--allow-sites` or `--allow-all-sites`, and `--deny-sites` always wins. Only `http://` and `https://` pages are supported.
- Password and secret field protection: password fields, `autocomplete` secret fields (`one-time-code`, `current-password`, `new-password`, `cc-*`), hidden elements, and user-entered credential values are never read back to the daemon.
- Off-by-default debugger toggle: Chrome does not allow the `debugger` permission to be optional, so `manifest.chrome.json` declares it at install time while `options.html` keeps it disabled by default. Only when you manually turn it on can the daemon send trusted keys (`Enter`, `Tab`, `Escape`, `Backspace`), answer JavaScript dialogs, upload files from `--upload-dirs`, or read console/page error summaries (Chrome delivers request and response headers inside debugger events; the extension ignores them, never stores or forwards them, and never requests cookies or response bodies).

Privacy:
- Zero network requests from the extension.
- Zero remote telemetry, analytics, or external data sharing.
- See `docs/extension-privacy.md` and `docs/extension-permissions.md` in the repository for full details.
```

## Single-Purpose Statement (CWS Privacy Tab)

```text
Bridge page accessibility snapshots, user-authorized page actions, and local credential prompts exclusively between web tabs allowed by the user's local site policy and the local deskhand-browser-host native messaging host.
```

## Category & Data Usage Disclosures

- **Category:** Productivity (or Developer Tools)
- **Data collection:** None. Does not collect, store remotely, or transmit user data to developer or third-party servers.
- **Permissions justification summary:** See [`docs/extension-permissions.md`](../../docs/extension-permissions.md) (`nativeMessaging`, `scripting`, `tabs`, `storage`, `alarms` (keepalive that wakes the stopped service worker to reconnect native messaging; no install warning, stores no data), `debugger` gated by off-by-default `options.html` switch, and `<all_urls>` constrained at runtime by local `SitePolicy`).

## Screenshots Checklist

- [ ] **1280×800 or 640×400** (required, 1–5 screenshots, JPEG or 24-bit PNG without alpha):
  - [ ] Screenshot 1: Extension Options page (`options.html`) showing the **off-by-default** "Advanced browser control (Chrome debugger)" switch and warning box.
  - [ ] Screenshot 2: Extension credential prompt (`prompt.html`) opened over the local fixture (`extension/test/page.html` served on `http://127.0.0.1`), showing origin verification (`127.0.0.1`) and masked password input.
  - [ ] Screenshot 3: Local fixture page (`extension/test/page.html`) alongside terminal output of `deskhand tree Chrome --daemon` demonstrating accessible snapshot and password redaction.
  - [ ] Screenshot 4 (optional): Local fixture page with `options.html` toggle enabled and Chrome's `"deskhand browser bridge" started debugging this browser` banner on an agent-owned tab.
- [ ] **Store icon:** `128×128` PNG (plus `16×16`, `48×48`, `128×128` icons declared in `manifest.chrome.json` before upload).
- [ ] **Small promo tile (optional):** `440×280` PNG.

## Reviewer Test Instructions (Local Fixtures Only — No Accounts or External Sites Required)

### Option A: Automated fixture tests (no native host required for JS checks)

1. Build the deterministic Chrome package from the repository root:
   ```sh
   extension/build.sh chrome
   ```
   Output directory: `extension/dist/chrome` (zip: `extension/dist/chrome.zip`).
2. Run the automated extension suites (Node 22+ required; Chromium needed for `run.mjs`):
   ```sh
   node extension/test/id.mjs
   node extension/test/background.mjs
   node extension/test/package.mjs
   node extension/test/run.mjs
   ```
   - `id.mjs` verifies the pinned `key` matches `CHROME_EXTENSION_ID` in `crates/browser/src/install.rs`.
   - `background.mjs` tests tab ownership, redirect handling, `debugger` opt-in gating, header/cookie exclusion, and credential prompt isolation against a mock `chrome` API.
   - `package.mjs` verifies deterministic zip hashes and workspace version alignment.
   - `run.mjs` tests `content.js` against the local fixture `extension/test/page.html` in headless Chromium.

### Option B: Full interactive verification in Chrome with local fixture and native host

1. Build the Rust binaries and extension:
   ```sh
   cargo build -p deskhand-cli
   extension/build.sh chrome
   ```
2. Install the native-messaging manifest for a throwaway test profile (or your browser's native-messaging directory) and load `extension/dist/chrome` unpacked in `chrome://extensions` (or launch Chrome with `--load-extension=extension/dist/chrome` and a temporary `--user-data-dir`):
   ```sh
   ./target/debug/deskhand browser install --browser chrome
   ```
3. Serve only the local fixture directory on loopback:
   ```sh
   python3 -m http.server 8765 --bind 127.0.0.1 --directory extension/test
   ```
4. Start the local daemon restricted strictly to `127.0.0.1`:
   ```sh
   ./target/debug/deskhand daemon --browser-bridge --allow Chrome --allow-sites 127.0.0.1
   ```
5. Verify in a second terminal using only `http://127.0.0.1:8765/page.html`:
   - `deskhand doctor --daemon` shows `browser bridge: ok (attached: Chrome)`.
   - Open `http://127.0.0.1:8765/page.html` via `deskhand` or in the test profile and run `./target/debug/deskhand tree Chrome --daemon` to confirm form fields are listed while `Password` (`hunter2-secret`) and hidden elements (`Secret admin`, `Invisible`, `Aria hidden`) are omitted.
   - Open the extension's **Options** page (`options.html`): confirm **Advanced browser control** defaults to **off**; verify keyboard Tab navigation and `Turn on` / `Turn off` toggle behavior.
   - Navigate a tab to `http://localhost:8765/page.html` (not in `--allow-sites 127.0.0.1`) and confirm `deskhand tree Chrome --daemon` shows `[blocked by site policy]` and refuses actions.
6. Clean up native-host registration when done:
   ```sh
   ./target/debug/deskhand browser uninstall --browser chrome
   ```
