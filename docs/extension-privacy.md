# Browser Extension Privacy Policy

This policy describes exactly what the **deskhand browser bridge** extension (`extension/`) accesses, processes, stores, and transmits, verified against the extension source code and [`crates/browser/src/site.rs`](../crates/browser/src/site.rs).

## 1. No network access by the extension

The extension makes **no outbound network requests**. It contains no `fetch`, `XMLHttpRequest`, `WebSocket`, `EventSource`, `navigator.sendBeacon`, remote analytics, crash reporting, or update telemetry.

## 2. Local-only communication (Native Messaging)

The extension communicates exclusively with the local `deskhand-browser-host` process via the browser's `runtime.connectNative("dev.deskhand.engine")` API (`connect()` in `extension/background.js`).

- `crates/browser/src/host.rs`: `deskhand-browser-host` is a stateless stdio-to-socket relay between the browser and the local `deskhand` daemon's Unix domain socket / Windows pipe (`deskhand-bridge.sock`).
- `crates/browser/src/install.rs`: Host registration permits only the single pinned Chrome extension ID (`fakedaknbclodkmheppfhhbnnobmlmhd`) or Firefox add-on ID (`deskhand-bridge@deskhand.dev`).
- Neither manifest declares `externally_connectable` or `web_accessible_resources`. Web pages cannot send messages to the extension or load its pages.

## 3. Fail-closed site policy

The local daemon enforces [`crates/browser/src/site.rs`](../crates/browser/src/site.rs) (`SitePolicy`):

- **Default blocks everything:** `SitePolicy::default()` is `block_all()`. `deskhand daemon --browser-bridge` refuses to start unless `--allow-sites` or `--allow-all-sites` is explicitly passed (`crates/cli/src/args.rs`).
- **Deny always wins:** Any host matching `--deny-sites` is blocked even under allow rules.
- **Plain `http://` and `https://` only:** `host_of()` rejects `file:`, `chrome:`, `about:`, `data:`, `javascript:`, `chrome-extension:`, `ftp:`, control/whitespace characters, and non-standard IP encodings.
- **Disallowed tabs are redacted by the daemon:** The extension reports every tab's title and URL to the local daemon, which does not know which sites are allowed until it checks. In `BrowserPlatform::tree` and `browser_op` (`crates/browser/src/platform.rs`), tabs on disallowed sites are passed to MCP clients only as `[blocked by site policy]` placeholders or tab IDs (no title, no URL), and no page command is sent to them. Events from disallowed or unknown URLs are dropped in `Conn::dispatch_event` (`crates/browser/src/bridge.rs`).
- **Redirect handling:** `open_tab` and `navigate` check `isWeb(url)` in `extension/background.js` and `SitePolicy` in `crates/browser/src/platform.rs` before sending the URL. If a redirect lands on a disallowed site, the browser has already loaded the target URL before `landed()` reports it; `judge()` immediately issues `revert` (closing daemon-opened tabs or navigating adopted tabs to `about:blank`) without injecting `content.js` or reading page content.

## 4. What the extension reads and never reads

### What the page agent (`extension/content.js`) reads on allowed tabs

