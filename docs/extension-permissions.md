# Browser Extension Permissions Justification

This document explains every permission and host permission declared in [`extension/manifest.chrome.json`](../extension/manifest.chrome.json) and [`extension/manifest.firefox.json`](../extension/manifest.firefox.json), the exact code that uses each one, what breaks without it, and what data stays local.

Tool names below (`read_tree`, `browser_read`, `browser_page_errors`, and so on) are those of the current tool list and may change with the one-tool-list work.

## Summary by manifest

| Permission | Chrome | Firefox | Used by |
| --- | --- | --- | --- |
| `nativeMessaging` | yes | yes | `connect()` in `extension/background.js` |
| `scripting` | yes | yes | `inPage()` in `extension/background.js` |
| `tabs` | yes | yes | `listTabs()`, `openForAgent()`, `closeCreated()`, `settle()`, `landed()`, `screenshot()`, `tabCommand()`, `debugTab()`, `complete()`, `credentials()`, and tab event listeners in `extension/background.js` |
| `storage` | yes | no | `debuggerOn()`, `storage.onChanged` listener, and `setAccessLevel()` in `extension/background.js`; `show()` and toggle click handler in `extension/options.js` |
| `debugger` | yes | no | `wireDebugger()`, `attach()`, `detach()`, `trustedKey()`, `uploadFiles()`, `debugCommand()`, `onDebugEvent()`, and startup orphan-detach in `extension/background.js` |
| `alarms` | yes | yes | `api.alarms.create` and `api.alarms.onAlarm` (keepalive alarm) at the top level of `extension/background.js` |
| `<all_urls>` (`host_permissions`) | yes | yes | `api.scripting.executeScript` in `inPage()` and `api.tabs.captureVisibleTab` in `screenshot()` in `extension/background.js` |

Every permission declared in both manifests is referenced and used by the extension code above. No declared permission is dead or unused.

The text to paste into the Chrome Web Store's per-permission justification fields (including the `debugger` one) and the AMO data-collection note is in [`extension/store/chrome-listing.md`](../extension/store/chrome-listing.md) and [`extension/store/firefox-listing.md`](../extension/store/firefox-listing.md); `node scripts/check-extension-store.mjs` fails when a declared permission is missing from this document.

Other browser APIs used without an additional manifest permission:
- `runtime` (`connectNative`, `getManifest`, `getURL`, `sendMessage`, `onMessage`, `lastError`, `id`) in `extension/background.js` and `extension/prompt.js`.
- `windows` (`create`, `get`, `remove`, `getAll`, `getCurrent`, `update`, `onRemoved`) in `extension/background.js` and `extension/prompt.js` (to isolate agent-opened tabs in an unfocused window and open the local `prompt.html` window for credential entry).

---

## Detailed justification

### 1. `nativeMessaging` (Chrome & Firefox)

- **Code that uses it:**
  - `extension/background.js`: `connect()` calls `api.runtime.connectNative(HOST)` (`HOST = "dev.deskhand.engine"`). `reply()` and the `deskhand-event` message handler send JSON messages over `port.postMessage(...)`, and `port.onMessage` / `port.onDisconnect` receive commands and handle host teardown.
  - Host side: `crates/browser/src/install.rs` writes `dev.deskhand.engine.json` pointing to `deskhand-browser-host` (`crates/browser/src/host.rs`), restricted to the extension IDs listed there. By default that is this repository's pinned Chrome extension ID (`fakedaknbclodkmheppfhhbnnobmlmhd`, fixed by the public `key` in `extension/manifest.chrome.json`) or Firefox add-on ID (`deskhand-bridge@deskhand.dev`). `deskhand browser install --extension-id ID` (repeatable) replaces that default with the IDs given (`crates/cli/src/args.rs`, `crates/cli/src/main.rs`). A Chrome Web Store upload goes without the `key` field, so a store-installed copy has the ID the store assigns, not the pinned one, and must be registered with `--extension-id <store ID>`.
- **What happens without it:** The extension cannot launch or talk to `deskhand-browser-host` or the local `deskhand` daemon, so it performs no actions and serves no purpose.
- **What never leaves the machine:** All native messaging runs over local stdin/stdout pipes between the browser and `deskhand-browser-host`, which relays exclusively to the local `deskhand` daemon Unix socket / Windows pipe (`deskhand-bridge.sock`). The extension makes zero outbound network connections.

### 2. `scripting` (Chrome & Firefox)

