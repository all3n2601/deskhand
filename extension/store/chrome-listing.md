# Chrome Web Store Listing Draft

## Extension Name
`deskhand browser bridge` (matches `extension/manifest.chrome.json`)

## Short Description (128 / 132 chars max)
> Same text as the `description` in `extension/manifest.chrome.json`; `node scripts/check-extension-store.mjs` fails if the two differ or the manifest text goes over 132 characters.

```text
Lets a local deskhand daemon read and operate web pages you allow. Does nothing unless the native host is installed and running.
```

## Long Description

```text
deskhand browser bridge connects your browser to a local deskhand daemon running on your machine (https://github.com/all3n2601/deskhand).

It does nothing on its own and makes no outbound network requests. It communicates exclusively over Chrome Native Messaging with the locally installed `deskhand-browser-host` binary.

What it does:
- Lets a local deskhand daemon inspect accessible page elements, visible text, form metadata, and same-origin iframes on sites you explicitly allow (`--allow-sites`). A frame of another site inside an allowed page is read and filled only if that site is allowed too (and passwords and card fields are never read); nothing else acts inside it.
- Performs verified form fills, option selection, clicks, scrolling, and synthetic hover/key actions inside daemon-owned or selected tabs.
- Captures visible-tab screenshots on allowed sites when requested.
- Prompts you in an isolated extension popup (`prompt.html`) whenever a credential or sensitive field needs human entry—what you type goes straight into the page and is never sent to the daemon or AI client.

Built-in safeguards:
- Site policy chosen by the user at daemon startup: every site except the ones in `--deny-sites`, or only the ones in `--allow-sites`; `--deny-sites` always wins. Only `http://` and `https://` pages are supported.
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

## Upload package

Upload `extension/dist/chrome-store.zip` (`extension/build.sh chrome-store`), not `chrome.zip`. It is the same files with the pinned `key` removed from `manifest.json`: the store assigns its own extension ID, and developers report the dashboard rejecting a first upload whose manifest carries a `key` ("key field is not allowed in manifest"; not verified against the current dashboard, but harmless to omit). The store-assigned ID must then be registered with `deskhand browser install --extension-id <store ID>` (see `docs/extension-privacy.md` section 2). `chrome.zip` (with `key`) is for loading unpacked, where the pinned ID `fakedaknbclodkmheppfhhbnnobmlmhd` matches the native-host manifest. The zip holds exactly the files the manifest references: `manifest.json`, `background.js`, `content.js`, `prompt.html`, `prompt.js`, `options.html`, `options.js` and `icons/icon-{16,32,48,128}.png`; `extension/test/package.mjs` checks that, and that two builds give identical SHA-256 hashes.

## Privacy Practices Tab: Permission Justifications (paste-ready)

Each block below is the answer for one field of the Developer Dashboard's Privacy practices tab. They restate `docs/extension-permissions.md`; if the code changes, change both.

### `nativeMessaging`

```text
The extension's only channel to the user's own machine. It opens one native-messaging connection (runtime.connectNative "dev.deskhand.engine") to the locally installed deskhand-browser-host, a stateless relay to a deskhand daemon on the same computer. Nothing is sent over the network. Without it the extension does nothing.
```

### `scripting`

```text
Injects the packaged page agent (content.js) into a tab so the local daemon can read an accessibility snapshot, visible text and form metadata, and perform clicks and verified form fills. It is used only on tabs the daemon opened or was handed and whose address the daemon's site policy allows. No remotely hosted code is loaded or evaluated.
```

### `tabs`

```text
Lists, opens, navigates, closes and screenshots the tabs an agent works in, and reads each tab's address so the daemon can check it against the user's allow/deny site policy before any action and again afterwards (a redirect to a disallowed site is reverted without reading the page). Tabs on disallowed sites are reported to the agent only as "[blocked by site policy]".
```

### `storage`