- **Accessible tree (`snapshot`):** element roles, accessible labels/titles, non-secret values, static text (truncated to 120 characters), and same-origin non-sandboxed iframes (one level deep, up to 100 frames and 500 nodes per frame).
- **Page text (`text`):** visible text in reading order (excluding form field values, scripts/styles, hidden elements, and iframes), and optionally up to 150 `http(s)` links (`include_links`).
- **Form metadata (`form`):** visible form field labels, types, states (`required`, `invalid`, `editable`), `<select>` options (up to 100), and non-secret values (up to 500 characters).
- **Frame list (`frames`):** frame origin and pathname (query strings and fragments omitted) and reason when not entered.
- **Hit-testing (`at`):** role, id, and label of the visible non-container control at viewport `(x, y)` (refuses iframes and shadow DOM).
- **Page events (`watch`):** when subscribed, `value_changed` (non-secret values only, trailing 80 characters), `focus_changed`, and `title_changed`, each with the page's full URL. Unlike the commands above, this is not limited to allowed tabs inside the extension: while an MCP client watches page events, `content.js` is injected into whichever tab the person has active, on any site (`rewatch()` in `extension/background.js`), and its events are sent to the local daemon, which drops those whose URL the site policy does not allow (`Conn::dispatch_event`). They never leave the machine.
- **Upload confirmation (`file_done`):** uploaded file names and sizes (never file contents; which local paths may be selected is enforced by the daemon's `UploadPolicy` in `crates/browser/src/upload.rs`, which is off by default unless `--upload-dirs` is configured).
- **Visible-tab screenshots (`screenshot` in `extension/background.js`):** captures a PNG of a visible allowed tab via `tabs.captureVisibleTab`, verifying `expect_url` before and after capture. Note: screenshots capture everything visually rendered in the tab viewport, including cross-origin frames and plain-text values visible on screen (masked password fields render as dots).

### What the extension NEVER reads or transmits

- **Secrets and password fields:**
  - `input[type="password"]`, fields with `autocomplete` containing `one-time-code`, `current-password`, `new-password`, or `cc-*` (`isSecret`), `input[type="hidden"]`, and any field filled by the user through `browser_request_credentials` (`typed` `WeakSet` while non-empty) never have their values or validation messages read, listed, or emitted in events.
  - `crates/browser/src/forms.rs` (`name_looks_secret`) applies an additional server-side check on `form` output to strip values and validation messages for fields whose labels reference passwords, PINs, OTPs, 2FA/MFA codes, card numbers, CVV/CVC, or SSNs.
  - Write and key-probe paths (`set`, `append`, `typeText`, `keyProbe`, `credDescribe` in `extension/content.js`) additionally use `secretLike`, refusing automated reads/writes on fields masked by CSS (`-webkit-text-security`) or matching `SECRET_WORDS`. *(Known limitation: `snapshot` (`valueOf`) and `watch` (`onInput`) use `isSecret` rather than `secretLike`, so a non-password, non-secret-`autocomplete` text input without `typed` status can still expose its value in `snapshot`.)*
- **User-entered credentials (`extension/prompt.html` / `extension/prompt.js`):**
  - When `browser_request_credentials` opens `prompt.html`, the user types directly into the extension popup, which displays the browser-verified tab origin (`tabs.get`).
  - Typed values are sent in one internal `runtime.sendMessage` from `prompt.js` to `background.js` (`onPromptMessage`, verified by extension ID, exact `prompt.html#<uuid>` URL, and window ID) and written into the pinned DOM elements via `credFill`.
  - **Typed credential values are never sent to `deskhand-browser-host` or the `deskhand` daemon.** The daemon receives only field IDs categorized as `filled`, `empty`, `rejected`, or `gone`.
- **Hidden elements:** elements with `hidden`, `aria-hidden="true"`, `display:none`, or `visibility:hidden` are skipped by `snapshot`, `text`, `form`, and `links`.
- **Cross-origin and sandboxed iframes:** `frameState()` refuses to enter any sandboxed iframe, nested iframe, or frame whose `defaultView.origin !== window.origin`.
- **HTTP headers, cookies, and request/response bodies:** **Never read.** Even when the user explicitly turns on the Chrome debugger switch in `options.html`, `attach()` configures `Network.enable` with `{ maxTotalBufferSize: 1024, maxResourceBufferSize: 1024 }` and `onDebugEvent()` reads only request/error URLs (stripped of query strings, fragments, and credentials by `noQuery()`), HTTP error statuses (`>= 400`), status text, and `loadingFailed` error text. `scrub()` also strips query strings, fragments, and credentials from URLs inside console and exception messages.

## 5. Data retention

- **Extension persistence:** **None** for browsing history, page content, errors, or credentials.
  - The extension does not use `cookies`, `localStorage`, `IndexedDB`, or `chrome.storage.sync`.
  - On Chrome only, `chrome.storage.local` stores a single local boolean setting: `{ debugger: boolean }` (off/absent by default). Firefox does not use `storage`.
- **In-memory extension state:**
  - Owned tab IDs (`created`, `adopted`), active credential prompt state (`prompts`, `inflight`, `outcomes`), and per-tab debugger error buffers (`dbg`, capped at 50 entries) live strictly in service-worker memory.
  - Credential values are never placed in `outcomes`; uncollected `outcomes` expire automatically after `CRED_KEEP_MS` (15 minutes).
  - Error buffers are cleared on new document navigation, navigation to `about:blank`, `revert`, tab release/close, or daemon disconnect.
  - All owned tabs created by the daemon are closed and all debugger sessions are detached when the daemon disconnects.
- **Local daemon outside the extension:** If the user explicitly runs the local `deskhand` daemon with `--audit` or `--record`, audit logs record tool call metadata on the local machine (and never receive `browser_request_credentials` values), while `deskhand` trace recording skips browser calls (`crates/cli/src/main.rs`).
