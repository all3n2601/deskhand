# deskhand browser extension

Lets a **local deskhand daemon** read and operate web pages in your browser. It does nothing on its own: it talks only to the native host (`deskhand-browser-host`) that the browser launches, which talks only to a daemon running on this machine.

## Install (Chrome / Chromium)

```sh
cargo build                                    # builds deskhand and deskhand-browser-host
extension/build.sh chrome                      # -> extension/dist/chrome
deskhand browser install --browser chrome      # registers the native host (see "What install does")
# chrome://extensions > Developer mode > Load unpacked > extension/dist/chrome
deskhand daemon --browser-bridge --allow Chrome --allow-sites example.com,docs.rs
deskhand tree Chrome --daemon
```

The extension id is pinned by a public key in `manifest.chrome.json` (`fakedaknbclodkmheppfhhbnnobmlmhd`), so the host manifest can name exactly one allowed extension. Firefox/Zen: `extension/build.sh firefox`, `deskhand browser install --browser firefox` (or `zen`), then load it from `about:debugging` as a temporary add-on (a permanent install needs Mozilla signing, not done).

## What install does

- Copies `deskhand-browser-host` to `~/Library/Application Support/deskhand/bin/` (Linux: `~/.local/share/deskhand/bin/`) and writes `dev.deskhand.engine.json` into your browser's native-messaging folder, pointing at that copy and allowing only the extension id above.
- It never touches other tools' manifests (`dev.deskhand.desktop.json`, anything from other projects). `deskhand browser uninstall --browser chrome` removes only its own file.
- **Why a copy:** on macOS a program the browser launches cannot read `~/Desktop`, `~/Documents` or `~/Downloads`; a host left in a build directory there hangs forever on a permission prompt you never see. Re-run `install` after rebuilding to refresh the copy.

## Safety model, in plain terms

This extension asks for access to **all sites** (`<all_urls>`) because it must be able to act on whichever page you point an agent at. That is a lot of power, so the daemon limits it:

- **No default site policy.** `daemon --browser-bridge` refuses to start unless you pass `--allow-sites a.com,b.org` (those sites and their subdomains) or, explicitly, `--allow-all-sites`. `--deny-sites` always wins.
- Tabs on other sites show up as `[blocked by site policy]`: no title, no address, no content. Their pages are never read.
- Before every action the daemon re-checks the tab's current address, and the extension re-checks it again at the moment it acts, so a page that navigates (or redirects) after you read it cannot receive an action meant for the previous page.
- Password fields are listed but their values are never sent, and the agent cannot type into them. They also produce no events.
- Hidden elements (`display:none`, `visibility:hidden`, `hidden`, `aria-hidden`) are invisible to the agent. A same-origin iframe of the page (not sandboxed, one level deep) is read and acted in as part of the page; any other frame is listed by `browser_frames` and never entered.
- Only http(s) pages. `file:`, `chrome:`, `about:` and extension pages are never allowed.
- Use a **separate browser profile** for agent work. Policy limits sites, but a profile with nothing sensitive logged in is the stronger boundary.

## Limits

- One tab is read at a time: the tab the agent opened or selected, else the active tab of the focused window. Other tabs appear by title and address only (and a tab on a forbidden site not even that).
- Element ids are positions from your latest read and stop working after the page changes address. Read again.
- Everything the agent does in a page is synthetic (`isTrusted: false`): `press` is `click()`, `browser_hover` sends pointer and mouse move events, `browser_press_key` sends keydown, keypress and keyup. Page handlers run; the browser's own defaults (typing a character, Tab moving focus, Enter submitting a form, CSS `:hover`, browser shortcuts) do not. Sites that insist on trusted events may ignore them. Effects of press, hover and keys are never read back.
- `browser_fill` replaces a value and reads it back twice (now, and 50 ms later, so a field that reverts it is reported). Text, textarea, contenteditable, checkbox and radio (`true`/`false`) and single `<select>` (by label or value). Never password fields, read-only or disabled fields. With `entries` the daemon fills up to 40 fields in one call, each through that same `set` and read-back, and reports only the ones the page did not keep; `node extension/test/batch-fill.mjs` checks it end to end in headless Chrome for Testing.
- Not handled yet: frames of another origin, sandboxed frames and frames inside frames (listed by `browser_frames`, never entered), typing and key presses into a frame, shadow DOM (only the focused element inside an open shadow root), drag and drop, file inputs, `<select multiple>`, JS dialogs.
- Tested in Chrome for Testing and in a real Chromium page harness (the page agent: snapshot, append, fill, select, hover, keys); the service worker's tab commands are tested against a fake `chrome` object (`extension/test/background.mjs`). **Firefox family:** the whole chain (extension, native host, daemon, `deskhand mcp`) is tested in a real headless **Zen 1.27b** (see "Firefox and Zen" below). Not tested: Firefox itself (not installed where this was written), a signed-in everyday Chrome or Zen, and the permanent install (needs Mozilla signing).