- **Code that uses it:**
  - `extension/background.js`: `inPage(tabId, cmd)` calls `api.scripting.executeScript({ target: { tabId }, files: ["content.js"] })` to inject the page agent on demand, then calls `api.scripting.executeScript({ target: { tabId }, func: (c) => globalThis.__deskhand.run(c), args: [cmd] })`.
  - Frames of another origin (R6.2) use the same permission and the same host access, no more: `xframes()` calls `api.scripting.executeScript({ target: { tabId, allFrames: true }, func: probeFrame })`, and a command for a frame calls `executeScript({ target: { tabId, frameIds: [frameId] }, ... })` (`inPage(tabId, cmd, frameId)`). **No new permission was needed and none was added:** there is no `webNavigation` permission and no static `all_frames` content script, because `scripting` with `<all_urls>` already reaches every frame of a tab, and `executeScript` reports each frame's id. `probeFrame` returns only the frame's own `location.href`, its `window.origin` and where it sits among the page's frames; no content of a frame is read by it. The daemon judges each frame's address against the site policy (`--allow-sites`, and the private-network default) before the extension is asked to read anything from it; the service worker sends only four commands into a frame (`snapshot`, `text`, `form`, `set`), and `content.js` repeats the check and refuses a frame that is the tab's own document, one without an origin of its own (sandboxed, opaque) or one that no longer shows the address the daemon judged.
  - Neither manifest declares a static `content_scripts` entry; `content.js` is injected on demand. For a page command the daemon first checks the tab's URL against `SitePolicy` (`BrowserPlatform::tree`, `tab_for`, `working_tab` in `crates/browser/src/platform.rs`). The exception is page events: while an MCP client is subscribed (`watch_events`), `onCommand` (`watch`) and `rewatch()` in `extension/background.js` inject `content.js` into whichever tab the person has active, on any site, because the extension does not know the site policy; the daemon then drops events from sites it does not allow (`Conn::dispatch_event` in `crates/browser/src/bridge.rs`).
- **What happens without it:** The page agent cannot run inside any tab, breaking `read_tree`, `browser_read`, `browser_form_snapshot`, `browser_frames`, `browser_element_at`, `press`, `browser_fill`, `browser_select_option`, `browser_hover`, `browser_press_key`, `type_text`, `browser_upload_file`, `browser_request_credentials`, and `watch_events` (all return `unsupported`).
- **What never leaves the machine:** Page inspection results stay between the tab, the extension, and the local daemon. Password fields, `autocomplete` secret fields (`one-time-code`, `current-password`, `new-password`, `cc-*`), user-filled credential fields (`typed`), hidden elements (`display:none`, `visibility:hidden`, `hidden`, `aria-hidden="true"`), and sandboxed or nested iframes are excluded by `extension/content.js`. A frame of another origin is read only on a site the policy allows, one level deep, at most 5 per page, and everything read from it is marked as another site's untrusted content in the daemon's answers (never instructions; read and fill only, no click, key, hover, file or credential request goes into it).

### 3. `tabs` (Chrome & Firefox)

- **Code that uses it:**
  - `extension/background.js`:
    - `listTabs()` calls `api.tabs.query({ active: true, lastFocusedWindow: true })` and `api.tabs.query({})` to report tab IDs, titles, URLs, window/index ordering, active/showing flags, and loading state.
    - `openForAgent(url)` calls `api.tabs.create({ url, windowId: w, active: true })` and `api.tabs.query({ windowId: win.id })`.
    - `closeCreated()` and `tabCommand()` (`close`, `revert`) call `api.tabs.remove(id)` (only on tabs in `created` or `adopted`).
    - `settle(tabId, ...)` and `landed(tabId, ...)` use `api.tabs.onUpdated` and `api.tabs.get(tabId)` (`t.url`, `t.pendingUrl`, `t.title`) to detect redirect destinations and loading completion.
    - `screenshot(msg)` calls `api.tabs.get(msg.tab)`, `api.tabs.update(msg.tab, { active: true })` (only for daemon-created tabs in `agentWindow`), and `api.tabs.captureVisibleTab(before.windowId, { format: "png" })`.
    - `tabCommand()` (`navigate`, `select`, `revert`) calls `api.tabs.get` and `api.tabs.update`.
    - `debugTab(msg)` calls `api.tabs.get(msg.tab)` to verify `expect_url` before debugger actions.
    - `credentials(msg)` and `complete(p, answer)` call `api.tabs.get(tabId)` to read and re-verify the tab's real browser-reported origin (`url.origin`) and ensure the URL has not changed while the person typed.
    - Top-level listeners: `api.tabs.onRemoved`, `api.tabs.onActivated`, `api.tabs.onUpdated`.