```text
Stores one local boolean in chrome.storage.local: the state of the "Advanced browser control (Chrome debugger)" switch on the options page, so the service worker and the options page agree across restarts. Nothing is stored in chrome.storage.sync and no browsing data is persisted.
```

### `alarms`

```text
A 30-second keepalive alarm. Chrome stops an idle Manifest V3 service worker, which closes the native-messaging connection; the alarm wakes it so it can reconnect to the local daemon. It carries and stores no data.
```

### `debugger`

```text
Used only for four things the extension APIs cannot do: trusted key presses (Enter, Tab, Escape, Backspace) via Input.dispatchKeyEvent, answering JavaScript dialogs (Page.handleJavaScriptDialog), setting files on a file input the user's local policy already approved (DOM.setFileInputFiles), and reading console/page error summaries. Chrome does not allow debugger in optional_permissions, so it is declared at install time, but it is off by default: every chrome.debugger call is gated behind an "Advanced browser control" switch on the options page that is off until the user turns it on, and turning it off detaches every tab immediately. Even when on, it attaches only to tabs the daemon opened or was handed, never to the user's other tabs. Chrome shows its own "started debugging this browser" banner while attached. Network events are enabled with a 1 KB buffer; request and response headers, cookies, posted data and response bodies are never read, stored or forwarded, and recorded addresses are cut to scheme, host and path. Nothing leaves the user's machine.
```

### Host permission `<all_urls>`

```text
The user decides which sites an agent may touch, and the extension is only the hands. The user sets the site policy when starting the local daemon: every site except the ones in --deny-sites, or only the ones in --allow-sites; --deny-sites always wins; only http and https pages are ever allowed; and the extension re-checks the tab's address at the moment it acts. A broad host permission is needed because the sites cannot be known in advance, and optional host permissions would force a browser permission prompt in the middle of every agent run. Used by scripting.executeScript and tabs.captureVisibleTab. No page content is sent to any server.
```

### Single purpose and remote code

- **Single purpose:** see the statement above.
- **Remote code:** No. All JavaScript ships in the package (plain, unminified); nothing is fetched or evaluated from a server.
- **Data usage:** the extension collects and transmits nothing to the developer or any third party; tick none of the data categories, and certify the three limited-use statements.

## Screenshots Checklist

- [ ] **1280×800 or 640×400** (required, 1–5 screenshots, JPEG or 24-bit PNG without alpha):
  - [ ] Screenshot 1: Extension Options page (`options.html`) showing the **off-by-default** "Advanced browser control (Chrome debugger)" switch and warning box.
  - [ ] Screenshot 2: Extension credential prompt (`prompt.html`) opened over the local fixture (`extension/test/page.html` served on `http://127.0.0.1`), showing origin verification (`127.0.0.1`) and masked password input.
  - [ ] Screenshot 3: Local fixture page (`extension/test/page.html`) alongside terminal output of `deskhand tree Chrome --daemon` demonstrating accessible snapshot and password redaction.
  - [ ] Screenshot 4 (optional): Local fixture page with `options.html` toggle enabled and Chrome's `"deskhand browser bridge" started debugging this browser` banner on an agent-owned tab.
- [x] **Store icon:** `128×128` PNG (96 px artwork, 16 px transparent padding), generated by `extension/store/generate-assets.mjs` as `extension/icons/icon-128.png` and declared with the 16, 32 and 48 px icons in `manifest.chrome.json`.
- [x] **Small promo tile (optional):** `440×280` PNG, `extension/store/assets/promo-small-440x280.png` (generated, original mark, no third-party artwork).
- [x] **Listing graphic at screenshot size:** `extension/store/assets/how-it-works-1280x800.png` (generated). It is an illustration of the data path, not a screenshot of the UI; label it as such and do not use it as the only screenshot.
- [ ] **Real UI screenshots** (the owner takes them; see above). The generated graphics are not a substitute.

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