## Tabs and pictures (what the extension asks for, and what it does not)

No permission was added for the picture. The manifest already has `tabs` and `<all_urls>`; `tabs.captureVisibleTab` is allowed by `<all_urls>` (or `activeTab`), so `browser_screenshot` needs nothing more, and there is no `webRequest`, `webNavigation` or `declarativeNetRequest`. The `debugger` permission is held (Chrome cannot make it optional) but unused until the person turns the switch on in the options page (see the last section).

- The daemon opens and navigates tabs only after it has judged the address (`--allow-sites`). Without `webRequest` the extension cannot stop a redirect mid-flight, so the browser follows it, the extension reports the address the tab ended at, and the daemon judges that: a forbidden landing closes a tab the agent opened and blanks (`about:blank`) one it took over. The forbidden page was loaded by the browser but was never read, acted on or reported.
- The extension closes only tabs the daemon had it open or take over, and closes the ones it opened when the daemon connection drops. The daemon also closes a session's tabs when that session ends.
- A picture is of a tab that is showing in its window: a tab the agent opened lives in a window of its own (opened without focus) and is shown there for the picture, a tab of the person's is never switched to (it must already be showing), checked at the judged address before and after the capture. It shows everything rendered, including cross-origin frames the tree never enters.

## Firefox and Zen

`node extension/test/firefox.mjs [browser binary]` (also `DESKHAND_FIREFOX=...`; exit 77 if there is no browser) starts the browser **headless with its own throwaway profile and `--no-remote`** (your own Firefox or Zen is not touched), installs `extension/build.sh firefox` as a temporary add-on over WebDriver BiDi, starts a private daemon and bridge socket, serves `extension/test/page.html` from `127.0.0.1`, and drives the `browser_*` tools through `deskhand mcp`, checking the result in the real page over BiDi:

- the extension connects through the native host to the daemon;
- open a tab on an allowed page; a snapshot lists the form, but not a password's value or hidden elements;
- fill a text field, a select, a checkbox and a contenteditable, each read back in the page; a password field is refused and unchanged;
- press runs the page's handler; hover and a key press reach the page as events;
- navigate within an allowed host; a host the policy does not list is refused for open and for navigate;
- a screenshot of a tab the agent opened works without selecting it (it lives in a window of its own);
- close a tab; the tabs a session opened close when it ends.

It needs `dev.deskhand.engine.json` in `~/Library/Application Support/Mozilla/NativeMessagingHosts` (Firefox and Zen both read it): if it is not there the test installs it with `deskhand browser install --browser firefox` and removes it at the end; if it is there it is used and left. **Result:** 12 of 12 passed on Zen 1.27b (twice in a row); Firefox itself has not been run. It is opt-in (it starts a browser), not part of `cargo test`.

Found by it: over a daemon, the tab operations that change the browser (open, navigate, select, close) need the app lease, and the client took it only for ordinary actions, so an agent's first `browser_open_tab` answered `no_lease` with no tool to recover (fixed: the client takes the lease on first use, as it does for an action).

## Staying connected (health check and reconnect)

The extension's only link to the daemon is its native-messaging port. A Manifest V3 service worker can be stopped by the browser, which closes the port, and a host or daemon can stop answering with the port still open. Three things keep the link up without anyone reloading the extension:

- **Keepalive alarm** (Chrome: the `alarms` permission, which shows no install warning): an alarm every 30 s, the shortest period Chrome allows (from Chrome 120, which `minimum_chrome_version` requires); after 10 failed connection attempts in a row with no daemon ever answering it slows to every 5 minutes (then 10, then 15) and is back to 30 s once a connection succeeds, so someone who never runs the daemon is not woken twice a minute. Alarms outlive the worker and start it again, and its handler reconnects if the port is gone. Without it a stopped worker stayed disconnected until some tab event happened to wake it. Firefox's manifest does not ask for `alarms`; the code checks for the API and does without it there.
- **Watchdog:** while connected the worker pings the daemon every 5 s. After three pings with nothing heard back (15 to 20 s) it drops the port, which ends the host, and connects again. Anything from the daemon counts as an answer.
- **Backoff:** reconnect attempts wait 1 s, 2 s, 4 s ... up to 30 s while there is no daemon. They start from 1 s again only once a connection has stayed up for 20 s: two profiles of one browser replace each other's connection, and a reset on every connect would have them take it back from each other every second.

The daemon pings the other way every 2 s. An extension that has not answered for 6 s is *silent*: calls to it fail at once with `unavailable` and a detail saying it is reconnecting (rather than each waiting the 10 s call timeout), calls already waiting are woken, and `deskhand doctor` says when the browser was last heard from and whether it answers pings. A late answer heals it. A reconnect is a new connection: as before, the daemon keeps no tab state from the old one, the extension has closed the tabs it opened, and the tools refuse the old tab rather than act on the person's.

