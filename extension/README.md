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
- Everything the agent does in a page is synthetic (`isTrusted: false`): `press` is `click()`, `browser_hover` sends pointer and mouse move events, `browser_press_key` sends keydown, keypress and keyup. Page handlers run; the browser's own defaults (typing a character, Tab moving focus, Enter submitting a form, CSS `:hover`, browser shortcuts) do not. Sites that insist on trusted events may ignore them. Effects of press, hover and synthetic keys are never read back. With the debugger switch on (below), some keys and some typing are real instead: see there.
- `browser_fill` replaces a value and reads it back twice (now, and 50 ms later, so a field that reverts it is reported). Text, textarea, contenteditable, checkbox and radio (`true`/`false`) and single `<select>` (by label or value). Never password fields, read-only or disabled fields.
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

## Tests

`node extension/test/run.mjs` runs the page agent in a real Chromium over the DevTools protocol (needs Node 22+ and a Chromium; Playwright's cached one is found automatically, or set `DESKHAND_CHROMIUM`). `cargo test` runs it too and prints SKIPPED if it cannot.

## Credentials: the person types

`browser_request_credentials` opens `prompt.html`, a small popup window of the extension, for the person. The daemon never waits for them (it serves every session from one lock): the service worker opens the window and answers at once with a ticket; the daemon asks how it stands with `credentials_status` (`pending`, or the outcome: asking again gives the same answer until the daemon ends it, so a lost reply is not a lost answer) and can withdraw it with `credentials_cancel`. The worker owns the deadline from the moment it receives the request, and ends the request on an answer, the deadline, a cancel, the window closing, the tab being removed or let go of (`release`, `revert`, `close`) or reporting another address, and the daemon disconnecting. A prompt window left by a restarted worker (whose requests lived in its memory) is closed when the new one starts, and a window that finds its request unknown says so and closes.

The prompt names the origin the browser reports for the tab (`tabs.get`, never the page's or the model's words), shows the reason the model gave (format and control characters removed) and one input per field with the page's own label (a password, or a field the page treats as secret, is always a masked input, whatever kind the model gave), and answers once. It takes no keyboard focus by itself and its submit button is disabled for the first 600 ms, so a keystroke the person was making in the page cannot land in it. Request ids are random UUIDs and the prompt page's address carries one: only the extension's own prompt page, at exactly that address and in the window the worker opened, can read the request or answer it (the page is in a window, so its sender has a tab too; what tells it from a content script, whose sender.url is the web page, is that address). The values go from the prompt page to the worker in one message and from there into the page agent's `cred_fill`, which writes with the native setter and then fires `input` and `change`.

The page agent pins each field when it is described (under a random token only it knows; the model's ids can be renumbered by a later snapshot): a fill finds that very element, still connected, still the same kind with the same label, or reports it gone. It finds every field that is still what the person was shown before it writes the first. From the moment a value is written the field counts as a secret to the page agent, for as long as it holds anything (a page that rewrites the value has not made it less secret): snapshots, the form snapshot, validation messages and `watch` events leave its value out, and `set`/`append` refuse it. A screenshot is not covered: it shows the screen, where a username, an email or a plain code is visible (a masked value is dots). `node extension/test/background.mjs` covers the worker's half against a fake browser, `node extension/test/run.mjs` the page agent's.

## The debugger switch (Chrome only)

`browser_upload_file` uses it too: the page agent remembers the file input it was told to use (under a random token; nothing is written into the page, whose script could see a mark and move it to another input), the debugger asks the page agent's own world for that element and calls `DOM.setFileInputFiles`, and the page agent reads back the names and sizes. Which files may go is the daemon's decision alone (`--upload-dirs`); the extension only checks the field (an enabled file input, not a folder picker, one file unless it is `multiple`).

`browser_press_key` (a real Enter, Tab, Escape, Backspace, Delete, arrow, Home, End, PageUp or PageDown, and shift with an arrow, Home or End to select), real typing in `type_text` (below), `browser_handle_dialog` and `browser_page_errors` need Chrome's `debugger` permission. Chrome does not allow that permission to be optional, so the manifest declares it (with `storage`) and Chrome lists it when the extension is installed. What keeps it unused is a switch on the extension's options page (`options.html`): `debugger` in extension storage, **off until the person turns it on**. The service worker reads it before every use; turning it off detaches every tab at once. While it is on, the extension attaches the debugger to a tab the moment the daemon opens or takes over that tab, enables only `Page`, `Runtime`, `Log` and `Network` (the last for addresses and statuses: no headers, cookies or bodies are read), and detaches when the tab is released, closed, or the daemon disconnects. Chrome shows its "is debugging this browser" bar on those tabs. Firefox has no such API and answers `unsupported`.

**Real keys and real typing (R6.8).** With the switch on, in a tab the agent holds:
- `browser_press_key` sends Enter, Tab, Escape, Backspace, Delete, the arrows, Home, End, PageUp and PageDown as real keys (`Input.dispatchKeyEvent`), and shift with an arrow, Home or End (it selects; no other modifier is ever real: cmd, ctrl and alt chords and shift+Tab stay synthetic). Before each, the page agent reads what has focus: Backspace and Delete need a focused field that is not a secret; no key goes into a frame; Up and Down are not sent to a native select (they change its choice and on a Mac open its menu: `browser_select_option` sets it); Enter is judged and bound as before. The answer says where the caret is afterwards (`caret at 3`, `selected 0 to 5`). On macOS each key carries the editing command a Mac's key bindings give it (`moveLeft`, `deleteForward` ...), without which Chrome does not move the caret for a debugger key; Home and End in a text field move to the start and end of the line, as on Windows and Linux.
- `type_text` types with real keys when the synthetic insert cannot fill the field: when the focused field has its own `keydown`, `keypress` or `keyup` listener (read through `DOMDebugger.getEventListeners`; an input mask such as MM/DD/YYYY, which a synthetic insert can seem to fill while the mask holds nothing), or when the page cancelled or put back the synthetic insert, leaving the field as it was. Never after a synthetic insert that changed the field (the text would go in twice), never into a rich editor (its edits already go through the browser's edit commands). Each character a US keyboard has is a key down with its text and a key up (key, code and key code as a page reads them, shift held where it would be); anything else, and a line break, goes in through `Input.insertText` (never an Enter key). Before every key the page agent checks that focus is still on the field it judged and that it is still not a secret: if not, typing stops there. The field is then read back: verified when it holds what was typed, or the same letters and digits laid out by the page (`01152024` shown as `01/15/2024`); otherwise the answer says `verify_failed` and shows what the field holds. At most 2,000 characters, sent to the extension 32 at a time. The same fields are refused as for the synthetic insert (a password, a code, a card detail, a PIN, a read-only field).
- `browser_fill` sets a `date`, `time`, `datetime-local`, `month` or `week` input from its ISO value with or without the switch (no debugger needed): a value the browser would not hold (`2024-02-30`, `9:30`) is refused, not written; the field gets `input` and `change` as from its picker, and is read back. A card expiry (`autocomplete="cc-exp"`) is a secret and refused.

Tests turn the switch on by writing `{debugger: true}` to the extension's storage from its options page over the DevTools protocol. `node extension/test/background.mjs` checks the debugger code against a fake `chrome.debugger`; the real thing is checked by hand in headless Chrome for Testing.