- **What happens without it:** Opening, navigating, focusing, closing, querying, and listening to tabs (`tabs.create`, `update`, `remove`, `get`, `query`, and the `tabs.on*` events) need no permission, and `tabs.captureVisibleTab` is covered by `<all_urls>`. What `tabs` adds is the `url`, `pendingUrl`, and `title` (and `favIconUrl`) fields of tab objects for tabs that `<all_urls>` does not already cover: in practice non-web tabs such as `chrome://`, `about:`, `file:` (unless file access is on), and other extensions' pages. Without it those fields are missing on such tabs, so the tab list could not say what those tabs are, and `settle()`, `landed()`, and the `expect_url` checks could not tell which non-web page a tab was redirected to or landed on.
- **What never leaves the machine:** On the daemon side (`crates/browser/src/platform.rs`), tabs whose URL fails `SitePolicy::allows_url` (`crates/browser/src/site.rs`) are redacted to ID-only entries in `browser_tabs` and `[blocked by site policy]` placeholders in `read_tree` before reaching any MCP client/model.

### 4. `storage` (Chrome only)

- **Code that uses it:**
  - `extension/background.js`:
    - `debuggerOn()` calls `api.storage.local.get("debugger")`.
    - Top-level listener `api.storage?.onChanged?.addListener(...)` detaches all debugger-attached tabs immediately when `debugger` changes to anything other than `true`.
    - Top-level `api.storage?.local?.setAccessLevel?.({ accessLevel: "TRUSTED_CONTEXTS" })` prevents web-page content scripts from reading or flipping the switch.
  - `extension/options.js`:
    - `show()` reads `api.storage.local.get("debugger")`.
    - The toggle click handler calls `api.storage.local.set({ debugger: next })`.
    - `api.storage.onChanged.addListener(...)` keeps the UI synchronized.
- **Why Firefox does not declare it:** Firefox does not support Chrome's `debugger` API, so the Firefox build omits `options.html`, `options.js`, `storage`, and `debugger`.
- **What happens without it:** Chrome cannot persist or share the user's off-by-default `debugger` toggle between `options.html` and the MV3 service worker across restarts.
- **What never leaves the machine:** Only a single local boolean (`{ debugger: boolean }`) is stored in `chrome.storage.local`. Nothing is stored in `chrome.storage.sync`, and no browsing or page data is persisted.

### 5. `debugger` (Chrome only)

