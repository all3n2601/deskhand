// Runs extension/background.js in Node against a fake `chrome` (tabs, windows, native port), to check
// what the service worker does with tab commands: which tabs it will close, what it reports after a
// redirect, what it cleans up when the daemon goes away. Not a browser: the real tabs/captureVisibleTab
// APIs are only exercised by hand (see extension/README.md).
//   node extension/test/background.mjs   -> exit 0 pass, 1 fail
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const here = dirname(fileURLToPath(import.meta.url));
const source = readFileSync(resolve(here, "../background.js"), "utf8");

let failed = 0;
const check = (name, ok, extra = "") => { console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : "  " + extra}`); if (!ok) failed++; };

// ---- a small fake browser ----
function makeBrowser() {
  const tabs = new Map();
  let nextId = 100;
  const updated = [];
  const log = { removed: [], captured: [], windows: [] };
  const fire = (id, info) => updated.slice().forEach((f) => f(id, info, tabs.get(id)));
  const sent = [];
  const listeners = { message: [], disconnect: [] };
  const port = {
    postMessage: (m) => sent.push(m),
    onMessage: { addListener: (f) => listeners.message.push(f) },
    onDisconnect: { addListener: (f) => listeners.disconnect.push(f) },
  };
  const b = {
    tabs, log, sent, port, listeners,
    redirects: new Map(),   // url -> where the "server" sends the tab
    hang: new Set(),        // urls that never finish loading
    add: (t) => { const id = t.id ?? nextId++; tabs.set(id, { id, windowId: 1, index: id, active: false, status: "complete", title: "", ...t }); return id; },
    fire,
    lastWindow: 1,
  };
  const land = (id, url) => {
    const t = tabs.get(id);
    t.status = "loading"; t.pendingUrl = url;
    setTimeout(() => {
      fire(id, { status: "loading" });
      if (b.hang.has(url)) return;
      t.url = b.redirects.get(url) ?? url; t.pendingUrl = undefined; t.title = "title of " + t.url; t.status = "complete";
      fire(id, { status: "complete" });
    }, 5);
  };
  const chrome = {
    runtime: { connectNative: () => port, getManifest: () => ({ version: "0.1.0" }), lastError: null, onMessage: { addListener() {} } },
    tabs: {
      query: async () => [...tabs.values()],
      get: async (id) => { if (!tabs.has(id)) throw new Error("No tab with id: " + id); return { ...tabs.get(id) }; },
      create: async ({ url, active, windowId }) => { const id = b.add({ url: "", active: !!active, status: "loading", pendingUrl: url, windowId: windowId ?? 1 }); if (active) for (const t of tabs.values()) if (t.windowId === (windowId ?? 1)) t.active = t.id === id; land(id, url); return { ...tabs.get(id) }; },
      update: async (id, props) => {
        if (!tabs.has(id)) throw new Error("No tab with id: " + id);
        if (props.url) land(id, props.url);
        if (props.active) { const w = tabs.get(id).windowId; for (const t of tabs.values()) if (t.windowId === w) t.active = t.id === id; }
        return { ...tabs.get(id) };
      },
      remove: async (id) => { log.removed.push(id); tabs.delete(id); },
      captureVisibleTab: async (windowId, opts) => { log.captured.push([windowId, opts.format]); return "data:image/png;base64," + b.png; },
      onUpdated: { addListener: (f) => updated.push(f), removeListener: (f) => { const i = updated.indexOf(f); if (i >= 0) updated.splice(i, 1); } },
      onActivated: { addListener() {} },
    },
    windows: {
      create: async ({ url, focused }) => {
        const id = ++b.lastWindow; log.windows.push({ id, focused });
        const tid = b.add({ url: "", active: true, status: "loading", pendingUrl: url, windowId: id }); land(tid, url);
        return { id, tabs: [{ ...tabs.get(tid) }] };
      },
      get: async (id) => { if (![...tabs.values()].some((t) => t.windowId === id) && id !== 1) throw new Error("No window with id: " + id); return { id }; },
    },
    scripting: { executeScript: async () => { throw new Error("not scriptable in this fake"); } },
  };
  b.png = Buffer.from("PNGBYTES").toString("base64");
  // timers run 50x faster so the 8 s load limit is a fraction of a second
  const fast = (f, ms, ...a) => setTimeout(f, Math.max(1, Math.floor((ms ?? 0) / 50)), ...a);
  const ctx = vm.createContext({
    chrome, navigator: { userAgent: "Chrome" }, setTimeout: fast, clearTimeout, console, Uint8Array, Blob, atob, btoa, String, Math, Number, Set, Map, Promise, Array, Object,
    createImageBitmap: async () => ({ width: b.picture.w, height: b.picture.h }),
    OffscreenCanvas: class { constructor(w, h) { this.w = w; this.h = h; b.canvas = [w, h]; } getContext() { return { drawImage() {} }; } async convertToBlob() { return new Blob([Buffer.from("SMALLER")]); } },
  });
  b.picture = { w: 800, h: 600 };
  vm.runInContext(source, ctx);
  return b;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let n = 0;
async function ask(b, msg) {
  const id = ++n;
  const before = b.sent.length;
  for (const f of b.listeners.message) await f({ id, ...msg });
  for (let i = 0; i < 200; i++) {
    const r = b.sent.slice(before).find((m) => m.id === id);
    if (r) return r;
    await sleep(5);
  }
  throw new Error("no answer to " + JSON.stringify(msg));
}

{
  const b = makeBrowser();
  check("it says hello with its browser name", b.sent[0]?.type === "hello" && b.sent[0].browser === "chrome");
  const mine = b.add({ url: "https://mine.test/", title: "mine", active: true });
  const theirs = b.add({ url: "https://theirs.test/", title: "theirs" });

  // open
  let r = await ask(b, { cmd: "open_tab", url: "https://a.test/page" });
  check("open_tab opens a tab in a window of its own, without focus, and answers once it has loaded", r.ok?.url === "https://a.test/page" && r.ok?.title === "title of https://a.test/page" && r.ok?.loading === false && b.tabs.get(r.ok.tab).windowId !== 1 && b.log.windows.length === 1 && b.log.windows[0].focused === false && b.tabs.get(mine).active === true, JSON.stringify(r));
  const opened = r.ok.tab;
  const second = (await ask(b, { cmd: "open_tab", url: "https://a.test/second" })).ok.tab;
  check("the next tab goes to the same window, and the person's window is never touched", b.log.windows.length === 1 && b.tabs.get(second).windowId === b.tabs.get(opened).windowId && b.tabs.get(mine).active === true && b.tabs.get(theirs).windowId === 1);
  await ask(b, { cmd: "close", tab: second });
  check("it refuses anything but http(s), even if the daemon forgot to", (await ask(b, { cmd: "open_tab", url: "javascript:alert(1)" })).err === "invalid_input" && (await ask(b, { cmd: "open_tab", url: "file:///etc/passwd" })).err === "invalid_input" && (await ask(b, { cmd: "navigate", tab: opened, url: "chrome://settings" })).err === "invalid_input");
  check("those refusals created no tab", [...b.tabs.keys()].length === 3);

  // redirects are reported, not hidden
  b.redirects.set("https://short.test/x", "https://elsewhere.test/landing");
  r = await ask(b, { cmd: "open_tab", url: "https://short.test/x" });
  check("a redirect is reported by where the tab ended up", r.ok?.url === "https://elsewhere.test/landing", JSON.stringify(r));
  const redirected = r.ok.tab;
  r = await ask(b, { cmd: "navigate", tab: opened, url: "https://short.test/x" });
  check("navigate also reports the final address", r.ok?.url === "https://elsewhere.test/landing" && r.ok?.tab === opened, JSON.stringify(r));

  // slow pages
  b.hang.add("https://slow.test/");
  r = await ask(b, { cmd: "navigate", tab: opened, url: "https://slow.test/" });
  check("a page that does not finish in time is reported as still loading, with its address", r.ok?.loading === true && r.ok?.url === "https://slow.test/", JSON.stringify(r));

  r = await ask(b, { cmd: "tabs" });
  check("the tab list says which tab is still loading, so a read after an action can wait for it", r.ok.find((t) => t.tab === opened)?.loading === true && r.ok.filter((t) => t.loading).length === 1, JSON.stringify(r));

  // ownership
  check("navigate refuses a tab it was not given", (await ask(b, { cmd: "navigate", tab: theirs, url: "https://a.test/" })).err === "not_found" && b.tabs.get(theirs).url === "https://theirs.test/");
  check("close refuses a tab it was not given", (await ask(b, { cmd: "close", tab: theirs })).err === "not_found" && b.tabs.has(theirs) && !b.log.removed.includes(theirs));
  check("close refuses the person's own active tab too", (await ask(b, { cmd: "close", tab: mine })).err === "not_found" && b.tabs.has(mine));
  check("revert refuses a tab it was not given", (await ask(b, { cmd: "revert", tab: theirs, close: true })).err === "not_found" && b.tabs.has(theirs));

  // select adopts
  check("select refuses when the tab is no longer at the address the daemon judged", (await ask(b, { cmd: "select", tab: theirs, expect_url: "https://something-else.test/" })).err === "not_found" && b.tabs.get(theirs).active === false);
  check("a refused select did not adopt: the tab still cannot be closed", (await ask(b, { cmd: "close", tab: theirs })).err === "not_found");
  r = await ask(b, { cmd: "select", tab: theirs, expect_url: "https://theirs.test/" });
  check("select shows the tab and answers with its address", r.ok?.url === "https://theirs.test/" && b.tabs.get(theirs).active === true && b.tabs.get(mine).active === false, JSON.stringify(r));
  check("an adopted tab can now be closed", (await ask(b, { cmd: "close", tab: theirs })).ok !== undefined && !b.tabs.has(theirs));

  // revert
  r = await ask(b, { cmd: "revert", tab: redirected, close: true });
  check("revert with close removes an agent tab", r.ok !== undefined && !b.tabs.has(redirected));
  r = await ask(b, { cmd: "revert", tab: opened, close: false });
  check("revert without close sends the tab to a blank page instead", r.ok !== undefined && b.tabs.get(opened).pendingUrl === "about:blank" || b.tabs.get(opened).url === "about:blank");

  // release
  const adoptedAgain = b.add({ url: "https://again.test/", title: "again" });
  await ask(b, { cmd: "select", tab: adoptedAgain, expect_url: "https://again.test/" });
  check("release lets go of an adopted tab without closing it", (await ask(b, { cmd: "release", tab: adoptedAgain })).ok !== undefined && b.tabs.has(adoptedAgain));
  check("a released tab can no longer be closed", (await ask(b, { cmd: "close", tab: adoptedAgain })).err === "not_found");

  // select without showing: the person's view is not touched, the tab is still taken over
  const still = b.add({ url: "https://still.test/", title: "still" });
  const viewBefore = [...b.tabs.values()].filter((t) => t.active).map((t) => t.id).sort().join();
  r = await ask(b, { cmd: "select", tab: still, expect_url: "https://still.test/", show: false });
  check("select with show:false adopts the tab and answers with its address", r.ok?.url === "https://still.test/", JSON.stringify(r));
  check("and shows nothing: the tab was not activated and no other tab changed", b.tabs.get(still).active === false && [...b.tabs.values()].filter((t) => t.active).map((t) => t.id).sort().join() === viewBefore);
  check("a tab taken over that way is the agent's: it can be navigated", (await ask(b, { cmd: "navigate", tab: still, url: "https://still2.test/" })).ok?.url === "https://still2.test/");
  check("and let go, left open", (await ask(b, { cmd: "release", tab: still })).ok !== undefined && b.tabs.has(still) && (await ask(b, { cmd: "navigate", tab: still, url: "https://a.test/" })).err === "not_found");
  // letting go of a tab the agent opened leaves it open too (the daemon asks for this to preserve a tab)
  const kept = (await ask(b, { cmd: "open_tab", url: "https://kept.test/" })).ok.tab;
  b.log.removed.length = 0;
  check("release of an agent's own tab keeps it open", (await ask(b, { cmd: "release", tab: kept })).ok !== undefined && b.tabs.has(kept) && !b.log.removed.includes(kept));
  check("it is no longer the agent's, so it cannot be closed or navigated", (await ask(b, { cmd: "close", tab: kept })).err === "not_found" && (await ask(b, { cmd: "navigate", tab: kept, url: "https://a.test/" })).err === "not_found");

  // disconnect
  const keepAdopted = b.add({ url: "https://keep.test/", title: "keep" });
  await ask(b, { cmd: "select", tab: keepAdopted, expect_url: "https://keep.test/" });
  const c1 = (await ask(b, { cmd: "open_tab", url: "https://c1.test/" })).ok.tab;
  const c2 = (await ask(b, { cmd: "open_tab", url: "https://c2.test/" })).ok.tab;
  b.log.removed.length = 0;
  for (const f of b.listeners.disconnect) f();
  await sleep(20);
  check("when the daemon goes away the tabs the agent opened are closed", b.log.removed.includes(c1) && b.log.removed.includes(c2) && !b.tabs.has(c1) && !b.tabs.has(c2));
  check("and the person's tabs, adopted or not, stay open", b.tabs.has(keepAdopted) && b.tabs.has(mine) && !b.log.removed.includes(keepAdopted) && !b.log.removed.includes(mine));
  check("a tab opened before the disconnect cannot be closed afterwards (ownership was cleared)", (await ask(b, { cmd: "close", tab: keepAdopted })).err === "not_found");
}

// ---- screenshot ----
{
  const b = makeBrowser();
  const shown = b.add({ url: "https://s.test/", title: "s", active: true });
  const hidden = b.add({ url: "https://h.test/", title: "h", active: false });
  let r = await ask(b, { cmd: "screenshot", tab: shown, expect_url: "https://s.test/", max_side: 1568 });
  check("a visible tab at the judged address is captured as-is when it is small enough", r.ok?.png_b64 === b.png && r.ok?.width === 800 && r.ok?.height === 600 && b.log.captured.length === 1 && b.log.captured[0][1] === "png", JSON.stringify(r).slice(0, 200));
  r = await ask(b, { cmd: "screenshot", tab: shown, expect_url: "https://s.test/", max_side: 400 });
  check("a bigger picture is shrunk to the requested longest side", r.ok?.width === 400 && r.ok?.height === 300 && JSON.stringify(b.canvas) === "[400,300]" && r.ok.png_b64 === Buffer.from("SMALLER").toString("base64"), JSON.stringify(r).slice(0, 200));
  const taken = b.log.captured.length;
  check("a tab that is not showing is never captured", (await ask(b, { cmd: "screenshot", tab: hidden, expect_url: "https://h.test/" })).err === "not_found" && b.log.captured.length === taken);
  check("a tab that has moved since the daemon looked is never captured", (await ask(b, { cmd: "screenshot", tab: shown, expect_url: "https://elsewhere.test/" })).err === "not_found" && b.log.captured.length === taken);
}
{
  // tabs the daemon opened sit in a window of their own: any of them can be shown there and photographed
  const b = makeBrowser();
  const mine = b.add({ url: "https://mine.test/", title: "mine", active: true });
  const a1 = (await ask(b, { cmd: "open_tab", url: "https://one.test/" })).ok.tab;
  const a2 = (await ask(b, { cmd: "open_tab", url: "https://two.test/" })).ok.tab;
  check("the newest tab of the agent window is showing, the older one is behind it", b.tabs.get(a2).active && !b.tabs.get(a1).active);
  let r = await ask(b, { cmd: "screenshot", tab: a1, expect_url: "https://one.test/", max_side: 1568 });
  check("a tab the daemon opened is photographed even when another tab of its window is in front", r.ok?.png_b64 === b.png && b.tabs.get(a1).active && b.tabs.get(mine).active && b.log.captured.length === 1 && b.log.captured[0][0] === b.tabs.get(a1).windowId, JSON.stringify(r).slice(0, 200));
  const theirs = b.add({ url: "https://theirs.test/", title: "theirs", active: false });
  await ask(b, { cmd: "select", tab: theirs });
  b.tabs.get(mine).active = true; b.tabs.get(theirs).active = false;
  const taken = b.log.captured.length;
  check("a tab of the person's that is not showing is never brought forward for a picture", (await ask(b, { cmd: "screenshot", tab: theirs, expect_url: "https://theirs.test/" })).err === "not_found" && b.log.captured.length === taken && b.tabs.get(mine).active);
  const gone = b.tabs.get(a1).windowId;
  {
    // two opens at once (two sessions, no window yet) make one window
    const c = makeBrowser();
    c.add({ url: "https://mine.test/", title: "mine", active: true });
    const [x, y] = await Promise.all([ask(c, { cmd: "open_tab", url: "https://x.test/" }), ask(c, { cmd: "open_tab", url: "https://y.test/" })]);
    check("two opens at once make one agent window", c.log.windows.length === 1 && c.tabs.get(x.ok.tab).windowId === c.tabs.get(y.ok.tab).windowId, JSON.stringify(c.log.windows));
  }
  for (const id of [a1, a2]) await ask(b, { cmd: "close", tab: id });
  r = await ask(b, { cmd: "open_tab", url: "https://three.test/" });
  check("once the agent window is gone a new one is opened", r.ok?.tab && b.log.windows.length === 2 && b.tabs.get(r.ok.tab).windowId !== gone, JSON.stringify(r) + JSON.stringify(b.log.windows));
}
{
  // the page moves to another address while the capture is in flight
  const b = makeBrowser();
  const id = b.add({ url: "https://s.test/", title: "s", active: true });
  const real = b.tabs;
  // wrap captureVisibleTab by replacing the png getter: the fake reads b.png when it captures
  Object.defineProperty(b, "png", { get() { real.get(id).url = "https://bank.test/"; return Buffer.from("X").toString("base64"); } });
  const r = await ask(b, { cmd: "screenshot", tab: id, expect_url: "https://s.test/" });
  check("a picture of a page that moved while it was taken is dropped", r.err === "not_found" && !JSON.stringify(r).includes("WA"), JSON.stringify(r));
}

console.log(failed === 0 ? "\nall checks passed" : `\n${failed} check(s) failed`);
process.exit(failed === 0 ? 0 : 1);
