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
- Hidden elements (`display:none`, `visibility:hidden`, `hidden`, `aria-hidden`) are invisible to the agent. iframes are not entered.
- Only http(s) pages. `file:`, `chrome:`, `about:` and extension pages are never allowed.
- Use a **separate browser profile** for agent work. Policy limits sites, but a profile with nothing sensitive logged in is the stronger boundary.

## Limits

- One tab is read at a time: the tab the agent opened or selected, else the active tab of the focused window. Other tabs appear by title and address only (and a tab on a forbidden site not even that).
- Element ids are positions from your latest read and stop working after the page changes address. Read again.
- Everything the agent does in a page is synthetic (`isTrusted: false`): `press` is `click()`, `browser_hover` sends pointer and mouse move events, `browser_press_key` sends keydown, keypress and keyup. Page handlers run; the browser's own defaults (typing a character, Tab moving focus, Enter submitting a form, CSS `:hover`, browser shortcuts) do not. Sites that insist on trusted events may ignore them. Effects of press, hover and keys are never read back.
- `browser_fill` replaces a value and reads it back twice (now, and 50 ms later, so a field that reverts it is reported). Text, textarea, contenteditable, checkbox and radio (`true`/`false`) and single `<select>` (by label or value). Never password fields, read-only or disabled fields.
- Not handled yet: iframes, shadow DOM (only the focused element inside an open shadow root), drag and drop, file inputs, `<select multiple>`, JS dialogs.
- Tested in Chrome for Testing and in a real Chromium page harness (the page agent: snapshot, append, fill, select, hover, keys); the service worker's tab commands are tested against a fake `chrome` object (`extension/test/background.mjs`), not in a browser with the extension loaded; **not** yet in Firefox/Zen or in a signed-in everyday Chrome. `captureVisibleTab` and the real tab events have only been exercised by those fakes.

## Tabs and pictures (what the extension asks for, and what it does not)

No permission was added. The manifest already has `tabs` and `<all_urls>`; `tabs.captureVisibleTab` is allowed by `<all_urls>` (or `activeTab`), so `browser_screenshot` needs nothing more, and there is no `debugger`, `webRequest`, `webNavigation` or `declarativeNetRequest`.

- The daemon opens and navigates tabs only after it has judged the address (`--allow-sites`). Without `webRequest` the extension cannot stop a redirect mid-flight, so the browser follows it, the extension reports the address the tab ended at, and the daemon judges that: a forbidden landing closes a tab the agent opened and blanks (`about:blank`) one it took over. The forbidden page was loaded by the browser but was never read, acted on or reported.
- The extension closes only tabs the daemon had it open or take over, and closes the ones it opened when the daemon connection drops. The daemon also closes a session's tabs when that session ends.
- A picture is of the visible tab only (the tab must be the one showing in its window: deskhand never switches tabs to take one), checked at the judged address before and after the capture. It shows everything rendered, including cross-origin frames the tree never enters.

## Tests

`node extension/test/run.mjs` runs the page agent in a real Chromium over the DevTools protocol (needs Node 22+ and a Chromium; Playwright's cached one is found automatically, or set `DESKHAND_CHROMIUM`). `cargo test` runs it too and prints SKIPPED if it cannot.