- **Why it is required instead of `optional_permissions`:** Chrome Manifest V3 does not allow `debugger` to be listed in `optional_permissions`. To keep it inert until explicitly authorized, the extension gates every `chrome.debugger` call behind an off-by-default toggle in `options.html` (`chrome.storage.local` key `"debugger"`, restricted to `TRUSTED_CONTEXTS`).
- **Code that uses it:**
  - `extension/background.js`:
    - `debuggerOn()` verifies `BROWSER === "chrome"` and `debugger === true` in `storage.local`, and calls `wireDebugger()` to register `api.debugger.onEvent` and `api.debugger.onDetach`.
    - Startup cleanup calls `api.debugger.getTargets()` and `api.debugger.detach({ tabId })` to drop any stale attachments left if the service worker restarted.
    - `attach(tabId)` verifies `owned(tabId)` (only daemon-created or explicitly adopted tabs), `!declined.has(tabId)`, and `debuggerOn()`, then calls `api.debugger.attach({ tabId }, "1.3")` and enables `Page.enable`, `Runtime.enable`, `Log.enable`, `Network.enable` (with `maxTotalBufferSize: 1024, maxResourceBufferSize: 1024`), and `Emulation.setFocusEmulationEnabled`.
    - `detach(tabId)` calls `api.debugger.detach({ tabId })` on `close`, `release`, `closeCreated()` (daemon disconnect), or when the options switch is turned off.
    - `trustedKey(msg)` uses `Input.dispatchKeyEvent` for bare `Enter`, `Tab`, `Escape`, and `Backspace` on owned tabs (after `keyProbe` verifies `expect_submit`/`expect_kind` for `Enter` and refuses password fields for `Backspace`).
    - `uploadFiles(msg)` uses `Runtime.evaluate` (exclusively inside `ownOrigin()`, the isolated content-script world, never the page's world), `DOM.setFileInputFiles`, and `Runtime.releaseObject` on file inputs whose local paths were already approved by the daemon's `UploadPolicy` (`--upload-dirs`).
    - `debugCommand(msg)` handles `dialog` via `Page.handleJavaScriptDialog` and `page_errors` via in-memory buffers populated by `onDebugEvent`.
    - `onDebugEvent(src, method, p)` processes `Page.javascriptDialogOpening`/`Closed`, `Runtime.executionContextCreated`/`Destroyed`/`Cleared`, `Runtime.exceptionThrown`, `Runtime.consoleAPICalled` (`type === "error"`), `Log.entryAdded` (`level === "error"`, excluding `source === "network"`), `Page.frameNavigated` (`about:blank`), `Network.requestWillBeSent`, `Network.responseReceived` (`status >= 400`), and `Network.loadingFailed`.
- **What happens without it:** Trusted key presses (`browser_press_key` falls back to synthetic `KeyboardEvent`s), `browser_handle_dialog`, `browser_page_errors`, and `browser_upload_file` cannot function in Chrome (they return `permission_denied` when the options switch is off, or `unsupported` on Firefox).
- **What never leaves the machine:** Chrome delivers request and response headers (which can carry `Cookie` and `Set-Cookie`) and, for some requests, posted form data inside the `Network` debugger events; `onDebugEvent()` ignores those fields and never stores or forwards them, and the extension never requests response bodies or cookies (no `Network.getResponseBody`, `Network.getCookies`, or similar command). `noQuery()` and `scrub()` strip query strings, URL fragments, and embedded credentials from recorded URLs and error text, keeping at most 50 recent error entries in memory per tab (cleared on navigation to a new document, `about:blank`, `revert`, release, or disconnect).

### 6. `alarms` (Chrome and Firefox)

- **Why:** A Manifest V3 service worker is stopped by Chrome when it is idle, which closes the native-messaging port to the daemon; nothing would reconnect until some other event happened to wake the worker. A repeating alarm wakes the stopped worker so it can reconnect. Chrome shows no install warning for `alarms`.
- **Code that uses it:**
  - `extension/background.js`:
    - Top-level `api.alarms.create("deskhand-keepalive", { periodInMinutes: 0.5 })` (about every 30 s, the shortest period Chrome allows from version 120, hence `minimum_chrome_version` 120) registers the alarm, if it does not exist yet. After 10 failed connection attempts in a row without the daemon ever answering, the alarm is recreated at 5 minutes (10 after 20 such attempts, 15 after 30), and goes back to 30 s as soon as a connection succeeds; the alarm's own period is the only thing remembered across worker restarts.
    - Top-level `api.alarms.onAlarm.addListener(...)` calls `connect()` when the port is gone. The listener is added at the top level so Chrome can deliver the alarm to a worker that was just started.
  - The code feature-detects `api.alarms`, so a browser without it keeps working without the keepalive.
- **Why Firefox declares it too:** Firefox's Manifest V3 background is an event page, which Firefox suspends after it has been idle for 30 s (`extensions.background.idle.timeout`); a suspended page runs no timers, so the extension's 1 s to 30 s reconnect attempts stop. The real-Firefox test (`extension/test/firefox.mjs`, CI job `firefox-extension`) showed it: with the daemon away for longer than the idle timeout and then back, the extension did not reconnect within 100 s without `alarms`, and did with it. Firefox shows no install warning for `alarms` either.
- **What happens without it:** Chrome (a stopped worker) and Firefox (a suspended event page) can leave the extension disconnected until a tab event or the user wakes it again; deskhand tools then report the browser as unavailable.
- **What never leaves the machine:** The alarm carries a fixed name and no data. It reads no page, tab, or URL, and nothing is stored or sent anywhere.

### 7. `<all_urls>` (`host_permissions`, Chrome & Firefox)

- **Code that uses it:**
  - `extension/background.js`:
    - `inPage(tabId, cmd)` executes `api.scripting.executeScript` on tabs the local daemon points it at.
    - `screenshot(msg)` calls `api.tabs.captureVisibleTab(before.windowId, { format: "png" })` (which requires `<all_urls>` or `activeTab`).
- **Why `<all_urls>` is needed instead of static domains or `activeTab`:**
  - `deskhand` is a local user-configured automation engine: the user chooses which websites an agent may access at daemon startup (`deskhand daemon --browser-bridge --allow-sites ...`), not at extension build time.
  - `activeTab` is insufficient because the extension injects scripts into tabs opened in a background agent window (`openForAgent`) and background tabs adopted via `browser_select_tab` (`show: false`), and continues acting across multi-step navigations without requiring the user to click an extension toolbar icon on every navigation.
- **How scope is restricted in practice:**
  - `crates/browser/src/site.rs`: `SitePolicy::default()` blocks all sites. `deskhand daemon --browser-bridge` builds its policy from the user's flags: every http(s) site except `--deny-sites` entries, or only the `--allow-sites` entries when those are given (`crates/cli/src/main.rs`). `--deny-sites` always overrides allow rules (also under `--allow-all-sites`), this machine and the local network are blocked unless the daemon is started with `--allow-private-network`, and `host_of` (`crates/core/src/sites.rs`, re-exported by `crates/browser/src/site.rs`) accepts only plain `http://` and `https://` URLs.
  - `extension/background.js`: `isWeb(u)` refuses non-`http(s)` URLs in `open_tab`, `navigate`, and `credentials`. `inPage()` fails cleanly on browser-protected pages (`chrome://`, Web Store, PDF viewer).
- **What happens without it:** `scripting.executeScript` and `tabs.captureVisibleTab` fail on user-permitted sites unless the user manually activates the extension on every page load and tab switch.
- **What never leaves the machine:** Nothing the extension sees goes anywhere but the local daemon. Page commands are only sent for tabs whose URL the daemon's `SitePolicy` allows (`BrowserPlatform::tree`, `tab_for`, `working_tab`). Two things do reach the local daemon from tabs on any site, and are filtered there before any MCP client sees them: the tab list (every tab's title and URL, reduced by the daemon to an ID for disallowed sites) and, while page events are watched, the events of the person's active tab (focus and title changes and the last 80 characters of non-secret field values, with the page's URL), which `Conn::dispatch_event` drops unless the URL is allowed.

