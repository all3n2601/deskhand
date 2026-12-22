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
const realSetTimeout = setTimeout;
const source = readFileSync(resolve(here, "../background.js"), "utf8");

let failed = 0;
const check = (name, ok, extra = "") => { console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : "  " + extra}`); if (!ok) failed++; };

// ---- a small fake browser ----
function makeBrowser(opts = {}) {
  const tabs = new Map();
  let nextId = 100;
  const updated = [];
  const log = { removed: [], captured: [], windows: [], windowsRemoved: [] };
  const fire = (id, info) => updated.slice().forEach((f) => f(id, info, tabs.get(id)));
  const sent = [];
  const listeners = { message: [], disconnect: [] };
  // each connectNative gives a new port, like the browser; every port's listeners are also kept in `listeners`, so a
  // test can reach whichever port is current (the extension ignores a port it has let go of)
  const ports = [];
  const makePort = () => {
    const p = {
      disconnected: false, sent: [], onMsg: [], onDis: [],
      postMessage: (m) => { if (p.disconnected) throw new Error("Attempting to use a disconnected port object"); sent.push(m); p.sent.push(m); },
      onMessage: { addListener: (f) => { listeners.message.push(f); p.onMsg.push(f); } },
      onDisconnect: { addListener: (f) => { listeners.disconnect.push(f); p.onDis.push(f); } },
      disconnect: () => { p.disconnected = true; }, // like the browser: our own onDisconnect does not fire for our own disconnect()
      // the host side: a message from the daemon, or the host going away
      deliver: (m) => p.onMsg.forEach((f) => f(m)),
      drop: () => { p.disconnected = true; p.onDis.forEach((f) => f()); },
    };
    ports.push(p);
    if (b.hostMissing) realSetTimeout(() => p.drop(), 0); // a host that is not installed: the port closes at once
    return p;
  };
  const b = {
    tabs, log, sent, ports, listeners, alarms: new Map(), alarmListeners: [], delays: [],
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
    runtime: { id: "fakeextid", connectNative: () => makePort(), getManifest: () => ({ version: "0.1.0" }), getURL: (p) => "chrome-extension://fakeextid/" + p, lastError: null, onMessage: { addListener: (f) => b.runtimeListeners.push(f) } },
    tabs: {
      query: async () => [...tabs.values()],
      get: async (id) => { if (b.getDelay) await new Promise((r) => realSetTimeout(r, b.getDelay)); if (!tabs.has(id)) throw new Error("No tab with id: " + id); return { ...tabs.get(id) }; },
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
      onRemoved: { addListener: (f) => b.tabGone.push(f) },
    },
    storage: { local: { get: async (k) => (b.switchOn ? { [k]: true } : {}) }, onChanged: { addListener: (f) => b.storageListeners.push(f) } },
    get debugger() { return debuggerApi; },
  };
  const debuggerApi = {
      attach: async ({ tabId }) => { if (b.attachDelay) await new Promise((r) => setTimeout(r, b.attachDelay)); if (b.attachFails) throw new Error("Another debugger is already attached"); if (b.attached.has(tabId)) throw new Error("already attached"); b.attached.add(tabId); },
      detach: async ({ tabId }) => { b.attached.delete(tabId); b.dbgLog.push(["detach", tabId]); },
      sendCommand: async ({ tabId }, method, params) => {
        b.dbgLog.push([method, params, tabId]);
        if (method === "Input.dispatchKeyEvent" && b.keyOpensDialog && params.type !== "keyUp") { b.emit("Page.javascriptDialogOpening", { type: "confirm", message: "Really?" }, tabId); await new Promise((res) => (b.releaseKey = res)); } // not answered until the dialog is
        if (method === "Page.handleJavaScriptDialog") { b.emit("Page.javascriptDialogClosed", {}, tabId); b.releaseKey?.(); }
        if (method === "Runtime.evaluate" && params.contextId !== undefined) { if (b.noInput || params.contextId !== 5) return { result: { type: "object", subtype: "null", value: null } }; return { result: { type: "object", objectId: "obj-7" } }; }
        if (method === "DOM.setFileInputFiles") {
          if (b.setFilesFails) throw new Error("Not a file input");
          if (b.uploadOpensDialog) { b.emit("Page.javascriptDialogOpening", { type: "alert", message: "got it" }, tabId); await new Promise((res) => (b.releaseKey = res)); }
        }
        return {};
      },
      onEvent: { addListener: (f) => b.eventListeners.push(f) },
      onDetach: { addListener: (f) => b.detachListeners.push(f) },
  };
  Object.assign(chrome, {
    windows: {
      create: async ({ url, focused }) => {
        const id = ++b.lastWindow; log.windows.push({ id, focused, url });
        const tid = b.add({ url: "", active: true, status: "loading", pendingUrl: url, windowId: id }); land(tid, url);
        return { id, tabs: [{ ...tabs.get(tid) }] };
      },
      get: async (id) => { if (![...tabs.values()].some((t) => t.windowId === id) && id !== 1) throw new Error("No window with id: " + id); return { id }; },
      remove: async (id) => { log.windowsRemoved.push(id); },
      onRemoved: { addListener: (f) => b.windowGone.push(f) },
    },
    scripting: { executeScript: async ({ func, args }) => { if (!func) return []; if (!b.pageAnswer) throw new Error("not scriptable in this fake"); const r = await b.pageAnswer(args[0]); return [{ result: r }]; } },
  });
  b.runtimeListeners = []; b.tabGone = []; b.tabUpdated = updated; b.windowGone = []; b.switchOn = false; b.storageListeners = []; b.attached = new Set(); b.dbgLog = []; b.eventListeners = []; b.detachListeners = []; b.attachFails = false;
  b.emit = (method, params, tabId) => b.eventListeners.forEach((f) => f({ tabId: tabId ?? b.eventTab }, method, params));
  b.png = Buffer.from("PNGBYTES").toString("base64");
  // timers run 50x faster so the 8 s load limit is a fraction of a second
  const fast = (f, ms, ...a) => { b.delays.push(ms); return setTimeout(f, Math.max(1, Math.floor((ms ?? 0) / 50)), ...a); };
  b.alarmCreates = 0;
  if (opts.alarms) chrome.alarms = { create: async (name, info) => { b.alarmCreates++; b.alarms.set(name, info); }, get: async (name) => b.alarms.get(name), onAlarm: { addListener: (f) => b.alarmListeners.push(f) } };
  if (opts.alarms && opts.alarmsBefore) b.alarms.set("deskhand-keepalive", opts.alarmsBefore);
  b.hostMissing = !!opts.hostMissing;
  b.fireAlarm = (name) => b.alarmListeners.forEach((f) => f({ name }));
  b.port = () => ports[ports.length - 1];
  const ctx = vm.createContext({
    chrome, crypto: globalThis.crypto, navigator: { userAgent: "Chrome" }, setTimeout: fast, clearTimeout, console, Uint8Array, Blob, atob, btoa, String, Math, Number, Set, Map, URL, Promise, Array, Object,
    createImageBitmap: async () => ({ width: b.picture.w, height: b.picture.h }),
    OffscreenCanvas: class { constructor(w, h) { this.w = w; this.h = h; b.canvas = [w, h]; } getContext() { return { drawImage() {} }; } async convertToBlob() { return new Blob([Buffer.from("SMALLER")]); } },
  });
  b.picture = { w: 800, h: 600 };
  vm.runInContext(source, ctx);
  return b;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (ok, ms = 3000) => { for (let t = 0; t < ms && !ok(); t += 5) await sleep(5); return ok(); };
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


// ---- the debugger: off unless the person turned it on ----
{
  const b = makeBrowser();
  const t = (await ask(b, { cmd: "open_tab", url: "https://d.test/" })).ok.tab;
  b.eventTab = t;
  let r = await ask(b, { cmd: "page_state", tab: t });
  check("with the switch off nothing is attached, and the state says so", r.ok?.debugger === false && r.ok?.dialog === null && b.attached.size === 0, JSON.stringify(r));
  for (const cmd of ["trusted_key", "dialog", "page_errors"]) {
    r = await ask(b, { cmd, tab: t, key: "Enter", dialog: "d1", accept: true });
    check(`${cmd} with the switch off is permission_denied and attaches nothing`, r.err === "permission_denied" && b.attached.size === 0 && b.dbgLog.length === 0, JSON.stringify(r));
  }
}
{
  const b = makeBrowser();
  b.switchOn = true;
  const mine = b.add({ url: "https://mine.test/", title: "mine", active: true });
  const t = (await ask(b, { cmd: "open_tab", url: "https://d.test/" })).ok.tab;
  b.eventTab = t;
  check("with the switch on, a tab the daemon opens is attached to, with only what it needs enabled", b.attached.has(t) && ["Page.enable", "Runtime.enable", "Log.enable", "Network.enable"].every((m) => b.dbgLog.some((l) => l[0] === m)));
  check("a tab of the person's that was not handed over is never attached", !b.attached.has(mine) && (await ask(b, { cmd: "page_errors", tab: mine })).err === "not_found" && (await ask(b, { cmd: "trusted_key", tab: mine, key: "Enter" })).err === "not_found");
  check("a key the tool does not offer is refused before anything is sent", (await ask(b, { cmd: "trusted_key", tab: t, key: "F5" })).err === "invalid_input" && (await ask(b, { cmd: "trusted_key", tab: t, key: "a" })).err === "invalid_input");

  // errors: exceptions, console errors and failed requests, at most 50, no query strings
  b.emit("Runtime.exceptionThrown", { exceptionDetails: { text: "Uncaught", exception: { description: "TypeError: x is undefined\n    at foo (https://d.test/app.js:1:2)" }, url: "https://d.test/app.js?token=SECRET#frag" } });
  b.emit("Runtime.consoleAPICalled", { type: "error", args: [{ type: "string", value: "boom" }, { type: "object", description: "Error: bad" }] });
  b.emit("Runtime.consoleAPICalled", { type: "log", args: [{ type: "string", value: "just a log" }] });
  b.emit("Network.requestWillBeSent", { requestId: "r1", request: { url: "https://user:pw@api.d.test/x?key=SECRET" } });
  b.emit("Network.loadingFailed", { requestId: "r1", errorText: "net::ERR_CONNECTION_REFUSED", canceled: false });
  b.emit("Network.loadingFailed", { requestId: "r2", errorText: "net::ERR_ABORTED", canceled: true });
  b.emit("Network.responseReceived", { requestId: "r3", response: { url: "https://d.test/missing?x=1", status: 404, statusText: "Not Found", headers: { "set-cookie": "SECRET" } } });
  b.emit("Network.responseReceived", { requestId: "r4", response: { url: "https://d.test/ok", status: 200 } });
  b.emit("Log.entryAdded", { entry: { level: "error", source: "network", text: "Failed to load resource", url: "https://d.test/missing" } });
  b.emit("Log.entryAdded", { entry: { level: "error", source: "javascript", text: "from the log domain", url: "https://d.test/l.js?q=1" } });
  let r = await ask(b, { cmd: "page_errors", tab: t });
  const kinds = (r.ok?.entries ?? []).map((e) => e.kind + ":" + (e.status ?? "") + ":" + e.url).join("|");
  check("errors are kept by kind, with the address stripped of query, fragment and credentials, and nothing that was not an error",
    r.ok?.entries.length === 5 && kinds === "exception::https://d.test/app.js|console::undefined|request:0:https://api.d.test/x|request:404:https://d.test/missing|console::https://d.test/l.js", kinds);
  check("no header, cookie or secret from the page is in what is reported", !JSON.stringify(r).includes("SECRET") && !JSON.stringify(r).includes("pw@") && !JSON.stringify(r).includes("just a log"), JSON.stringify(r));
  for (let i = 0; i < 70; i++) b.emit("Runtime.exceptionThrown", { exceptionDetails: { text: "e" + i } });
  r = await ask(b, { cmd: "page_errors", tab: t });
  check("at most 50 are kept, the newest, and the rest are counted", r.ok.entries.length === 50 && r.ok.entries.at(-1).text === "e69" && r.ok.dropped > 0, JSON.stringify(r.ok).slice(0, 200));

  // the frames command goes to the page agent like the other page reads (it was once left off the list of page commands)
  {
    const was = b.pageAnswer;
    b.pageAnswer = async (cmd) => ({ ok: { asked: cmd.cmd } });
    const f = await ask(b, { cmd: "frames", tab: t, expect_url: "https://d.test/" });
    check("frames is a page command: it reaches the page agent", f.ok?.asked === "frames", JSON.stringify(f));
    b.pageAnswer = was;
  }

  // dialogs
  b.emit("Page.javascriptDialogOpening", { type: "confirm", message: "Delete everything?", url: "https://d.test/" });
  r = await ask(b, { cmd: "page_state", tab: t });
  check("an open dialog is reported with an id, its kind and its message", r.ok?.dialog?.id === "d1" && r.ok.dialog.kind === "confirm" && r.ok.dialog.message === "Delete everything?" && r.ok.debugger === true, JSON.stringify(r));
  b.pageAnswer = async () => { throw new Error("a page command ran behind an open dialog"); };
  check("a page command behind an open dialog answers conflict instead of hanging", (await ask(b, { cmd: "snapshot", tab: t })).err === "conflict" && (await ask(b, { cmd: "trusted_key", tab: t, key: "Tab" })).err === "conflict");
  check("a dialog is answered only by its own id", (await ask(b, { cmd: "dialog", tab: t, dialog: "d9", accept: true })).err === "not_found" && !b.dbgLog.some((l) => l[0] === "Page.handleJavaScriptDialog"));
  r = await ask(b, { cmd: "dialog", tab: t, dialog: "d1", accept: false });
  const handled = b.dbgLog.find((l) => l[0] === "Page.handleJavaScriptDialog");
  check("dismiss answers it through the debugger, and the dialog is gone", r.ok !== undefined && handled?.[1].accept === false && (await ask(b, { cmd: "page_state", tab: t })).ok.dialog === null, JSON.stringify(r));
  b.emit("Page.javascriptDialogOpening", { type: "prompt", message: "Name?", defaultPrompt: "" });
  r = await ask(b, { cmd: "dialog", tab: t, dialog: "d2", accept: true, prompt_text: "Ada" });
  check("accepting a prompt sends the text", r.ok !== undefined && b.dbgLog.filter((l) => l[0] === "Page.handleJavaScriptDialog").at(-1)[1].promptText === "Ada");
  // a command that is already waiting when a dialog opens does not hang
  b.pageAnswer = () => new Promise(() => {});
  const waiting = ask(b, { cmd: "snapshot", tab: t });
  await sleep(20);
  b.emit("Page.javascriptDialogOpening", { type: "alert", message: "hi" });
  check("a page command that is waiting when a dialog opens is answered conflict", (await waiting).err === "conflict");
  await ask(b, { cmd: "dialog", tab: t, dialog: "d3", accept: true });

  // trusted keys
  const sentKeys = () => b.dbgLog.filter((l) => l[0] === "Input.dispatchKeyEvent");
  b.pageAnswer = async (c) => c.cmd === "key_probe" && c.moved ? { ok: { moved: true, target: "AXTextField Email" } } : { ok: { target: "AXTextField Email", secret: false, submit: "Save", focused: true, kind: "field" } };
  r = await ask(b, { cmd: "trusted_key", tab: t, key: "Enter", expect_submit: "Save", expect_kind: "field" });
  check("Enter is pressed as a real key: key down with its text, then key up", r.ok?.submit === "Save" && sentKeys().length === 2 && sentKeys()[0][1].type === "keyDown" && sentKeys()[0][1].text === "\r" && sentKeys()[0][1].windowsVirtualKeyCode === 13 && sentKeys()[1][1].type === "keyUp", JSON.stringify(r) + JSON.stringify(sentKeys()));
  const n0 = sentKeys().length;
  check("if the control Enter would press is not the one the daemon judged, nothing is sent", (await ask(b, { cmd: "trusted_key", tab: t, key: "Enter", expect_submit: "Cancel", expect_kind: "field" })).err === "conflict" && sentKeys().length === n0);
  r = await ask(b, { cmd: "trusted_key", tab: t, key: "Tab" });
  check("Tab is a raw key down and up, and says where focus went", r.ok?.moved === true && r.ok?.target === "AXTextField Email" && sentKeys().at(-2)[1].type === "rawKeyDown" && sentKeys().at(-2)[1].text === undefined, JSON.stringify(r));
  b.pageAnswer = async () => ({ ok: { target: "AXGroup frame Pay", secret: false, submit: "", focused: true, kind: "frame" } });
  const nInFrame = sentKeys().length;
  check("Tab with focus inside a frame is refused and sends nothing: where it would go cannot be told", (await ask(b, { cmd: "trusted_key", tab: t, key: "Tab" })).err === "unsupported" && sentKeys().length === nInFrame);
  b.pageAnswer = async () => ({ ok: { target: "AXTextField Password", secret: true, submit: "", focused: true, kind: "field" } });
  const n1 = sentKeys().length;
  check("Backspace in a password field is refused and sends nothing", (await ask(b, { cmd: "trusted_key", tab: t, key: "Backspace" })).err === "unsupported" && sentKeys().length === n1);
  check("Enter in a password field is allowed when it is the judged control (it submits what the person typed)", (await ask(b, { cmd: "trusted_key", tab: t, key: "Enter", expect_submit: "", expect_kind: "field" })).ok !== undefined);
  check("Enter that was not judged first (no label bound) sends nothing", (await ask(b, { cmd: "trusted_key", tab: t, key: "Enter" })).err === "conflict" && (await ask(b, { cmd: "trusted_key", tab: t, key: "Enter", expect_submit: "", expect_kind: "button" })).err === "conflict");
  b.pageAnswer = async () => ({ ok: { target: "iframe", secret: false, submit: "", focused: true, kind: "frame" } });
  const nf = sentKeys().length;
  check("Enter and Backspace inside a frame are refused and send nothing", (await ask(b, { cmd: "trusted_key", tab: t, key: "Enter", expect_submit: "", expect_kind: "frame" })).err === "unsupported" && (await ask(b, { cmd: "trusted_key", tab: t, key: "Backspace" })).err === "unsupported" && sentKeys().length === nf);
  b.pageAnswer = async () => ({ ok: { target: "AXTextField Email", secret: false, submit: "Save", focused: true, kind: "field" } });
  check("a key for a page that has moved is refused", (await ask(b, { cmd: "trusted_key", tab: t, key: "Escape", expect_url: "https://elsewhere.test/" })).err === "not_found");

  // files in a file input
  const seen = [];
  const files = ["/srv/up/cv.pdf", "/srv/up/pic.png"];
  b.pageAnswer = async (c) => { seen.push(c); return c.cmd === "file_mark" ? { ok: { multiple: true } } : c.cmd === "file_done" ? { ok: { files: [{ name: "cv.pdf", size: 9 }], change: 1, input: 1, cleared: false } } : { ok: {} }; };
  b.emit("Runtime.executionContextCreated", { context: { id: 9, origin: "https://page.test", name: "" } }, t); // the page's own world: never asked
  b.emit("Runtime.executionContextCreated", { context: { id: 5, origin: "chrome-extension://fakeextid", name: "" } }, t);
  const calls = () => b.dbgLog.filter((l) => l[0] === "Runtime.evaluate" || l[0].startsWith("DOM."));
  r = await ask(b, { cmd: "upload", tab: t, el: "3.1", files, expect_url: "https://d.test/" });
  const mark = seen.find((c) => c.cmd === "file_mark");
  check("files are set through the debugger on the input the page agent marked, then read back", r.ok?.files?.[0]?.name === "cv.pdf" && r.ok.change === 1
    && mark?.el === "3.1" && mark.count === 2 && /^[0-9a-f-]{36}$/.test(mark.token) && seen.at(-1).cmd === "file_done"
    && calls().map((l) => l[0]).join() === "Runtime.evaluate,DOM.setFileInputFiles"
    && calls()[0][1].contextId === 5 && calls()[0][1].expression.includes(mark.token) && calls()[1][1].objectId === "obj-7" && JSON.stringify(calls()[1][1].files) === JSON.stringify(files)
    && !calls().some((l) => l[1]?.contextId === 9), JSON.stringify(r) + JSON.stringify(calls()));
  r = await ask(b, { cmd: "upload", tab: t, el: "3.1", files: [], clear: true });
  check("an upload can be undone: the same input is emptied", r.ok !== undefined && calls().at(-1)[0] === "DOM.setFileInputFiles" && calls().at(-1)[1].files.length === 0, JSON.stringify(r));
  const bad = [["no files", []], ["too many", Array.from({ length: 21 }, (_, i) => `/srv/up/f${i}`)], ["a number", [5]], ["an empty path", [""]], ["a huge path", ["/" + "a".repeat(5000)]]];
  seen.length = 0; b.dbgLog.length = 0;
  const refused = [];
  for (const [what, f] of bad) refused.push(what + ":" + (await ask(b, { cmd: "upload", tab: t, el: "3.1", files: f })).err);
  check("a list of files that is not 1 to 20 paths is refused before anything is touched", refused.every((x) => x.endsWith(":invalid_input")) && seen.length === 0 && calls().length === 0, refused.join());
  check("no element is refused too", (await ask(b, { cmd: "upload", tab: t, files })).err === "invalid_input" && seen.length === 0);
  check("a page that has moved is not touched", (await ask(b, { cmd: "upload", tab: t, el: "3.1", files, expect_url: "https://elsewhere.test/" })).err === "not_found" && seen.length === 0);
  check("a tab that is not the agent's is not touched", (await ask(b, { cmd: "upload", tab: mine, el: "3.1", files })).err === "not_found" && seen.length === 0);
  b.pageAnswer = async (c) => { seen.push(c); return c.cmd === "file_mark" ? { err: "unsupported" } : { ok: {} }; };
  check("an input the page agent will not mark (disabled, a folder picker, not a file input) is refused and the debugger is not used", (await ask(b, { cmd: "upload", tab: t, el: "3.1", files })).err === "unsupported" && calls().length === 0 && !seen.some((c) => c.cmd === "file_done"));
  b.pageAnswer = async (c) => { seen.push(c); return c.cmd === "file_mark" ? { ok: { multiple: true } } : { ok: { files: [], change: 0, input: 0, cleared: true } }; };
  b.noInput = true; seen.length = 0;
  check("if the page agent's world has no such input the mark is still taken off", (await ask(b, { cmd: "upload", tab: t, el: "3.1", files })).err === "not_found" && seen.at(-1).cmd === "file_done" && !calls().some((l) => l[0] === "DOM.setFileInputFiles"));
  b.noInput = false; b.setFilesFails = true; seen.length = 0;
  check("if the browser refuses the files the mark is still taken off", (await ask(b, { cmd: "upload", tab: t, el: "3.1", files })).err === "unsupported" && seen.at(-1).cmd === "file_done");
  b.setFilesFails = false; b.uploadOpensDialog = true; seen.length = 0;
  r = await ask(b, { cmd: "upload", tab: t, el: "3.1", files });
  check("a page that opens a dialog when it gets the files is reported as having done so, not waited for", r.ok?.dialog === true && !seen.some((c) => c.cmd === "file_done"), JSON.stringify(r));
  check("while a dialog is open no further file is set", (await ask(b, { cmd: "upload", tab: t, el: "3.1", files })).err === "conflict");
  const dlg = b.dbgLog.filter((l) => l[0] === "Page.handleJavaScriptDialog").length;
  await ask(b, { cmd: "dialog", tab: t, dialog: (await ask(b, { cmd: "page_state", tab: t })).ok.dialog.id, accept: true });
  b.uploadOpensDialog = false;
  check("answering it lets the next upload through", b.dbgLog.filter((l) => l[0] === "Page.handleJavaScriptDialog").length === dlg + 1 && (await ask(b, { cmd: "upload", tab: t, el: "3.1", files })).ok !== undefined);

  // let go
  b.dbgLog.length = 0;
  await ask(b, { cmd: "release", tab: t });
  check("letting go of a tab detaches the debugger", b.dbgLog.some((l) => l[0] === "detach" && l[1] === t) && !b.attached.has(t));
  check("a released tab is no longer reachable by the debugger commands", (await ask(b, { cmd: "page_errors", tab: t })).err === "not_found");
}
{
  // the debugger is detached when the daemon goes away, and a tab is adopted without anything attached when it is refused
  const b = makeBrowser();
  b.switchOn = true;
  const c = (await ask(b, { cmd: "open_tab", url: "https://c.test/" })).ok.tab;
  const person = b.add({ url: "https://p.test/", title: "p" });
  await ask(b, { cmd: "select", tab: person, expect_url: "https://p.test/", show: false });
  check("a tab handed over is attached too", b.attached.has(c) && b.attached.has(person));
  for (const f of b.listeners.disconnect) f();
  await sleep(20);
  check("when the daemon goes away every tab is detached", b.attached.size === 0);
  const d = makeBrowser();
  d.switchOn = true; d.attachFails = true;
  const t = (await ask(d, { cmd: "open_tab", url: "https://x.test/" })).ok.tab;
  check("a browser that will not attach (another debugger is on the tab) leaves the tab working, and the tools say unavailable", (await ask(d, { cmd: "trusted_key", tab: t, key: "Tab" })).err === "unavailable" && (await ask(d, { cmd: "page_state", tab: t })).ok.attached === false);
}
{
  // the switch is turned on after the service worker started: it works from then on
  const b = makeBrowser();
  const t = (await ask(b, { cmd: "open_tab", url: "https://late.test/" })).ok.tab;
  b.eventTab = t;
  check("with the switch never turned on every debugger command is permission_denied, files too", (await ask(b, { cmd: "page_errors", tab: t })).err === "permission_denied" && (await ask(b, { cmd: "upload", tab: t, el: "1", files: ["/srv/up/a.txt"] })).err === "permission_denied" && (await ask(b, { cmd: "page_state", tab: t })).ok.debugger === false);
  b.switchOn = true;
  check("a tab opened before the switch was turned on is attached when it is used, and events are heard", (await ask(b, { cmd: "page_errors", tab: t })).ok?.entries.length === 0 && b.attached.has(t));
  b.emit("Runtime.exceptionThrown", { exceptionDetails: { text: "late" } });
  check("events are heard from then on", (await ask(b, { cmd: "page_errors", tab: t })).ok?.entries[0]?.text === "late");
  b.switchOn = false;
  b.storageListeners.forEach((f) => f({ debugger: { newValue: false } }, "local"));
  await sleep(10);
  check("turning the switch off lets go of every tab at once, and the tools say permission_denied again", b.attached.size === 0 && (await ask(b, { cmd: "page_errors", tab: t })).err === "permission_denied");
}

{
  // what the review asked to be proved: races, a cancelled bar, a key that opens a dialog, errors that outlive a page
  const b = makeBrowser();
  b.switchOn = true; b.attachDelay = 30;
  const person = b.add({ url: "https://p.test/", title: "p" });
  const taking = ask(b, { cmd: "select", tab: person, expect_url: "https://p.test/", show: false });
  await sleep(10);
  await ask(b, { cmd: "release", tab: person });
  await taking;
  check("a tab let go while the debugger was still attaching is not left attached", !b.attached.has(person) && b.dbgLog.some((l) => l[0] === "detach" && l[1] === person));
  b.attachDelay = 0;
  const t = (await ask(b, { cmd: "open_tab", url: "https://r.test/" })).ok.tab;
  b.eventTab = t;
  b.detachListeners.forEach((f) => f({ tabId: t }, "canceled_by_user"));
  b.attached.delete(t);
  check("after the person cancels the debugging bar the tab is not attached again behind their back", (await ask(b, { cmd: "page_errors", tab: t })).err === "unavailable" && (await ask(b, { cmd: "page_state", tab: t })).ok.attached === false && !b.attached.has(t));
  b.storageListeners.forEach((f) => f({ debugger: { newValue: true } }, "local"));
  check("turning the switch off and on again is the person asking for it", (await ask(b, { cmd: "page_errors", tab: t })).ok !== undefined && b.attached.has(t));

  // a page that was loaded before the switch went on is not attached by a read of its state
  const c = makeBrowser();
  const u = (await ask(c, { cmd: "open_tab", url: "https://early.test/" })).ok.tab;
  c.switchOn = true;
  check("page_state reads and attaches nothing", (await ask(c, { cmd: "page_state", tab: u })).ok.debugger === true && c.attached.size === 0);

  // a key that opens a dialog is not acknowledged until the dialog is answered: the answer is that one is open
  b.pageAnswer = async (cmd) => cmd.moved ? { ok: { moved: true, target: "x" } } : { ok: { target: "AXTextField Email", secret: false, submit: "Save", focused: true, kind: "field" } };
  b.keyOpensDialog = true;
  const r = await ask(b, { cmd: "trusted_key", tab: t, key: "Enter", expect_submit: "Save", expect_kind: "field" });
  check("a key whose handler opens a dialog answers that a dialog is open instead of hanging", r.ok?.dialog === true && (await ask(b, { cmd: "page_state", tab: t })).ok.dialog?.message === "Really?", JSON.stringify(r));
  await ask(b, { cmd: "dialog", tab: t, dialog: "d1", accept: false });
  b.keyOpensDialog = false;

  // errors belong to the page that said them
  b.emit("Runtime.exceptionThrown", { exceptionDetails: { text: "old page" } });
  b.emit("Runtime.consoleAPICalled", { type: "error", args: [{ type: "string", value: "Refused https://shop.test/pay?card=SECRET#x to load" }] });
  let e = await ask(b, { cmd: "page_errors", tab: t });
  check("an address inside a message is cut to scheme, host and path", e.ok.entries.length === 2 && !JSON.stringify(e).includes("SECRET") && e.ok.entries[1].text === "Refused https://shop.test/pay to load", JSON.stringify(e));
  b.emit("Network.requestWillBeSent", { requestId: "n1", loaderId: "n1", type: "Document", request: { url: "https://next.test/" } });
  e = await ask(b, { cmd: "page_errors", tab: t });
  check("a new page starts with no errors: the last page's are gone", e.ok.entries.length === 0 && e.ok.dropped === 0, JSON.stringify(e));
  b.emit("Network.responseReceived", { requestId: "n1", response: { url: "https://next.test/", status: 404, statusText: "Not Found" } });
  check("but the new page's own 404 is kept", (await ask(b, { cmd: "page_errors", tab: t })).ok.entries[0]?.status === 404);
  b.emit("Runtime.exceptionThrown", { exceptionDetails: { text: "before blank" } });
  b.emit("Page.frameNavigated", { frame: { url: "about:blank" } });
  check("a tab sent to a blank page keeps nothing of the page it left", (await ask(b, { cmd: "page_errors", tab: t })).ok.entries.length === 0);
  b.emit("Runtime.exceptionThrown", { exceptionDetails: { text: "forbidden page" } });
  await ask(b, { cmd: "revert", tab: t, close: false });
  check("a tab reverted by the daemon keeps nothing the page said", (await ask(b, { cmd: "page_errors", tab: t })).ok.entries.length === 0);
}

// ---- credentials: the person types, the daemon never sees ----
{
  const b = makeBrowser();
  const url = "https://bank.test/login";
  const tab = b.add({ url, title: "Sign in", active: false });
  const SECRET = "hunter2-s3cret";
  let described = 0, filledWith = null, fillReply = null;
  b.pageAnswer = async (c) => {
    if (c.cmd === "cred_describe") { described++; return c.els.includes("9") ? { err: "unsupported" } : { ok: { fields: c.els.map((el, i) => ({ el, token: "tok" + el, type: i === 1 ? "password" : "text", secret: i === 1 || el === "8", label: i === 1 ? "Sign-in password" : "Sign-in name\u202e\u3164" })) } }; }
    if (c.cmd === "cred_fill") { filledWith = c.entries; return fillReply ?? { ok: { filled: c.entries.map((e) => e.token), gone: [], empty: [], rejected: [] } }; }
    return { ok: {} };
  };
  const prompt = () => b.log.windows.filter((w) => w.url?.includes("prompt.html")).at(-1);
  const send = (m, sender) => new Promise((res) => { let answered = false; const respond = (v) => { answered = true; res(v); }; for (const f of b.runtimeListeners) f(m, sender, respond); setTimeout(() => { if (!answered) res("no answer"); }, 20); });
  const page = (w) => ({ id: "fakeextid", tab: { id: 999, windowId: w.id }, url: w.url }); // the prompt page is in a window, so it has a tab
  const idOf = (w) => w.url.split("#")[1];
  const status = (ticket) => ask(b, { cmd: "credentials_status", ticket });
  // start a request: it answers at once with a ticket, and the window is open
  const open = async (extra = {}) => {
    const before = b.log.windows.length;
    const started = await ask(b, { cmd: "credentials", tab, els: ["3", "5"], kinds: ["username"], reason: "to sign you in", timeout_ms: 60000, expect_url: url, ...extra });
    for (let i = 0; i < 100 && b.log.windows.length === before && !started.err; i++) await sleep(5);
    return { started, ticket: started.ok?.ticket, w: prompt() };
  };
  const settled = async (ticket) => { for (let i = 0; i < 100; i++) { const r = await status(ticket); if (r.err || r.ok.outcome !== "pending") return r; await sleep(5); } return { err: "never settled" }; };

  let { started, ticket, w } = await open();
  check("a request answers at once with a ticket and the origin, before the person has done anything", /^[0-9a-f-]{36}$/.test(ticket ?? "") && started.ok.origin === "https://bank.test" && JSON.stringify(started).indexOf(SECRET) < 0, JSON.stringify(started));
  check("the person gets a window of their own, in front, for the extension's own page, under an id nobody could guess", w?.focused === true && /^chrome-extension:\/\/fakeextid\/prompt\.html#[0-9a-f-]{36}$/.test(w.url) && idOf(w) !== ticket, JSON.stringify(w));
  check("until they answer, the status is pending, and says no more", JSON.stringify((await status(ticket)).ok) === JSON.stringify({ outcome: "pending" }));
  const spec = await send({ type: "deskhand-prompt-init", id: idOf(w) }, page(w));
  check("it shows the origin the browser reports for the tab, the reason, and each field's kind and label (no format characters)", spec?.origin === "https://bank.test" && spec.secure === true && spec.reason === "to sign you in" && JSON.stringify(spec.fields.map((f) => [f.el, f.kind, f.label])) === JSON.stringify([["3", "username", "Sign-in name"], ["5", "password", "Sign-in password"]]), JSON.stringify(spec));
  check("the page agent's tokens are not shown to the prompt page", !JSON.stringify(spec).includes("tok3"));
  check("a page's own script (a content script: its sender.url is the web page) cannot read the request or answer it", (await send({ type: "deskhand-prompt-init", id: idOf(w) }, { id: "fakeextid", tab: { id: tab }, url })) === "no answer" && (await send({ type: "deskhand-prompt-init", id: "1" }, { id: "other", url: w.url })) === "no answer");
  check("nor can another extension page, or this window's page under another request's id", (await send({ type: "deskhand-prompt-init", id: idOf(w) }, { id: "fakeextid", tab: { id: 999 }, url: "chrome-extension://fakeextid/prompt.html#other" })) === "no answer");
  check("nor the same page from another window", (await send({ type: "deskhand-prompt-init", id: idOf(w) }, { id: "fakeextid", tab: { id: 999, windowId: w.id + 1 }, url: w.url })) === "no answer");
  await send({ type: "deskhand-prompt-answer", id: idOf(w), approved: true, values: { 3: "ada" } }, { id: "fakeextid", tab: { id: tab }, url });
  await sleep(30);
  check("and a forged answer did not settle it", (await status(ticket)).ok?.outcome === "pending" && filledWith === null);
  await send({ type: "deskhand-prompt-answer", id: idOf(w), approved: true, values: { 3: "ada", 5: SECRET, 7: "not a field I asked for" } }, page(w));
  let r = await settled(ticket);
  check("what was typed goes to the page's fields and the daemon hears only which were filled", r.ok?.outcome === "filled" && r.ok.origin === "https://bank.test" && JSON.stringify(r.ok.filled) === JSON.stringify(["3", "5"]) && !JSON.stringify(r).includes(SECRET) && !JSON.stringify(r).includes("ada"), JSON.stringify(r));
  check("each value went to the page agent under the token of the field it was shown for, and nothing was asked of a field the agent did not name", JSON.stringify(filledWith) === JSON.stringify([{ token: "tok3", value: "ada" }, { token: "tok5", value: SECRET }]), JSON.stringify(filledWith));
  check("the window is closed once it is answered, and a value is in no message sent to the daemon", b.log.windowsRemoved.includes(w.id) && !JSON.stringify(b.sent).includes(SECRET));
  check("asking again gives the same outcome (a lost reply is not a lost answer), until the request is ended", JSON.stringify((await status(ticket)).ok?.filled) === JSON.stringify(["3", "5"]) && (await status(ticket)).ok?.outcome === "filled");
  await ask(b, { cmd: "credentials_cancel", ticket });
  check("ending it forgets the outcome", (await status(ticket)).err === "not_found");
  check("an answered request is gone: it cannot be answered or read again", (await send({ type: "deskhand-prompt-init", id: idOf(w) }, page(w))) === "no answer");
  check("a ticket nobody was given is not found", (await status("no-such-ticket")).err === "not_found");

  filledWith = null;
  ({ ticket, w } = await open());
  await send({ type: "deskhand-prompt-answer", id: idOf(w), approved: false }, page(w));
  r = await settled(ticket);
  check("cancel fills nothing", r.ok?.outcome === "cancelled" && filledWith === null, JSON.stringify(r));

  ({ ticket, w } = await open());
  for (const f of b.windowGone) f(w.id);
  r = await settled(ticket);
  check("closing the window is saying no", r.ok?.outcome === "cancelled" && filledWith === null, JSON.stringify(r));

  ({ ticket, w } = await open());
  check("the agent can withdraw a request: the window closes and nothing is filled", (await ask(b, { cmd: "credentials_cancel", ticket })).ok !== undefined && b.log.windowsRemoved.includes(w.id) && (await settled(ticket)).ok?.outcome === "cancelled" && filledWith === null);
  check("withdrawing one that is over, or never was, is harmless", (await ask(b, { cmd: "credentials_cancel", ticket })).ok !== undefined && (await ask(b, { cmd: "credentials_cancel", ticket: "nope" })).ok !== undefined);

  ({ ticket, w } = await open({ timeout_ms: 1 }));
  r = await settled(ticket);
  check("a person who does not answer in time fills nothing, and the wait is never under ten seconds", r.ok?.outcome === "timed_out" && filledWith === null && b.log.windowsRemoved.includes(w.id), JSON.stringify(r));

  ({ ticket, w } = await open());
  b.tabs.get(tab).url = "https://phish.test/login";
  await send({ type: "deskhand-prompt-answer", id: idOf(w), approved: true, values: { 3: "ada", 5: SECRET } }, page(w));
  r = await settled(ticket);
  check("a page that moved while the person typed is never filled with what they typed", r.err === "conflict" && filledWith === null, JSON.stringify(r));
  b.tabs.get(tab).url = url;

  ({ ticket, w } = await open());
  for (const f of b.tabUpdated) f(tab, { url: "https://phish.test/login" });
  r = await settled(ticket);
  check("a tab that moves to another address ends the request as a cancel, and the window goes", r.ok?.outcome === "cancelled" && b.log.windowsRemoved.includes(w.id) && filledWith === null, JSON.stringify(r));
  ({ ticket, w } = await open());
  for (const f of b.tabUpdated) f(tab, { status: "loading" }); for (const f of b.tabUpdated) f(tab, { url });
  check("a tab that reports the same address (or no address) does not", (await status(ticket)).ok?.outcome === "pending");
  for (const f of b.tabGone) f(tab);
  check("a tab that is closed ends it", (await settled(ticket)).ok?.outcome === "cancelled" && b.log.windowsRemoved.includes(w.id));
  ({ ticket, w } = await open());
  await ask(b, { cmd: "release", tab });
  check("a tab given back to the person ends it", (await settled(ticket)).ok?.outcome === "cancelled" && b.log.windowsRemoved.includes(w.id));

  // what is asked for follows the field, not the agent's word for it
  ({ ticket, w } = await open({ kinds: ["text", "text"] }));
  const spec2 = await send({ type: "deskhand-prompt-init", id: idOf(w) }, page(w));
  check("a password field is asked for as a password, whatever kind the agent gave it", spec2?.fields[1].kind === "password", JSON.stringify(spec2));
  await ask(b, { cmd: "credentials_cancel", ticket });
  ({ ticket, w } = await open({ els: ["3", "8"], kinds: ["text", "code"] }));
  const spec3 = await send({ type: "deskhand-prompt-init", id: idOf(w) }, page(w));
  check("a field the page treats as secret (a one-time code, a masked or password-labelled text field) is asked for masked too, whatever the agent called it", spec3?.fields[1].kind === "password" && spec3.fields[0].kind === "text", JSON.stringify(spec3));
  await ask(b, { cmd: "credentials_cancel", ticket });
  // a request whose ticket never reached the daemon is withdrawn by its tab
  ({ ticket, w } = await open());
  await ask(b, { cmd: "credentials_cancel", tab });
  check("a request can be withdrawn by its tab, when its ticket was lost", (await settled(ticket)).ok?.outcome === "cancelled" && b.log.windowsRemoved.includes(w.id));

  // the fill says what the page agent said, and a field it did not hear of is not called filled
  fillReply = { ok: { filled: ["tok3"], gone: ["tok5"], empty: [], rejected: [] } };
  ({ ticket, w } = await open());
  await send({ type: "deskhand-prompt-answer", id: idOf(w), approved: true, values: { 3: "a", 5: "b" } }, page(w));
  r = await settled(ticket);
  check("fields that were filled and fields that were gone are told apart", JSON.stringify([r.ok?.filled, r.ok?.gone]) === JSON.stringify([["3"], ["5"]]), JSON.stringify(r));
  fillReply = null;

  const windows = b.log.windows.length;
  check("a request for another page than the daemon judged opens nothing", (await ask(b, { cmd: "credentials", tab, els: ["3"], expect_url: "https://else.test/" })).err === "not_found" && b.log.windows.length === windows);
  check("so does one with no field, too many, a repeated one or an id that is not a path", (await ask(b, { cmd: "credentials", tab, els: [], expect_url: url })).err === "invalid_input" && (await ask(b, { cmd: "credentials", tab, els: ["1", "2", "3", "4", "5", "6", "7"], expect_url: url })).err === "invalid_input" && (await ask(b, { cmd: "credentials", tab, els: ["3", "3"], expect_url: url })).err === "invalid_input" && (await ask(b, { cmd: "credentials", tab, els: ["3; x"], expect_url: url })).err === "invalid_input" && b.log.windows.length === windows);
  check("a field the page agent will not take (not a text field, in a frame, read-only) is refused before the person is asked", (await ask(b, { cmd: "credentials", tab, els: ["9"], expect_url: url })).err === "unsupported" && b.log.windows.length === windows);
  b.tabs.get(tab).url = "file:///etc/hosts";
  check("only a web page is ever asked about", (await ask(b, { cmd: "credentials", tab, els: ["3"], expect_url: "file:///etc/hosts" })).err === "not_found");
  b.tabs.get(tab).url = url;

  // the person answers; while the tab is looked up the daemon goes away and a new session connects. The tab was let go with the
  // old one (it is the person's again), so the new session has no claim on it: nothing is typed into it.
  filledWith = null;
  const first = b.port();
  first.deliver({ type: "ready" });
  ({ ticket, w } = await open());
  b.getDelay = 60;
  const answered = send({ type: "deskhand-prompt-answer", id: idOf(w), approved: true, values: { 3: "ada", 5: SECRET } }, page(w));
  await sleep(10);
  first.drop();
  check("the old port is gone and a new one opens", await until(() => b.ports.length === 2));
  await answered;
  await sleep(150);
  b.getDelay = 0;
  check("an answer that arrives across a disconnect and reconnect is never filled into the tab", filledWith === null, JSON.stringify(filledWith));
  check("and the value is in no message sent to the daemon, on either port", !JSON.stringify(b.sent).includes(SECRET));
  // the same answer with no reconnect is filled, as ever (the check is not what stops everything)
  b.port().deliver({ type: "ready" });
  ({ ticket, w } = await open());
  await send({ type: "deskhand-prompt-answer", id: idOf(w), approved: true, values: { 3: "ada", 5: SECRET } }, page(w));
  check("the same answer on the connection the request came in on is filled", (await settled(ticket)).ok?.outcome === "filled" && filledWith?.length === 2);

  ({ ticket, w } = await open());
  for (const f of b.listeners.disconnect) f();
  check("when the daemon goes away nobody is left waiting at a window for it", b.log.windowsRemoved.includes(w.id));
}

// ---- R6.6: keepalive, watchdog, reconnect and backoff ----
// The fake runs timers 50x faster: a 5 s ping is 100 ms here, a 1 s backoff 20 ms.
const hellos = (b) => b.sent.filter((m) => m.type === "hello");
{
  // no alarms API (Firefox's event page without the permission): it connects as before and says it answers pings
  const b = makeBrowser();
  check("without the alarms API it still connects, and its hello says it answers pings", hellos(b).length === 1 && hellos(b)[0].ping === 1 && b.alarms.size === 0);
  b.port().deliver({ type: "ping" });
  check("a ping from the daemon is answered with a pong", b.port().sent.some((m) => m.type === "pong"));
}
{
  // with alarms: one keepalive alarm at the shortest period the browser allows
  const b = makeBrowser({ alarms: true });
  await sleep(10); // the alarm is looked for, then created
  check("a keepalive alarm is set at the shortest legal period (30 s)", b.alarms.get("deskhand-keepalive")?.periodInMinutes === 0.5 && b.alarmListeners.length === 1, JSON.stringify([...b.alarms]));
  b.fireAlarm("deskhand-keepalive");
  await sleep(10);
  check("the alarm is looked for first and created once", b.alarmCreates === 1, String(b.alarmCreates));
  check("an alarm while connected opens nothing new", b.ports.length === 1);
  b.fireAlarm("someone-elses-alarm");
  check("another alarm is not ours", b.ports.length === 1);
  // the worker was stopped: the browser closed the port; the alarm (which wakes the worker) reconnects at once
  const mine = (await ask(b, { cmd: "open_tab", url: "https://made.test/" })).ok.tab;
  b.port().drop();
  check("when the port drops, the tabs the agent opened are closed", b.log.removed.includes(mine));
  b.fireAlarm("deskhand-keepalive");
  check("the alarm reconnects without waiting for the backoff", b.ports.length === 2 && hellos(b).length === 2);
  await sleep(60);
  check("and the pending backoff attempt does not open a second port", b.ports.length === 2);
}
{
  // the alarm is already there (the worker restarted): it is not created again, which would restart its period
  const b = makeBrowser({ alarms: true, alarmsBefore: { name: "deskhand-keepalive", periodInMinutes: 0.5 } });
  await sleep(20);
  check("an existing keepalive alarm is left as it is", b.alarmCreates === 0 && b.alarmListeners.length === 1, String(b.alarmCreates));
  const c = makeBrowser({ alarms: true, alarmsBefore: { name: "deskhand-keepalive", periodInMinutes: 2 } });
  await sleep(20);
  check("one with a period of nobody's choosing is replaced", c.alarmCreates === 1 && c.alarms.get("deskhand-keepalive").periodInMinutes === 0.5);
}
{
  // a person who never runs the daemon: the alarm slows down after 10 failed attempts in a row, and is back at 30 s once a connection succeeds
  const b = makeBrowser({ alarms: true, hostMissing: true });
  check("with no daemon the alarm slows to 5 minutes after 10 failed attempts", await until(() => b.alarms.get("deskhand-keepalive")?.periodInMinutes === 5, 15000), JSON.stringify([...b.alarms]));
  check("and not before: the first ten attempts ran at the plain period", b.ports.length >= 10, String(b.ports.length));
  b.hostMissing = false;
  b.fireAlarm("deskhand-keepalive"); // the slow alarm wakes it; the daemon is there now
  await until(() => !!b.port() && !b.port().disconnected);
  b.port().deliver({ type: "ready", ping: 1 });
  check("the first answer from the daemon puts the alarm back to 30 s", await until(() => b.alarms.get("deskhand-keepalive")?.periodInMinutes === 0.5), JSON.stringify([...b.alarms]));
  // and a connection that dropped after the daemon answered is not a failure of the kind that slows the alarm
  const creates = b.alarmCreates;
  for (let i = 0; i < 12; i++) { b.port().deliver({ type: "ready", ping: 1 }); b.port().drop(); b.fireAlarm("deskhand-keepalive"); await sleep(5); }
  check("a daemon that answers and goes away is never slowed down", b.alarms.get("deskhand-keepalive").periodInMinutes === 0.5 && b.alarmCreates === creates, String(b.alarmCreates - creates));
}
{
  // a worker restarted by the slow alarm resumes the back-off from the alarm's own period, and does not reset it
  const b = makeBrowser({ alarms: true, alarmsBefore: { name: "deskhand-keepalive", periodInMinutes: 10 }, hostMissing: true });
  await sleep(40);
  check("a restarted worker keeps the back-off it finds (10 min stays, it is not created again at 30 s)", b.alarms.get("deskhand-keepalive").periodInMinutes === 10 && b.alarmCreates === 0, JSON.stringify([...b.alarms]) + b.alarmCreates);
  b.hostMissing = false;
  b.fireAlarm("deskhand-keepalive");
  await until(() => !!b.port() && !b.port().disconnected);
  b.port().deliver({ type: "ready", ping: 1 });
  check("and goes back to 30 s once the daemon answers", await until(() => b.alarms.get("deskhand-keepalive")?.periodInMinutes === 0.5));
}
{
  // a port that closed under us does not make the worker throw
  const b = makeBrowser();
  const p = b.port();
  p.disconnected = true; // the browser closed it; its onDisconnect has not run yet
  let threw = false;
  try { p.deliver({ type: "ping" }); } catch (_) { threw = true; }
  check("a ping on a port that has closed is not an uncaught error, and the port is let go", !threw && await until(() => b.ports.length === 2));
}
{
  // a hello that cannot be sent (the port closed at once) is let go and tried again, not thrown
  const b = makeBrowser({ hostMissing: true });
  check("a host that is gone as soon as it is opened only makes the worker try again", await until(() => b.ports.length >= 2 && b.delays.includes(1000)));
  b.hostMissing = false;
}
{
  // `ping` must be a number to count: a daemon does not say it with a string or a boolean
  for (const bad of ["1", true, [1], 0, -1, null]) {
    const b = makeBrowser();
    const p = b.port();
    p.deliver({ type: "ready", ping: bad });
    await sleep(250);
    check(`ready with ping ${JSON.stringify(bad)} does not start the watchdog`, !p.sent.some((m) => m.type === "ping") && !p.disconnected && b.ports.length === 1);
  }
}
{
  // a daemon that says it answers pings, then goes quiet with the port still open
  const b = makeBrowser();
  const first = b.port();
  first.deliver({ type: "ready", ping: 1 });
  const theirs = b.add({ url: "https://theirs.test/", title: "theirs", active: true });
  const mine = (await ask(b, { cmd: "open_tab", url: "https://made.test/" })).ok.tab;
  await until(() => first.sent.some((m) => m.type === "ping"));
  check("once the daemon says it answers pings, the extension pings it", first.sent.some((m) => m.type === "ping"));
  // nothing answers: after three unanswered pings the port is torn down and a new one opened
  const t0 = Date.now();
  check("a daemon that stops answering is given up on", await until(() => first.disconnected), "never disconnected");
  check("its port is disconnected and a new one is opened with a new hello", await until(() => b.ports.length === 2 && hellos(b).length === 2), `ports ${b.ports.length}`);
  check("what the agent opened is closed, the person's tab is left alone", b.log.removed.includes(mine) && !b.log.removed.includes(theirs) && b.tabs.has(theirs));
  console.log(`     (gave up after ${Date.now() - t0} ms at 50x speed: about ${Math.round((Date.now() - t0) * 50 / 1000)} s for real)`);
  check("the old port is never written to again", (() => { try { first.postMessage({}); return false; } catch { return true; } })() && !first.sent.some((m, i) => i > 0 && m.type === "hello"));
}
{
  // a daemon that answers keeps the port, however long it runs
  const b = makeBrowser();
  const p = b.port();
  p.deliver({ type: "ready", ping: 1 });
  const answer = () => { for (const m of p.sent.splice(0)) if (m.type === "ping") p.deliver({ type: "pong" }); };
  for (let i = 0; i < 40; i++) { answer(); await sleep(25); } // about 10 ping periods
  check("a daemon that answers pings keeps its port", !p.disconnected && b.ports.length === 1);
  // any message counts: replies to commands keep it too
  for (let i = 0; i < 40; i++) { p.sent.splice(0); p.deliver({ id: 900 + i, cmd: "tabs" }); await sleep(25); }
  check("so do answers to commands", !p.disconnected && b.ports.length === 1);
}
{
  // an older daemon never says it answers pings: no ping goes out, nothing is torn down
  const b = makeBrowser();
  const p = b.port();
  p.deliver({ type: "ready" });
  await sleep(600);
  check("with an older daemon no ping is sent and the port is kept", !p.sent.some((m) => m.type === "ping") && !p.disconnected && b.ports.length === 1);
}
{
  // an answer to a command from a port that has since gone is dropped: the daemon numbers commands from 1 again after a
  // reconnect, so it would be taken for the answer to a new command
  const b = makeBrowser();
  b.hang.add("https://slow.test/");
  const p1 = b.port();
  p1.deliver({ type: "ready" }); // no pings in this one: the watchdog is not what is being tested
  p1.deliver({ id: 1, cmd: "open_tab", url: "https://slow.test/" }); // answered only when the 8 s load limit runs out
  p1.drop();
  await until(() => b.ports.length === 2);
  const p2 = b.port();
  p2.deliver({ type: "ready" });
  await sleep(400); // past the load limit at 50x speed
  check("a late answer is not sent on the new port", !p2.sent.some((m) => m.id === 1) && !p1.sent.some((m) => m.id === 1), JSON.stringify(p2.sent));
  p2.deliver({ id: 1, cmd: "tabs" });
  check("while the new port's own command 1 is answered on it", await until(() => p2.sent.some((m) => m.id === 1 && Array.isArray(m.ok))), JSON.stringify(p2.sent));
}
{
  // backoff: doubles while there is no host, at most 30 s, and starts again from 1 s once connected
  const b = makeBrowser({ hostMissing: true });
  await until(() => b.ports.length >= 5, 5000);
  b.hostMissing = false;
  const reconnects = () => b.delays.filter((d) => d >= 1000 && d <= 30000 && d !== 5000 && d !== 1500);
  check("reconnect attempts back off 1 s, 2 s, 4 s, 8 s ...", JSON.stringify(reconnects().slice(0, 4)) === "[1000,2000,4000,8000]", JSON.stringify(reconnects()));
  await until(() => b.ports.length >= 6 && !b.port().disconnected, 5000);
  // a connection that is taken from us at once (another profile of this browser connecting, which replaces ours at the daemon)
  // does not reset the backoff, or two profiles would take it back from each other every second
  b.port().deliver({ type: "ready" });
  let before = reconnects().length;
  b.port().drop();
  await sleep(5);
  const next = reconnects()[before];
  check("a connection that did not stay up does not reset the backoff", next > 1000, JSON.stringify(reconnects()));
  await until(() => b.ports.length >= 7 && !b.port().disconnected, 5000);
  b.port().deliver({ type: "ready" });
  await sleep(450); // 20 s at 50x speed is 400 ms
  before = reconnects().length;
  b.port().drop();
  await sleep(5);
  check("one that stayed up for 20 s does: the next attempt is after 1 s again", reconnects()[before] === 1000, JSON.stringify(reconnects()));
  // the cap
  const c = makeBrowser({ hostMissing: true });
  await until(() => c.delays.includes(30000), 8000);
  check("and the wait never goes past 30 s", c.delays.includes(30000) && !c.delays.some((d) => d > 30000), JSON.stringify(c.delays.filter((d) => d >= 1000)));
  c.hostMissing = false;
}

console.log(failed === 0 ? "\nall checks passed" : `\n${failed} check(s) failed`);
process.exit(failed === 0 ? 0 : 1);