On the wire this is additive: the extension's `hello` and the daemon's `ready` each carry `"ping": 1`, and either side answers `{"type":"ping"}` with `{"type":"pong"}`. An extension that does not say so is never pinged or judged; an older daemon does not say so, and the watchdog then only reconnects when the port closes.

`node extension/test/reconnect.mjs` checks this in a headless Chrome for Testing with a throwaway profile (exit 77 without one): it suspends the native host (a link that goes quiet) and stops the service worker over DevTools, and checks the calls in between and the first call after. `node extension/test/background.mjs` covers the watchdog, the alarm and the backoff against a fake browser; `crates/browser/tests/liveness.rs` the daemon's side.

## Tests

`node extension/test/run.mjs` runs the page agent in a real Chromium over the DevTools protocol (needs Node 22+ and a Chromium; Playwright's cached one is found automatically, or set `DESKHAND_CHROMIUM`). `cargo test` runs it too and prints SKIPPED if it cannot.

## Credentials: the person types

`browser_request_credentials` opens `prompt.html`, a small popup window of the extension, for the person. The daemon never waits for them (it serves every session from one lock): the service worker opens the window and answers at once with a ticket; the daemon asks how it stands with `credentials_status` (`pending`, or the outcome: asking again gives the same answer until the daemon ends it, so a lost reply is not a lost answer) and can withdraw it with `credentials_cancel`. The worker owns the deadline from the moment it receives the request, and ends the request on an answer, the deadline, a cancel, the window closing, the tab being removed or let go of (`release`, `revert`, `close`) or reporting another address, and the daemon disconnecting. A prompt window left by a restarted worker (whose requests lived in its memory) is closed when the new one starts, and a window that finds its request unknown says so and closes.

The prompt names the origin the browser reports for the tab (`tabs.get`, never the page's or the model's words), shows the reason the model gave (format and control characters removed) and one input per field with the page's own label (a password, or a field the page treats as secret, is always a masked input, whatever kind the model gave), and answers once. It takes no keyboard focus by itself and its submit button is disabled for the first 600 ms, so a keystroke the person was making in the page cannot land in it. Request ids are random UUIDs and the prompt page's address carries one: only the extension's own prompt page, at exactly that address and in the window the worker opened, can read the request or answer it (the page is in a window, so its sender has a tab too; what tells it from a content script, whose sender.url is the web page, is that address). The values go from the prompt page to the worker in one message and from there into the page agent's `cred_fill`, which writes with the native setter and then fires `input` and `change`.

The page agent pins each field when it is described (under a random token only it knows; the model's ids can be renumbered by a later snapshot): a fill finds that very element, still connected, still the same kind with the same label, or reports it gone. It finds every field that is still what the person was shown before it writes the first. From the moment a value is written the field counts as a secret to the page agent, for as long as it holds anything (a page that rewrites the value has not made it less secret): snapshots, the form snapshot, validation messages and `watch` events leave its value out, and `set`/`append` refuse it. A screenshot is not covered: it shows the screen, where a username, an email or a plain code is visible (a masked value is dots). `node extension/test/background.mjs` covers the worker's half against a fake browser, `node extension/test/run.mjs` the page agent's.

## The debugger switch (Chrome only)

`browser_upload_file` uses it too: the page agent remembers the file input it was told to use (under a random token; nothing is written into the page, whose script could see a mark and move it to another input), the debugger asks the page agent's own world for that element and calls `DOM.setFileInputFiles`, and the page agent reads back the names and sizes. Which files may go is the daemon's decision alone (`--upload-dirs`); the extension only checks the field (an enabled file input, not a folder picker, one file unless it is `multiple`).

`browser_press_key` (a real Enter, Tab, Escape or Backspace), `browser_handle_dialog` and `browser_page_errors` need Chrome's `debugger` permission. Chrome does not allow that permission to be optional, so the manifest declares it (with `storage`) and Chrome lists it when the extension is installed. What keeps it unused is a switch on the extension's options page (`options.html`): `debugger` in extension storage, **off until the person turns it on**. The service worker reads it before every use; turning it off detaches every tab at once. While it is on, the extension attaches the debugger to a tab the moment the daemon opens or takes over that tab, enables only `Page`, `Runtime`, `Log` and `Network` (the last for addresses and statuses: Chrome delivers request and response headers inside those events, but the extension ignores them, never stores or forwards them, and never asks for cookies or bodies), and detaches when the tab is released, closed, or the daemon disconnects. Chrome shows its "is debugging this browser" bar on those tabs. Firefox has no such API and answers `unsupported`.

Tests turn the switch on by writing `{debugger: true}` to the extension's storage from its options page over the DevTools protocol. `node extension/test/background.mjs` checks the debugger code against a fake `chrome.debugger`; the real thing is checked by hand in headless Chrome for Testing.