---

## Which permission the end-to-end run exercises

`node extension/test/e2e/run.mjs` (CI job `browser-e2e`, Linux and macOS) loads the built extension into a headless Chrome for Testing and drives it through the native host and the daemon. It does not prove the justifications above are enough for a store review; it proves each permission is used for the thing it is declared for in a real browser:

| Permission | Exercised by (scenario in `extension/test/e2e/scenarios`) |
| --- | --- |
| `nativeMessaging` | every scenario (the browser starts `deskhand-browser-host`); `10-reconnect` kills the daemon and the host and checks the extension attaches again by itself |
| `scripting` | `01-read-search`, `02-fill-batch`, `03-dropdowns`, `04-captcha`, `05-wait-shadow` (page agent in the page and its open shadow roots), `06-frames` (`executeScript` into a frame of another origin; closed roots through the browser's own `chrome.dom`) |
| `tabs` | `01-read-search` (policy redirects and refusals, tab ownership), `10-reconnect` (the tabs of a dead session are closed) |
| `storage` | `07-keys` turns the debugger switch on and off from the options page the way a person does |
| `debugger` | `07-keys` (real keys, real typing into masks), `08-stable-ids-upload` (`browser_upload_file`), `09-dialogs-errors` (JavaScript dialogs and page errors) |
| `alarms` | `10-reconnect` stops the service worker over DevTools and checks the keepalive alarm brings it back |
| `<all_urls>` | all of the above on `127.0.0.1` and `localhost` only; the site policy refusing another address is checked in `01-read-search` |

Not exercised there: Firefox (no `debugger`, no `alarms`), `captureVisibleTab` (`browser_screenshot`, not tried in this run), the credentials prompt window, a signed-in everyday browser, and any real third-party site.

---

## Audit notes (findings recorded, not removed)

1. **`background.js` relies on the daemon for `isWeb()` on `inPage`, `screenshot`, and `debugTab`:** While `open_tab`, `navigate`, and `credentials` explicitly check `isWeb()` in `extension/background.js`, `inPage()`, `screenshot()`, and `debugTab()` rely on the daemon's `SitePolicy::allows_url` check (`http(s)` only) and `expect_url` matching rather than repeating `isWeb(tab.url)` inside `background.js`.
2. **`<all_urls>` and `file://` URLs:** If a user manually enables "Allow access to file URLs" in browser extension settings, `<all_urls>` includes `file://`; however, `SitePolicy::allows_url` (`crates/browser/src/site.rs`) and `isWeb()` in `extension/background.js` always reject `file://` URLs.
