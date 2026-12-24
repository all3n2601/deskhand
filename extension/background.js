// deskhand service worker. Holds the native-messaging connection to `deskhand-browser-host`,
// turns commands from the daemon into calls on the page agent (content.js), and forwards
// page events back. It decides nothing: policy, leases and auditing live in the daemon. The one thing it
// remembers is which tabs the daemon had it open or take over, so that it never closes any other tab and can
// close the ones it opened if the daemon goes away.
const api = globalThis.browser ?? globalThis.chrome;
const HOST = "dev.deskhand.engine";
const BROWSER = typeof browser !== "undefined" && navigator.userAgent.includes("Firefox") ? "firefox" : "chrome";

let port = null;
// wave2/browser: tabs the daemon asked us to open (created) or to take over (adopted). Only these can be closed.
const created = new Set();
const adopted = new Set();
const owned = (id) => created.has(id) || adopted.has(id);
let retry = 1000;
let watching = false;

// ---- R6.6: keepalive, watchdog and reconnect --------------------------------------------------------------------
// The port to the native host is the only link to the daemon. It goes down when the worker is stopped (the browser
// closes it) and then nothing reconnects until the worker runs again; and a host or daemon that stops answering
// leaves it open but useless. So: an alarm wakes the worker every 30 s (the shortest period the browser allows; slower
// for a person whose daemon never answers, see BACKOFF) and
// reconnects if the port is gone; while connected the worker pings the daemon and, after MAX_UNANSWERED pings with
// nothing heard back, tears the port down and connects again. Each message on the port also counts as activity, so
// a worker in use is not suspended. The watchdog only runs when the daemon's `ready` says it answers pings (an older
// daemon never would), and the alarm only where the browser has `alarms` (feature-detected). Both manifests declare it: Firefox
// suspends its MV3 event page when idle just as Chrome stops a worker, and without the alarm a suspended page never reconnected
// (seen in real Firefox, R6.5).
const PING_EVERY_MS = 5000;
const MAX_UNANSWERED = 3; // 15 to 20 s of silence: the check runs every 5 s, and the third unanswered ping is judged at the next one
const STABLE_MS = 20000; // a connection must stay up this long before the next outage starts its backoff from 1 s again
const KEEPALIVE = "deskhand-keepalive";
const PERIOD_MIN = 0.5; // 30 s: the shortest period Chrome 120 and later allow
// A person who never runs the daemon should not have the browser start a native host every 30 s for ever: after this many
// failed attempts in a row without the daemon ever answering, the alarm slows down (5, then 10, then 15 minutes), and it goes
// back to 30 s as soon as a connection succeeds. The alarm's own period is what remembers this across worker restarts.
const BACKOFF = [[0, PERIOD_MIN], [10, 5], [20, 10], [30, 15]]; // [failed attempts so far, alarm period in minutes]
const periodFor = (n) => BACKOFF.reduce((m, [from, min]) => (n >= from ? min : m), PERIOD_MIN);
const failuresFor = (min) => BACKOFF.find(([, m]) => m === min)?.[0];
let failures = 0;
let period = PERIOD_MIN;
function setPeriod(min) {
  if (min === period || !(api.alarms?.create && api.alarms?.onAlarm)) return;
  period = min;
  try { Promise.resolve(api.alarms.create(KEEPALIVE, { periodInMinutes: min })).catch(() => {}); } catch (_) {}
}
function failed() { failures++; setPeriod(periodFor(failures)); } // one attempt that never heard from the daemon
function answered() { failures = 0; setPeriod(PERIOD_MIN); }
let reconnectTimer = null;
let watchdogTimer = null;
let stableTimer = null;
let daemonPings = false; // the daemon said it answers pings
let unanswered = 0;
let heard = false; // the daemon sent anything on the current port

function connect() {
  if (reconnectTimer !== null) { clearTimeout(reconnectTimer); reconnectTimer = null; }
  if (port) return;
  let p;
  try {
    p = api.runtime.connectNative(HOST);
  } catch (_) {
    failed();
    return schedule();
  }
  port = p;
  heard = false;
  daemonPings = false;
  unanswered = 0;
  p.onMessage.addListener((msg) => {
    if (port !== p) return; // a port that was torn down says nothing more
    unanswered = 0; // anything from the daemon shows it is there
    if (!heard) { heard = true; answered(); }
    if (msg?.type === "ready") {
      // Not reset at once: two profiles of one browser replace each other's connection at the daemon, and each would then
      // reconnect after 1 s and take it back, for ever. The backoff starts over only after the connection has stayed up.
      if (stableTimer !== null) clearTimeout(stableTimer);
      stableTimer = setTimeout(() => { stableTimer = null; if (port === p) retry = 1000; }, STABLE_MS);
      daemonPings = typeof msg.ping === "number" && msg.ping >= 1;
      return;
    }
    if (msg?.type === "ping") { try { p.postMessage({ type: "pong" }); } catch (_) { dropped(p); } return; }
    if (msg?.type === "pong") return;
    return onCommand(msg, p);
  });
  p.onDisconnect.addListener(() => {
    void api.runtime.lastError; // read it so the browser does not log an unchecked error
    dropped(p);
  });
  // `ping: 1`: this extension answers the daemon's pings (R6.6), so the daemon may judge it by them
  try {
    p.postMessage({ type: "hello", browser: BROWSER, extension_version: api.runtime.getManifest().version, ping: 1 });
  } catch (_) {
    return dropped(p); // the port closed already
  }
  watchdog();
}

// The port `p` is gone (the host exited, the daemon closed, or the watchdog gave up on it): clean up after the agent
// and try again later.
function dropped(p) {
  if (port !== p) return; // already handled
  port = null;
  if (!heard) failed(); // it never heard the daemon: the host started and found none, or could not start
  if (watchdogTimer !== null) { clearTimeout(watchdogTimer); watchdogTimer = null; } // the next port gets a full period
  if (stableTimer !== null) { clearTimeout(stableTimer); stableTimer = null; } // it did not stay up long enough to count
  closeCreated(); // the agent is gone: the tabs it opened go with it, the person's tabs it took over are let go
  for (const id of [...prompts.keys()]) finishPrompt(id, { cancelled: true }); // and nobody is waiting for what the person would type
  schedule();
}

function schedule() {
  if (reconnectTimer !== null) return; // one attempt pending at a time
  reconnectTimer = setTimeout(() => { reconnectTimer = null; connect(); }, retry);
  retry = Math.min(retry * 2, 30000); // back off while the daemon is not running
}

function watchdog() {
  if (watchdogTimer !== null) return;
  watchdogTimer = setTimeout(() => {
    watchdogTimer = null;
    const p = port;
    if (!p) return; // connect() starts it again
    if (daemonPings) {
      if (unanswered >= MAX_UNANSWERED) {
        // the host or the daemon stopped answering with the port still open: drop it (disconnect() does not fire our
        // own onDisconnect) and connect again, which starts a new host
        try { p.disconnect(); } catch (_) {}
        dropped(p);
        return;
      }
      unanswered++;
      try { p.postMessage({ type: "ping" }); } catch (_) { dropped(p); return; }
    }
    watchdog();
  }, PING_EVERY_MS);
}

// the alarm survives the worker being stopped and starts it again; its listener must be added at the top level
if (api.alarms?.create && api.alarms?.onAlarm) {
  api.alarms.onAlarm.addListener((a) => {
    if (a?.name !== KEEPALIVE) return;
    if (!port) connect();
  });
  // Look first: creating it again on every start of the worker would restart its period each time. Neither failure may go
  // unhandled (Chrome answers with a promise, Firefox with nothing).
  try {
    Promise.resolve(api.alarms.get?.(KEEPALIVE))
      .then((a) => {
        const known = failuresFor(a?.periodInMinutes);
        if (known === undefined || heard) {
          // none yet, an odd one, or the daemon has answered since this worker started: the plain period
          period = PERIOD_MIN;
          return a?.periodInMinutes === PERIOD_MIN ? undefined : api.alarms.create(KEEPALIVE, { periodInMinutes: PERIOD_MIN });
        }
        // a worker that was stopped and started again picks the back-off up where the alarm left it
        period = a.periodInMinutes;
        failures = Math.max(failures, known);
        setPeriod(periodFor(failures));
      })
      .catch(() => {});
  } catch (_) {}
}

// An answer goes back on the port the command came in on, and only while that port is the current one: after a
// reconnect the daemon numbers its commands from 1 again, so a late answer must not be taken for a new command's.
const replyOn = (from) => (id, body) => { if (from && port === from) { try { from.postMessage({ id, ...body }); } catch (_) {} } };

async function listTabs() {
  const focused = await api.tabs.query({ active: true, lastFocusedWindow: true });
  const focusedId = focused[0]?.id;
  const tabs = await api.tabs.query({});
  tabs.sort((a, b) => a.windowId - b.windowId || a.index - b.index);
  return tabs.map((t) => ({ tab: t.id, title: t.title ?? "", url: t.url ?? "", active: t.id === focusedId, showing: !!t.active, loading: t.status === "loading" }));
}

// Run a command in a tab's page agent, injecting it first if needed. Pages the browser
// forbids scripting (chrome://, the web store, PDF viewer) answer "unsupported". With `frameId` the command runs in
// that one frame of the tab (R6.2: a frame of another origin), never in the tab's own document.
async function inPage(tabId, cmd, frameId) {
  const target = frameId === undefined ? { tabId } : { tabId, frameIds: [frameId] };
  try {
    await api.scripting.executeScript({ target, files: ["content.js"] });
    const [res] = await api.scripting.executeScript({
      target,
      func: (c) => globalThis.__deskhand.run(c),
      args: [cmd],
    });
    return res?.result ?? { err: "unavailable" };
  } catch (_) {
    return { err: "unsupported" };
  }
}

// ---- R6.2: frames of another origin ------------------------------------------------------------------------------
// The page agent of the tab's own document cannot enter a frame of another origin (the browser gives it no document for one).
// The extension can: its script is injected into that one frame, by id. What this file does about it is small on purpose, and
// decides nothing:
//  - `xframes` says which direct child frames the tab has, each with the address it shows right now (the frame's own
//    `location.href`) and where it sits among the page's frames. Only that: nothing of a frame's content is read, and no
//    frame is entered. The daemon holds the site policy: it judges every address, and asks for the frames it allows.
//  - a command for a frame (`frame`, the id this file gave out, and `expect_url`, the address the daemon judged) is run in that
//    frame only if it is one of four reads and writes (`snapshot`, `text`, `form`, `set`: a click, a key, a hover, a file, a
//    credential are never sent into a frame of another origin), and the page agent there refuses it unless the frame still shows
//    exactly that address, has an origin of its own (not a sandboxed or opaque one), and is not the tab's own document.
// No permission is added: `scripting` and `<all_urls>` already reach every frame of a tab (see docs/extension-permissions.md).
const FRAME_CMDS = new Set(["snapshot", "text", "form", "set"]);
const MAX_PROBED = 50;
// Runs inside each frame (it is serialised: no closure may be used). A direct child of the tab's document says where it sits among
// the document's frames, by looking itself up in `window.parent.frames`, which a parent of any origin lets be read.
function probeFrame() {
  try {
    if (window === window.top) return null;
    if (window.parent !== window.top) return { child: false };
    let index = -1;
    for (let i = 0; i < window.parent.length; i++) if (window.parent[i] === window) { index = i; break; }
    return { child: true, index, url: String(location.href), origin: String(window.origin) };
  } catch (_) { return null; }
}
async function xframes(msg) {
  const tab = await api.tabs.get(msg.tab);
  // the page the daemon judged is the page whose frames are listed
  if (typeof msg.expect_url !== "string" || (tab.url ?? tab.pendingUrl) !== msg.expect_url) return { err: "not_found" };
  try {
    const res = await api.scripting.executeScript({ target: { tabId: msg.tab, allFrames: true }, func: probeFrame });
    const frames = [];
    for (const r of res ?? []) {
      const v = r?.result;
      if (!v?.child || !Number.isInteger(r.frameId) || r.frameId <= 0 || !Number.isInteger(v.index) || v.index < 0) continue;
      if (frames.length >= MAX_PROBED) break;
      frames.push({ frame: r.frameId, index: v.index, url: v.url, origin: v.origin });
    }
    return { ok: { frames } };
  } catch (_) {
    return { err: "unsupported" };
  }
}


// ---- wave2/browser: tabs, navigation and the visible page ----------------------------------------
const LOAD_WAIT_MS = 8000; // the daemon waits 10 s for an answer
const isWeb = (u) => typeof u === "string" && /^https?:\/\//i.test(u); // sanity only: which sites are allowed is the daemon's decision

// The tabs the daemon opens live in a window of their own, opened without focus. A tab can only be photographed
// while it is showing in its window, and in a window of its own the agent can show whichever of its tabs it wants
// without changing anything the person sees or types into.
let agentWindow = null;

async function agentWindowId() {
  if (agentWindow === null) return null;
  try { await api.windows.get(agentWindow); return agentWindow; } catch (_) { agentWindow = null; return null; }
}

// Opens go one at a time: two at once (two sessions, no window yet) must not make two windows.
let openChain = Promise.resolve();

function openForAgent(url) {
  const run = openChain.then(async () => {
    const w = await agentWindowId();
    if (w !== null) return api.tabs.create({ url, windowId: w, active: true });
    const win = await api.windows.create({ url, focused: false });
    agentWindow = win.id;
    return win.tabs?.[0] ?? (await api.tabs.query({ windowId: win.id }))[0];
  });
  openChain = run.catch(() => {});
  return run;
}

function closeCreated() {
  for (const id of [...created, ...adopted]) detach(id);
  declined.clear();
  for (const id of created) api.tabs.remove(id).catch(() => {});
  created.clear();
  adopted.clear();
}

// Wait for a tab to finish a navigation that is starting now. Resolves true if it is still loading when time runs out.
function settle(tabId, sawLoading, ms = LOAD_WAIT_MS) {
  return new Promise((resolve) => {
    let done = false;
    const finish = (still) => {
      if (done) return;
      done = true;
      api.tabs.onUpdated.removeListener(on);
      clearTimeout(limit);
      clearTimeout(grace);
      resolve(still);
    };
    const on = (id, info) => {
      if (id !== tabId) return;
      if (info.status === "loading") sawLoading = true;
      if (info.status === "complete" && sawLoading) finish(false);
    };
    api.tabs.onUpdated.addListener(on);
    const limit = setTimeout(() => finish(true), ms);
    // a navigation that never reports "loading" (an address that is already shown) is complete if the tab says so
    const grace = setTimeout(async () => {
      if (sawLoading) return;
      try { if ((await api.tabs.get(tabId)).status === "complete") finish(false); } catch (_) { finish(false); }
    }, 1500);
  });
}

async function landed(tabId, loading) {
  const t = await api.tabs.get(tabId);
  // while it is still loading, `url` is the page being left: report the one being loaded, which is what the daemon must judge
  return { tab: t.id, url: (loading ? t.pendingUrl || t.url : t.url || t.pendingUrl) || "", title: t.title ?? "", loading };
}

function b64(bytes) {
  let s = "";
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
}

// Shrink the picture so its longer side is at most maxSide (the daemon's limit on a message is far above this).
async function shrink(dataUrl, maxSide) {
  const raw = dataUrl.slice(dataUrl.indexOf(",") + 1);
  const bytes = Uint8Array.from(atob(raw), (c) => c.charCodeAt(0));
  const bmp = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
  const long = Math.max(bmp.width, bmp.height);
  if (long <= maxSide) return { png_b64: raw, width: bmp.width, height: bmp.height };
  const k = maxSide / long;
  const w = Math.max(1, Math.round(bmp.width * k));
  const h = Math.max(1, Math.round(bmp.height * k));
  const canvas = new OffscreenCanvas(w, h);
  canvas.getContext("2d").drawImage(bmp, 0, 0, w, h);
  const out = new Uint8Array(await (await canvas.convertToBlob({ type: "image/png" })).arrayBuffer());
  return { png_b64: b64(out), width: w, height: h };
}

// The tab must be the visible tab of its window, at the address the daemon judged, both before and after the
// capture; a picture of anything else is dropped. Needs the host permission <all_urls> the extension already
// has (captureVisibleTab asks for "activeTab" or <all_urls>): no permission was added for this.
async function screenshot(msg) {
  let before = await api.tabs.get(msg.tab);
  if (typeof msg.expect_url === "string" && before.url !== msg.expect_url) return { err: "not_found" };
  if (!before.active) {
    // only a tab the daemon opened, in the window it opened it in: never one of the person's
    if (!created.has(msg.tab) || before.windowId !== agentWindow) return { err: "not_found" };
    await api.tabs.update(msg.tab, { active: true });
    await new Promise((r) => setTimeout(r, 150)); // let the window paint it
    before = await api.tabs.get(msg.tab);
    if (!before.active || (typeof msg.expect_url === "string" && before.url !== msg.expect_url)) return { err: "not_found" };
  }
  const dataUrl = await api.tabs.captureVisibleTab(before.windowId, { format: "png" });
  const after = await api.tabs.get(msg.tab);
  if (!after.active || after.url !== before.url) return { err: "not_found" };
  const side = Math.min(Math.max(Number(msg.max_side) || 1568, 64), 4096);
  let pic;
  try { pic = await shrink(dataUrl, side); } catch (_) { return { err: "unavailable" }; }
  return { ok: pic };
}

// ---- the debugger (optional) ------------------------------------------------------------------------------
// Chrome does not allow `debugger` as an optional permission, so the extension holds it, and uses it only while the person has
// turned the switch on in the extension's options page (`debugger` in extension storage, off until then). With it the extension can do what a page script cannot: press a key the browser treats as a person's (Enter that submits a form, Tab
// that moves focus), answer a JavaScript dialog, and keep what went wrong in the page. It is attached only to tabs the daemon
// opened or took over, and detached when they are let go. While it is attached Chrome does hand this code the `Network` events
// with request and response headers (which can carry cookies) and some posted form data, but `onDebugEvent` ignores those fields
// and never stores or forwards them: it keeps only the address (no query, fragment or credentials), the status of an error, and the
// short error text. The extension never asks for a response body or the cookies (docs/extension-privacy.md, docs/extension-permissions.md).
// Firefox has no such API: everything here answers "unsupported" there.
const MAX_PAGE_ERRORS = 50;
const declined = new Set(); // tabs the person cancelled the "debugging this browser" bar on: not attached again until they are let go or the switch is toggled
const dbg = new Map();      // tab id -> { dialog, dialogs, errors, dropped, urls, waiters }
const attaching = new Map(); // tab id -> promise of the state, while the attach is under way
const debuggerSupported = () => BROWSER === "chrome";

let wired = false;
function wireDebugger() {
  if (wired) return true;
  if (!debuggerSupported() || !api.debugger) return false;
  api.debugger.onEvent.addListener(onDebugEvent);
  api.debugger.onDetach.addListener((src, reason) => { // the person closed the "debugging this browser" bar, or the tab went away
    if (reason === "canceled_by_user") declined.add(src.tabId);
    const st = dbg.get(src.tabId);
    dbg.delete(src.tabId);
    typeBinds.delete(src.tabId); // a judgement made with the debugger is not used without it
    for (const w of st?.waiters ?? []) w(false); // detached: no dialog opened, so the command is not claimed to have run into one
  });
  wired = true;
  return true;
}

// On only if the person turned the switch on, read fresh every time, and the API is there.
async function debuggerOn() {
  if (!debuggerSupported() || !api.storage?.local) return false;
  try { return (await api.storage.local.get("debugger")).debugger === true && wireDebugger(); } catch (_) { return false; }
}

// Text the page wrote can hold an address with a query or credentials in it: every address in it is cut to scheme, host and path.
const scrub = (t) => String(t ?? "").replace(/https?:\/\/[^\s"'<>)\]]+/gi, (m) => noQuery(m) || "[address]");
const noQuery = (u) => { try { const x = new URL(u); return `${x.protocol}//${x.host}${x.pathname}`; } catch (_) { return ""; } };
const short = (t, n = 300) => scrub(String(t ?? "").replace(/\s+/g, " ").trim()).slice(0, n);

function note(st, entry) {
  st.errors.push(entry);
  if (st.errors.length > MAX_PAGE_ERRORS) { st.errors.shift(); st.dropped++; }
}

function onDebugEvent(src, method, p) {
  const st = dbg.get(src.tabId);
  if (!st) return;
  switch (method) {
    case "Page.javascriptDialogOpening":
      st.dialog = { id: `d${++st.dialogs}`, kind: short(p.type, 20), message: short(p.message, 500) };
      for (const w of [...st.waiters]) w(true);
      break;
    case "Page.javascriptDialogClosed": st.dialog = null; break;
    // the worlds the browser runs scripts in: ours (the page agent's) is the one whose origin is this extension
    case "Runtime.executionContextCreated": if (p.context?.origin === ownOrigin()) st.worlds.set(p.context.id, true); break;
    case "Runtime.executionContextDestroyed": st.worlds.delete(p.executionContextId); break;
    case "Runtime.executionContextsCleared": st.worlds.clear(); break;
    case "Runtime.exceptionThrown": {
      const d = p.exceptionDetails ?? {};
      note(st, { kind: "exception", text: short((d.exception?.description || d.text || "").split("\n")[0]), url: noQuery(d.url) });
      break;
    }
    case "Runtime.consoleAPICalled":
      if (p.type === "error") note(st, { kind: "console", text: short((p.args ?? []).map((a) => a.value ?? a.description ?? a.type).join(" ")) });
      break;
    case "Log.entryAdded": {
      const e = p.entry ?? {};
      if (e.level === "error" && e.source !== "network") note(st, { kind: "console", text: short(e.text), url: noQuery(e.url) });
      break;
    }
    case "Page.frameNavigated":
      if (!p.frame?.parentId && p.frame?.url === "about:blank") { st.errors.length = 0; st.dropped = 0; } // a tab sent to a blank page keeps nothing of the page it left
      break;
    case "Network.requestWillBeSent":
      if (p.type === "Document" && p.requestId === p.loaderId) { st.errors.length = 0; st.dropped = 0; st.urls.clear(); } // a new page: what it says is not the last page's
      st.urls.set(p.requestId, noQuery(p.request?.url));
      if (st.urls.size > 300) st.urls.delete(st.urls.keys().next().value);
      break;
    case "Network.responseReceived": {
      const status = Number(p.response?.status);
      if (status >= 400) note(st, { kind: "request", text: short(p.response?.statusText || "error response", 100), url: noQuery(p.response?.url), status });
      break;
    }
    case "Network.loadingFailed":
      if (!p.canceled) note(st, { kind: "request", text: short(p.errorText || "failed", 100), url: st.urls.get(p.requestId) ?? "", status: 0 });
      break;
    default: break;
  }
}

wireDebugger();
// turning the switch off lets go of every tab at once
api.storage?.onChanged?.addListener((changes, area) => {
  if (area !== "local" || !changes.debugger) return;
  declined.clear();
  if (changes.debugger.newValue !== true) for (const id of [...dbg.keys()]) detach(id);
});
// the switch is only ever flipped from the options page: not by a content script in a web page's world
try { api.storage?.local?.setAccessLevel?.({ accessLevel: "TRUSTED_CONTEXTS" }); } catch (_) { /* older browsers */ }
// a restarted service worker has forgotten which tabs it held: let go of anything the browser still shows as attached to us
(async () => {
  if (!(await debuggerOn())) return;
  try { for (const t of await api.debugger.getTargets()) if (t.attached && t.tabId !== undefined) Promise.resolve(api.debugger.detach({ tabId: t.tabId })).catch(() => {}); } catch (_) { /* none */ }
})();

// Attach to a tab the daemon owns, if the person allowed the debugger. Null when it is not allowed or cannot be done.
function attach(tabId) {
  if (dbg.has(tabId)) return Promise.resolve(dbg.get(tabId));
  if (attaching.has(tabId)) return attaching.get(tabId);
  const run = (async () => {
    if (!owned(tabId) || declined.has(tabId) || !(await debuggerOn())) return null;
    try { await api.debugger.attach({ tabId }, "1.3"); } catch (_) { return null; }
    // the tab may have been let go, or the switch turned off, while the attach was under way: then it is not kept
    if (!owned(tabId) || !(await debuggerOn())) { Promise.resolve(api.debugger.detach({ tabId })).catch(() => {}); return null; }
    const st = { dialog: null, dialogs: 0, errors: [], dropped: 0, urls: new Map(), waiters: new Set(), worlds: new Map() };
    dbg.set(tabId, st);
    const send = (m, params) => api.debugger.sendCommand({ tabId }, m, params).catch(() => {});
    await send("Page.enable");
    await send("Runtime.enable");
    await send("Log.enable");
    await send("Network.enable", { maxTotalBufferSize: 1024, maxResourceBufferSize: 1024 }); // only addresses and statuses are kept
    await send("Emulation.setFocusEmulationEnabled", { enabled: true }); // a tab in the background still takes keys
    return st;
  })().finally(() => attaching.delete(tabId));
  attaching.set(tabId, run);
  return run;
}

function detach(tabId) {
  const st = dbg.get(tabId);
  if (!st) return;
  dbg.delete(tabId);
  typeBinds.delete(tabId);
  for (const w of st.waiters) w(false); // not a dialog (see unlessDialog)
  Promise.resolve(api.debugger.detach({ tabId })).catch(() => {});
}

// A page command that would hang behind an open dialog answers "conflict" instead (the daemon says a dialog is open). A dialog that
// opens while the command is on its way is marked `opened`: the command was sent, and the dialog came while it was on its way (a click whose
// handler calls alert() is that: the click happened, it is not a refusal). That the dialog is the command's own is likely, not proved: a
// dialog already due from the page (a timer) looks the same, which is why the daemon's answer says so and reads nothing back.
async function unlessDialog(tabId, work) {
  const st = dbg.get(tabId);
  if (!st) return work();
  if (st.dialog) return { err: "conflict" };
  let wake;
  // woken by a dialog (`true`) or by the debugger going away (`false`): only the first is `opened`, the second is a plain conflict
  const opened = new Promise((res) => { wake = (dialog) => res(dialog === true ? { err: "conflict", opened: true } : { err: "conflict" }); st.waiters.add(wake); });
  try { return await Promise.race([work(), opened]); } finally { st.waiters.delete(wake); }
}

const KEYS = {
  Enter: { key: "Enter", code: "Enter", vk: 13, text: "\r" },
  Tab: { key: "Tab", code: "Tab", vk: 9 },
  Escape: { key: "Escape", code: "Escape", vk: 27 },
  Backspace: { key: "Backspace", code: "Backspace", vk: 8 },
  Delete: { key: "Delete", code: "Delete", vk: 46 },
  ArrowLeft: { key: "ArrowLeft", code: "ArrowLeft", vk: 37 },
  ArrowUp: { key: "ArrowUp", code: "ArrowUp", vk: 38 },
  ArrowRight: { key: "ArrowRight", code: "ArrowRight", vk: 39 },
  ArrowDown: { key: "ArrowDown", code: "ArrowDown", vk: 40 },
  Home: { key: "Home", code: "Home", vk: 36 },
  End: { key: "End", code: "End", vk: 35 },
  PageUp: { key: "PageUp", code: "PageUp", vk: 33 },
  PageDown: { key: "PageDown", code: "PageDown", vk: 34 },
};
// The keys shift may go with: it extends the selection, and does nothing else a page could read as a shortcut.
const SHIFTABLE = new Set(["ArrowLeft", "ArrowUp", "ArrowRight", "ArrowDown", "Home", "End"]);
// The keys that move the caret or delete next to it: the answer says where the caret is afterwards.
const CARET_KEYS = new Set([...SHIFTABLE, "PageUp", "PageDown", "Backspace", "Delete"]);
const SHIFT = 8; // Input.dispatchKeyEvent's modifier bit
// The keys that change the value of a control rather than move a caret in it (the page agent's `control`): Up and Down step
// a number; on a select, a radio, a range, a date or time input, a color input or a slider, spin button or radio widget, any
// arrow, Home, End, Page Up or Page Down picks another value. Those are refused there: browser_fill and browser_select_option
// set such values and read them back.
const VALUE_KEYS = new Set(["ArrowLeft", "ArrowUp", "ArrowRight", "ArrowDown", "Home", "End", "PageUp", "PageDown"]);
// On a date, time, month or week input Backspace and Delete clear the part of it that is selected (the month, say): they
// change its value too.
const DATE_CONTROLS = new Set(["date", "time", "datetime-local", "month", "week"]);
function changesValue(control, key) {
  if (typeof control !== "string" || control === "") return false;
  if (key === "Backspace" || key === "Delete") return DATE_CONTROLS.has(control);
  if (control === "number") return ["ArrowUp", "ArrowDown", "PageUp", "PageDown"].includes(key);
  return VALUE_KEYS.has(key);
}

// On macOS, Chrome does what a key does in a text field through an editing command that the system's key bindings name;
// a key sent through the debugger carries none unless it is given, so it is given here (the names are the system's,
// without the colon). Home and End in a text field move to the start and end of the line, as on Windows and Linux
// (a Mac keyboard's Home scrolls instead): elsewhere they scroll the page, as there.
const IS_MAC = /Mac/i.test(globalThis.navigator?.platform ?? "") || /Mac OS X|Macintosh/.test(globalThis.navigator?.userAgent ?? "");
function macCommands(name, shift, editable) {
  const pair = {
    ArrowLeft: ["moveLeft", "moveLeftAndModifySelection"],
    ArrowRight: ["moveRight", "moveRightAndModifySelection"],
    ArrowUp: ["moveUp", "moveUpAndModifySelection"],
    ArrowDown: ["moveDown", "moveDownAndModifySelection"],
    Home: editable ? ["moveToBeginningOfLine", "moveToBeginningOfLineAndModifySelection"] : ["scrollToBeginningOfDocument", "moveToBeginningOfDocumentAndModifySelection"],
    End: editable ? ["moveToEndOfLine", "moveToEndOfLineAndModifySelection"] : ["scrollToEndOfDocument", "moveToEndOfDocumentAndModifySelection"],
    PageUp: ["scrollPageUp", "pageUpAndModifySelection"],
    PageDown: ["scrollPageDown", "pageDownAndModifySelection"],
    Backspace: ["deleteBackward", "deleteBackward"],
    Delete: ["deleteForward", "deleteForward"],
  }[name];
  return IS_MAC && pair ? [pair[shift ? 1 : 0]] : [];
}

// A character as a US keyboard types it: the key, the physical key and the key code a page's handler reads (an input mask
// reads `key` or `keyCode`), and whether shift is held. Anything else (accents, other scripts, emoji) has no one key, and is
// put in as the browser puts in text from an input method: a trusted edit with no key events.
const PUNCT = { " ": ["Space", 32], "-": ["Minus", 189], "=": ["Equal", 187], "[": ["BracketLeft", 219], "]": ["BracketRight", 221], "\\": ["Backslash", 220], ";": ["Semicolon", 186], "'": ["Quote", 222], ",": ["Comma", 188], ".": ["Period", 190], "/": ["Slash", 191], "`": ["Backquote", 192] };
const SHIFTED = { "_": "-", "+": "=", "{": "[", "}": "]", "|": "\\", ":": ";", "\"": "'", "<": ",", ">": ".", "?": "/", "~": "`", "!": "1", "@": "2", "#": "3", "$": "4", "%": "5", "^": "6", "&": "7", "*": "8", "(": "9", ")": "0" };
function charKey(ch) {
  if (/^[a-z]$/.test(ch)) return { key: ch, code: `Key${ch.toUpperCase()}`, windowsVirtualKeyCode: ch.toUpperCase().charCodeAt(0), modifiers: 0 };
  if (/^[A-Z]$/.test(ch)) return { key: ch, code: `Key${ch}`, windowsVirtualKeyCode: ch.charCodeAt(0), modifiers: SHIFT };
  if (/^[0-9]$/.test(ch)) return { key: ch, code: `Digit${ch}`, windowsVirtualKeyCode: ch.charCodeAt(0), modifiers: 0 };
  if (PUNCT[ch]) return { key: ch, code: PUNCT[ch][0], windowsVirtualKeyCode: PUNCT[ch][1], modifiers: 0 };
  const base = SHIFTED[ch];
  if (base !== undefined) {
    const k = /^[0-9]$/.test(base) ? [`Digit${base}`, base.charCodeAt(0)] : PUNCT[base];
    return { key: ch, code: k[0], windowsVirtualKeyCode: k[1], modifiers: SHIFT };
  }
  return null;
}
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

// The debugger tabs the daemon may use: its own, with the switch on. Anything else is refused before it is touched.
async function debugTab(msg) {
  if (!debuggerSupported()) return { err: "unsupported" };
  if (!owned(msg.tab)) return { err: "not_found" };
  if (!(await debuggerOn())) return { err: "permission_denied" };
  if (typeof msg.expect_url === "string") {
    let t; try { t = await api.tabs.get(msg.tab); } catch (_) { return { err: "not_found" }; }
    if (t.url !== msg.expect_url) return { err: "not_found" };
  }
  const st = await attach(msg.tab);
  return st ? { st } : { err: "unavailable" };
}

async function trustedKey(msg) {
  const k = KEYS[msg.key];
  if (!k) return { err: "invalid_input" };
  const shift = msg.shift === true;
  if (shift && !SHIFTABLE.has(msg.key)) return { err: "invalid_input" }; // shift only selects: never shift+Tab, shift+Enter...
  const d = await debugTab(msg);
  if (d.err) return d;
  if (d.st.dialog) return { err: "conflict" };
  const deletes = msg.key === "Backspace" || msg.key === "Delete";
  // A key that deletes is guarded: if focus moves before it arrives, the page agent holds it back. Whatever way this ends
  // (a refusal, a key the browser would not send, a dialog, an answer that never came), a guard that was armed and not read
  // back is stood down: the person's own keys in this tab go where they type.
  let armed = deletes;
  let guard; // the page agent's name for the guard it armed
  try {
    const probe = await unlessDialog(msg.tab, () => inPage(msg.tab, { cmd: "key_probe", mark: true, guard: deletes, expect_url: msg.expect_url }));
    if (probe.err) return probe;
    const seen = probe.ok;
    guard = seen.guard;
    armed = deletes && guard !== undefined; // the probe answered: a guard that was not armed (a field with nothing to guard) has nothing to stand down
    const refused = refuseKey(msg, seen, deletes);
    if (refused) return refused;
    const modifiers = shift ? SHIFT : 0;
    const commands = macCommands(msg.key, shift, seen.editable === true);
    const send = (type, extra = {}) => api.debugger.sendCommand({ tabId: msg.tab }, "Input.dispatchKeyEvent", { type, key: k.key, code: k.code, windowsVirtualKeyCode: k.vk, nativeVirtualKeyCode: k.vk, modifiers, ...extra });
    // a key that opens a dialog (a form's onsubmit asking confirm()) is not acknowledged until the dialog is answered: the answer is that it is open
    const pressed = await unlessDialog(msg.tab, async () => {
      try {
        await send(k.text ? "keyDown" : "rawKeyDown", { ...(k.text ? { text: k.text, unmodifiedText: k.text } : {}), ...(commands.length ? { commands } : {}) });
        await send("keyUp");
        return { ok: true };
      } catch (_) { return { err: "unavailable" }; }
    });
    if (pressed.err === "conflict") return { ok: { target: seen.target, submit: seen.submit, dialog: true } };
    if (pressed.err) return pressed;
    await wait(CARET_KEYS.has(msg.key) ? 50 : 200); // let the page act on it
    let moved;
    if (msg.key === "Tab") {
      const after = await unlessDialog(msg.tab, () => inPage(msg.tab, { cmd: "key_probe", moved: true }));
      if (after.ok) moved = { moved: after.ok.moved, target: after.ok.target };
    } else if (CARET_KEYS.has(msg.key)) {
      // where the caret is now, in the field the key went to (nothing if focus left it, or it became a secret)
      const after = await unlessDialog(msg.tab, () => inPage(msg.tab, { cmd: "key_probe", moved: true }));
      if (after.ok) armed = false; // the page agent read its guard back, and it is down
      if (after.ok?.held === true) moved = { held: true, why: after.ok.why === "refused" ? "refused" : "moved" }; // held back: focus moved, or the field became a secret, before the key arrived
      else if (after.ok?.unguarded === true) moved = { unguarded: true }; // a page listener kept the key from the guard: where it went cannot be told
      else if (after.ok && after.ok.moved === false) {
        const now = await unlessDialog(msg.tab, () => inPage(msg.tab, { cmd: "key_probe" }));
        if (now.ok?.caret) moved = { caret: now.ok.caret };
      }
    }
    return { ok: { target: seen.target, submit: seen.submit, dialog: !!dbg.get(msg.tab)?.dialog, ...(moved ?? {}) } };
  } finally {
    if (armed) await standDown(msg.tab, guard);
  }
}

// Stand the page agent's key guard down: the one named by `guard`, the one armed by the real check numbered `check` (a check
// whose answer never came, so its guard's name is not known: it is also told never to arm one for that check, should the check
// itself arrive late), or whichever is armed. Behind an open dialog the page runs nothing until it is answered: the stand-down
// is sent all the same and not waited for, and when it runs it takes down only what it names (with no name, the guard is armed
// for at most two seconds and stops guarding then anyway).
async function standDown(tabId, guard, check) {
  const cmd = { cmd: "guard_off", ...(guard !== undefined ? { guard } : {}), ...(check !== undefined ? { check } : {}) };
  if (dbg.get(tabId)?.dialog) { void pageRun(tabId, cmd); return; }
  await unlessDialog(tabId, () => pageRun(tabId, cmd));
}

// Why a real key may not be pressed where focus is (the page agent's `key_probe`), or null when it may.
function refuseKey(msg, seen, deletes) {
  // focus inside a closed shadow root: what is there cannot be told, so only Tab (which leaves) and Escape go to it
  if (seen.kind === "opaque" && msg.key !== "Tab" && msg.key !== "Escape") return { err: "unsupported" };
  if (deletes && (seen.secret || !seen.focused || seen.kind === "frame")) return { err: seen.focused && !seen.secret && seen.kind !== "frame" ? "not_found" : "unsupported" }; // never into a password field, nor into a frame
  if (msg.key === "Enter" && (seen.kind === "frame" || seen.kind === "file")) return { err: "unsupported" };
  if (msg.key === "Tab" && seen.kind === "frame") return { err: "unsupported" }; // focus inside a frame: where Tab would go cannot be told
  if (CARET_KEYS.has(msg.key) && seen.kind === "frame") return { err: "unsupported" }; // what a key does inside a frame cannot be told
  if ((msg.key === "ArrowUp" || msg.key === "ArrowDown") && seen.select) return { err: "unsupported" }; // it changes a select's choice (on a Mac it opens its menu): browser_select_option
  // in a one-line text box Up and Down move no caret: a real one can highlight a browser autofill or password-manager
  // suggestion (which a later Enter would take). The daemon sends those as synthetic keys, which the browser ignores.
  if ((msg.key === "ArrowUp" || msg.key === "ArrowDown") && seen.single_line === true) return { err: "unsupported" };
  if (changesValue(seen.control, msg.key)) return { err: "unsupported" }; // it would change the control's value: browser_fill or browser_select_option
  // the control Enter would press is the one the daemon judged: if the page changed it since, nothing is sent
  if (msg.key === "Enter" && (typeof msg.expect_submit !== "string" || seen.submit !== msg.expect_submit || seen.kind !== msg.expect_kind)) return { err: "conflict" };
  return null;
}

// The page agent is already in the page (a probe put it there): only run a command, without loading it again. Each key of
// real typing asks it something, so this is the cheap way.
async function pageRun(tabId, cmd) {
  try {
    const [res] = await api.scripting.executeScript({ target: { tabId }, func: (c) => globalThis.__deskhand?.run(c) ?? { err: "not_found" }, args: [cmd] });
    return res?.result ?? { err: "unavailable" };
  } catch (_) {
    return { err: "unsupported" };
  }
}

// Whether the field the page agent marked has its own key listeners (an input mask that builds its value from key presses):
// then only real keys fill it, whatever a synthetic edit seems to leave in it. The page agent's own world hands over the
// element by the token of its probe; the debugger lists only the listeners of the world an object belongs to, so the same
// element is looked up again in the page's own world (where the page's listeners are) and its listeners read there. Nothing
// runs in the page for this.
async function listensForKeys(tabId, st, token) {
  const send = (m, p) => api.debugger.sendCommand({ tabId }, m, p);
  const release = (objectId) => { if (objectId) Promise.resolve(send("Runtime.releaseObject", { objectId })).catch(() => {}); };
  for (const contextId of st.worlds.keys()) {
    let r;
    try { r = await send("Runtime.evaluate", { contextId, expression: `globalThis.__deskhand?.typeElement(${JSON.stringify(token)}) ?? null`, returnByValue: false }); } catch (_) { continue; } // a world that is gone
    const ours = r?.result?.objectId;
    if (!ours) continue;
    let theirs = null;
    try {
      const node = await send("DOM.describeNode", { objectId: ours });
      const backendNodeId = node?.node?.backendNodeId;
      if (backendNodeId === undefined) return false;
      theirs = (await send("DOM.resolveNode", { backendNodeId }))?.object?.objectId ?? null; // no context named: the page's own world
      if (!theirs) return false;
      const l = await send("DOMDebugger.getEventListeners", { objectId: theirs, depth: 0 });
      return (l?.listeners ?? []).some((x) => x.type === "keydown" || x.type === "keypress" || x.type === "keyup");
    } catch (_) { return false; } finally { release(ours); release(theirs); }
  }
  return false;
}

// Before `type`: may the text go in as real keys (a text field or text area, not a rich editor), and is the field driven by
// key presses (then it is typed with real keys straight away). Key-driven means both: it looks like an input mask (it asks
// for digits, or shows a pattern like MM/DD/YYYY) and it has key listeners of its own. A field that only listens for keys (a
// search box with suggestions) gets the synthetic insert first. Nothing is typed here. The field judged is remembered with the
// text: `trusted_type` types only that text, into only that element. Reading the listeners can wait on a page that opened a
// dialog, so it is given up when one opens (`conflict`) or after a while (`unavailable`: the synthetic insert then).
const typeBinds = new Map(); // tab -> { token, text }
const LISTENERS_WAIT_MS = 2000;
async function typeProbe(msg) {
  if (typeof msg.text !== "string") return { err: "invalid_input" };
  const d = await debugTab(msg);
  if (d.err) return d;
  if (d.st.dialog) return { err: "conflict" };
  typeBinds.delete(msg.tab);
  const token = crypto.randomUUID();
  const p = await unlessDialog(msg.tab, () => inPage(msg.tab, { cmd: "real_probe", text: msg.text, token, expect_url: msg.expect_url }));
  if (p.err) return p;
  if (!p.ok.real) return { ok: { real: false, key_driven: false } };
  let keyDriven = false;
  if (p.ok.masked === true) {
    const l = await unlessDialog(msg.tab, () => Promise.race([
      listensForKeys(msg.tab, d.st, token).then((v) => ({ ok: v })),
      wait(LISTENERS_WAIT_MS).then(() => ({ err: "unavailable" })),
    ]));
    if (l.err) return l;
    keyDriven = l.ok === true;
  }
  typeBinds.set(msg.tab, { token, text: msg.text });
  return { ok: { real: true, key_driven: keyDriven } };
}

// Type text as a person's keys, a piece at a time (the daemon sends a long text in pieces, the first with `first` and the whole
// text, which the page agent judges and marks the field for). Before every key the page agent says focus is still on that field
// and it is still not a secret: if not, typing stops there and the answer says why. A character a US keyboard has is a key down
// with its text and a key up; any other character, and a line break (never an Enter key, which could send), goes in as text from
// an input method would. Then the field is read back.
const MAX_TYPE_PIECE = 64;
// A page that takes long over each key (a slow keydown handler) is not typed into past this: the daemon waits 10 s for an
// answer, and a key that goes in after it has given up would be typed again by a retry. The time runs from the start (the
// first piece's probe included), and every wait on the page or on the browser is raced against it: no new key is started
// after it, and a key already started is always let up (a key down is never left held). Typing stops, and the answer says
// how far it got (`stopped: "slow"`); at most the one key already on its way may still arrive after the answer.
const TYPE_DEADLINE_MS = 5000;
// the read-back after the last key is given this long (the page may still be busy with it): the answer stays inside the 10 s
const READ_WAIT_MS = 2000;
const LATE = Object.freeze({ late: true });
let checkSeq = 0; // numbers each real_check, so a read-back can tell the page agent which one never answered
// Why typing stopped, when more than one thing says so. That the page agent could not see where a key went (`unguarded`)
// says the most; then what it found about a key or the field (held back, moved, refused, gone); that the page was slow or the
// browser stopped answering says the least, and gives way to either.
function stopFor(now, found) {
  if (now === "dialog") return now;
  if (found === "unguarded") return found;
  return now === null || now === "slow" || now === "unavailable" ? found : now;
}
async function trustedType(msg) {
  const chars = typeof msg.text === "string" ? [...msg.text] : [];
  if (chars.length === 0 || chars.length > MAX_TYPE_PIECE) return { err: "invalid_input" };
  const d = await debugTab(msg);
  if (d.err) return d;
  if (d.st.dialog) return { err: "conflict" };
  if (msg.first === true && typeof msg.all !== "string") return { err: "invalid_input" };
  let late = false;
  let timer;
  const over = new Promise((res) => { timer = setTimeout(() => { late = true; res(LATE); }, TYPE_DEADLINE_MS); });
  const inTime = (p) => Promise.race([p, over]);
  const send = (m, p) => api.debugger.sendCommand({ tabId: msg.tab }, m, p);
  let typed = 0;
  let stopped = null;
  let heldBack = false; // a key the page agent's guard held back (focus moved, or the field became a secret, before it arrived)
  // what came last, for what the read-back says of the guard: a key ("key"), a check that passed and armed the guard with no
  // key after it ("check"), a check whose answer never came in time ("lost", with its number), or a check that stopped typing
  let last = "none";
  let lostN;
  // What may still be armed in the page, for the stand-down on any way out that does not end with the read-back (a dialog, a
  // dialog that opened before the read-back was sent, anything thrown): the guard the last check armed, by its name, and a
  // check that was sent and whose answer was not seen (it may have armed one: by its number, and it is told never to).
  let guardId;
  let pendingN;
  let readSent = false; // the read-back was sent: it stands the guard down itself, whenever the page runs it
  try {
    try {
      if (msg.first === true) {
        // only the field type_probe judged, for only the text it judged: if focus moved, or the page replaced the field, nothing
        const bind = typeBinds.get(msg.tab);
        typeBinds.delete(msg.tab);
        if (!bind || bind.text !== msg.all) return { err: "conflict" };
        const p = await inTime(unlessDialog(msg.tab, () => inPage(msg.tab, { cmd: "real_probe", text: msg.all, bind: bind.token, expect_url: msg.expect_url })));
        if (p === LATE) return { err: "unavailable" }; // nothing was typed
        if (p.err) return p;
        if (!p.ok.real) return { err: "unsupported" };
      }
      for (const raw of chars) {
        const ch = raw === "\r" ? "\n" : raw;
        if (late) { stopped = "slow"; break; } // the key before this one is checked by the read-back
        const n = ++checkSeq;
        pendingN = n;
        const c = await inTime(unlessDialog(msg.tab, () => pageRun(msg.tab, { cmd: "real_check", n, expect_url: msg.expect_url })));
        if (c === LATE) { stopped = "slow"; last = "lost"; lostN = n; break; }
        if (c.err === "conflict") { stopped = "dialog"; break; } // (the check may have armed a guard all the same: pendingN says so)
        pendingN = undefined; // answered
        guardId = undefined; // the check took down the guard of the key before it
        if (c.err) { stopped = "gone"; break; } // the page moved or the page agent is gone
        guardId = c.ok.guard; // a check that passed armed one
        if (c.ok.held === true) { typed = Math.max(0, typed - 1); heldBack = true; } // the last key was held back by the guard: it did not go in
        if (!c.ok.same) { stopped = c.ok.unguarded === true ? "unguarded" : c.ok.why; last = "none"; break; }
        last = "check";
        if (late) { stopped = "slow"; break; } // the check took the rest of the time: no new key after the deadline
        const k = ch === "\n" ? null : charKey(ch);
        const r = await unlessDialog(msg.tab, async () => {
          try {
            if (k) {
              const down = send("Input.dispatchKeyEvent", { type: "keyDown", ...k, text: ch, unmodifiedText: ch });
              down.catch(() => {});
              const gotDown = await inTime(down);
              // the key up follows the key down whatever the time: a key is never left held down
              const up = send("Input.dispatchKeyEvent", { type: "keyUp", ...k });
              up.catch(() => {});
              if (gotDown === LATE || (await inTime(up)) === LATE) return LATE;
            } else if ((await inTime(send("Input.insertText", { text: ch }))) === LATE) {
              return LATE;
            }
            return { ok: true };
          } catch (_) { return { err: "unavailable" }; }
        });
        last = "key";
        if (r === LATE) { typed++; stopped = "slow"; break; } // sent, and still on its way: the read-back says whether it went in
        if (r.err === "conflict") { typed++; stopped = "dialog"; break; } // the key went, and the page opened a dialog
        if (r.err) { stopped = "unavailable"; break; }
        typed++;
      }
    } finally {
      clearTimeout(timer);
    }
    const held = heldBack ? { held_back: true } : {};
    // a dialog: the page runs nothing until it is answered, so the field is not read; the guard is stood down (below) when it can be
    if (stopped === "dialog" || dbg.get(msg.tab)?.dialog) return { ok: { typed, stopped: "dialog", dialog: true, ...held } };
    await wait(50); // let the page act on the last key
    const readCmd = { cmd: "real_read", ...(last === "key" ? {} : last === "lost" ? { last: "lost", n: lostN } : { last: "check" }) };
    // (a dialog that opens before the read-back is sent answers conflict without sending it: the guard is stood down below)
    const read = await Promise.race([unlessDialog(msg.tab, () => { readSent = true; return pageRun(msg.tab, readCmd); }), wait(READ_WAIT_MS).then(() => LATE)]);
    // (a read-back that is late or waits behind a dialog still runs when the page gets to it, and stands the guard down then)
    if (read === LATE) return { ok: { typed, stopped: stopFor(stopped, "slow"), unread: true, ...held } };
    if (read.err === "conflict") return { ok: { typed, stopped: stopped ?? "dialog", dialog: true, ...held } };
    // the read-back speaks only for the last key sent: one the guard held back did not go in; one it never saw went somewhere
    if (read.ok?.held === true) { typed = Math.max(0, typed - 1); heldBack = true; stopped = stopFor(stopped, read.ok.why === "refused" ? "refused" : "moved"); }
    if (read.ok?.unguarded === true) stopped = stopFor(stopped, "unguarded");
    const { held: _held, why: _why, unguarded: _unguarded, ...fields } = read.ok ?? {};
    return { ok: { typed, ...(stopped ? { stopped } : {}), ...(heldBack ? { held_back: true } : {}), ...fields } };
  } finally {
    if (!readSent && (guardId !== undefined || pendingN !== undefined)) await standDown(msg.tab, guardId, pendingN);
  }
}

const ownOrigin = () => `chrome-extension://${api.runtime.id}`;

// Put local files in a file input of an agent tab, the way the picker would: the page agent remembers the input it was told to
// use (nothing is written into the page: a mark in the page could be seen, and moved to another input, by the page's script),
// the debugger asks the page agent's own world for that element, sets its files, and the page agent reads back what it holds.
// `clear` empties it again (the daemon asks when what it holds is not what was sent). Which files may go was judged by the
// daemon; the paths here are only what it sent.
async function uploadFiles(msg) {
  const clearing = msg.clear === true;
  const list = clearing ? [] : msg.files;
  const ok = Array.isArray(list) && (clearing || (list.length >= 1 && list.length <= 20)) && list.every((f) => typeof f === "string" && f.length > 0 && f.length <= 4096);
  if (!ok || typeof msg.el !== "string") return { err: "invalid_input" };
  const d = await debugTab(msg);
  if (d.err) return d;
  if (d.st.dialog) return { err: "conflict" };
  const token = crypto.randomUUID();
  const marked = await unlessDialog(msg.tab, () => inPage(msg.tab, { cmd: "file_mark", el: msg.el, count: Math.max(list.length, 1), token, expect_url: msg.expect_url }));
  if (marked.err) return marked;
  const send = (method, params) => api.debugger.sendCommand({ tabId: msg.tab }, method, params);
  let failed = null;
  const set = await unlessDialog(msg.tab, async () => {
    try {
      let objectId = null;
      for (const contextId of d.st.worlds.keys()) {
        let r;
        try { r = await send("Runtime.evaluate", { contextId, expression: `globalThis.__deskhand?.fileTarget(${JSON.stringify(token)}) ?? null`, returnByValue: false }); } catch (_) { continue; } // a world that is gone
        if (r?.result?.objectId) { objectId = r.result.objectId; break; }
      }
      if (!objectId) return { err: "not_found" };
      try { await send("DOM.setFileInputFiles", { files: list, objectId }); } finally { send("Runtime.releaseObject", { objectId }).catch(() => {}); }
      await wait(150); // let the page act on it
      return { ok: true };
    } catch (_) { return { err: "unsupported" }; }
  });
  // a handler that opens a dialog stops the page: the files are in, and what the field holds cannot be read until it is answered
  if (set.err === "conflict") return { ok: { dialog: true } };
  const done = await unlessDialog(msg.tab, () => inPage(msg.tab, { cmd: "file_done" }));
  if (done.err === "conflict") return { ok: { dialog: true } };
  if (set.err) failed = set.err;
  if (failed) return { err: failed };
  return done.err ? { err: done.err } : { ok: done.ok };
}

async function debugCommand(msg) {
  switch (msg.cmd) {
    case "upload": return uploadFiles(msg);
    case "trusted_key": return trustedKey(msg);
    case "type_probe": return typeProbe(msg);
    case "trusted_type": return trustedType(msg);
    case "page_state": {
      // Firefox (and Zen) have no debugger API: say so, as every other debugger command does, rather than "the switch is off",
      // which would send the person looking for an options switch this browser does not have (R6.5)
      if (!debuggerSupported()) return { err: "unsupported" };
      if (!owned(msg.tab)) return { err: "not_found" };
      const on = await debuggerOn(); // reads only: nothing is attached for this
      const dialog = dbg.get(msg.tab)?.dialog ?? null;
      return { ok: { debugger: on, attached: dbg.has(msg.tab), dialog } };
    }
    case "dialog": {
      const d = await debugTab({ ...msg, expect_url: undefined }); // a dialog blocks the page: its address is read only to be judged by the daemon
      if (d.err) return d;
      if (!d.st.dialog || d.st.dialog.id !== msg.dialog) return { err: "not_found" };
      try {
        await api.debugger.sendCommand({ tabId: msg.tab }, "Page.handleJavaScriptDialog", { accept: msg.accept === true, ...(typeof msg.prompt_text === "string" ? { promptText: msg.prompt_text } : {}) });
      } catch (_) { return { err: "unavailable" }; }
      d.st.dialog = null;
      return { ok: {} };
    }
    case "page_errors": {
      const d = await debugTab({ ...msg, expect_url: undefined });
      if (d.err) return d;
      return { ok: { entries: d.st.errors, dropped: d.st.dropped } };
    }
    default: return null;
  }
}

async function tabCommand(msg) {
  switch (msg.cmd) {
    case "open_tab": {
      if (!isWeb(msg.url)) return { err: "invalid_input" };
      const t = await openForAgent(msg.url);
      created.add(t.id);
      const settling = settle(t.id, t.status === "loading"); // started first: the page may finish loading while the debugger attaches
      await attach(t.id); // so a dialog the page opens while it loads is seen (only if the person turned the switch on)
      return { ok: await landed(t.id, await settling) };
    }
    case "navigate": {
      if (!isWeb(msg.url) || !owned(msg.tab)) return { err: isWeb(msg.url) ? "not_found" : "invalid_input" };
      await api.tabs.update(msg.tab, { url: msg.url });
      return { ok: await landed(msg.tab, await settle(msg.tab, false)) };
    }
    case "select": {
      const t = await api.tabs.get(msg.tab);
      if (typeof msg.expect_url === "string" && t.url !== msg.expect_url) return { err: "not_found" }; // moved since the daemon looked
      // shows the tab in its window (the window is not brought to the front), unless the daemon said to leave it where
      // it is: then the person's view is untouched and the page is driven in the background
      if (msg.show !== false) await api.tabs.update(msg.tab, { active: true });
      if (!created.has(msg.tab)) adopted.add(msg.tab);
      await attach(msg.tab);
      return { ok: await landed(msg.tab, false) };
    }
    case "close": {
      if (!owned(msg.tab)) return { err: "not_found" }; // never a tab we were not given
      created.delete(msg.tab);
      adopted.delete(msg.tab);
      detach(msg.tab);
      declined.delete(msg.tab);
      await api.tabs.remove(msg.tab);
      return { ok: {} };
    }
    case "release": {
      cancelPrompts(msg.tab);
      created.delete(msg.tab);
      adopted.delete(msg.tab);
      detach(msg.tab);
      declined.delete(msg.tab);
      return { ok: {} };
    }
    case "revert": { // the daemon found the tab somewhere it may not be: close it, or blank it
      if (!owned(msg.tab)) return { err: "not_found" };
      cancelPrompts(msg.tab);
      const held = dbg.get(msg.tab);
      if (held) { held.errors.length = 0; held.dropped = 0; held.dialog = null; } // nothing the page it was on said is kept
      if (msg.close === true) {
        created.delete(msg.tab);
        adopted.delete(msg.tab);
        detach(msg.tab);
        await api.tabs.remove(msg.tab);
      } else {
        await api.tabs.update(msg.tab, { url: "about:blank" });
      }
      return { ok: {} };
    }
    case "screenshot": return screenshot(msg);
    default: return null;
  }
}

// ---- credentials: the person types what the model must never see ---------------------------------------------------------------
// A small window of the extension asks the person for the fields the agent named, under the origin the browser reports for the
// tab (never a word of the page's or the model's). What they type goes from that window to this worker and straight into the
// page's fields; the daemon is told which ids were filled and nothing else, and no value is logged or kept past the fill.
//
// The daemon must not wait for a person (it serves every session from one lock): `credentials` opens the window and answers at
// once with a ticket. The person's answer, the deadline, a cancel, the tab moving or going away, or the daemon disconnecting each
// end the request here, where the fill (if any) is done and its outcome kept (it holds no value) for `credentials_status` to hand
// over once.
const PROMPT_PAGE = "prompt.html";
const CRED_DEFAULT_MS = 180000, CRED_MIN_MS = 10000, CRED_MAX_MS = 600000, CRED_KEEP_MS = 900000;
const CRED_KINDS = ["username", "email", "password", "code", "text"];
const prompts = new Map();  // prompt id -> { ticket, tab, expectUrl, spec, windowId, timer, from }: waiting for the person
const inflight = new Map(); // ticket -> the prompt, until its outcome is stored (the fill may still be running)
const outcomes = new Map(); // ticket -> { ok } | { err }: ended, not yet asked for
const plain = (t, n) => String(t ?? "").replace(/[\p{Cf}\p{Cc}\u115f\u1160\u3164\u2800]/gu, " ").replace(/\s+/g, " ").trim().slice(0, n); // no bidi or zero-width characters in what is shown

const closeWindow = (windowId) => { try { Promise.resolve(api.windows.remove(windowId)).catch(() => {}); } catch (_) { /* already gone */ } };

// The prompt ends: the window goes, and the answer (or why there is none) is turned into an outcome.
function finishPrompt(id, answer) {
  const p = prompts.get(id);
  if (!p) return;
  prompts.delete(id);
  clearTimeout(p.timer);
  if (p.windowId !== null) closeWindow(p.windowId);
  complete(p, answer).catch(() => ({ err: "unavailable" })).then((outcome) => {
    inflight.delete(p.ticket);
    outcomes.set(p.ticket, outcome);
    setTimeout(() => outcomes.delete(p.ticket), CRED_KEEP_MS); // one nobody asked for is forgotten
  });
}

async function complete(p, answer) {
  const origin = p.spec.origin;
  if (answer.approved !== true) return { ok: { origin, outcome: answer.timedOut ? "timed_out" : "cancelled" } };
  // the daemon went away (or went away and came back: a new session, which has not been given this tab), or the page moved while the
  // person typed: never fill another page with what was meant for this one
  const sameSession = () => port !== null && port === p.from;
  if (!sameSession()) return { ok: { origin, outcome: "cancelled" } };
  const now = await api.tabs.get(p.tab).catch(() => null);
  if (!sameSession()) return { ok: { origin, outcome: "cancelled" } }; // it went away and came back while the tab was looked up
  if (!now || now.url !== p.expectUrl) return { err: "conflict" };
  const entries = p.spec.fields.filter((f) => typeof answer.values[f.el] === "string").map((f) => ({ token: f.token, value: answer.values[f.el] }));
  const r = await unlessDialog(p.tab, () => inPage(p.tab, { cmd: "cred_fill", entries, expect_url: p.expectUrl }));
  if (r.err) return { err: r.err };
  const byToken = new Map(p.spec.fields.map((f) => [f.token, f.el]));
  const ids = (list) => (Array.isArray(list) ? list : []).map((t) => byToken.get(t)).filter(Boolean);
  // a field the person was shown that was left out of the entries (a blank answer) is reported as empty by the page agent; one it
  // never heard of is one it could not find
  return { ok: { origin, outcome: "filled", filled: ids(r.ok.filled), empty: ids(r.ok.empty), rejected: ids(r.ok.rejected), gone: ids(r.ok.gone) } };
}

// every prompt of a tab ends as a cancel: the tab went, was let go, moved to another address, or the agent withdrew it
function cancelPrompts(tab) {
  for (const [id, p] of [...prompts]) if (p.tab === tab) finishPrompt(id, { cancelled: true });
}

api.windows?.onRemoved?.addListener((windowId) => {
  for (const [id, p] of [...prompts]) if (p.windowId === windowId) finishPrompt(id, { cancelled: true }); // closing the window is saying no
});
api.tabs.onRemoved.addListener((tabId) => cancelPrompts(tabId));
api.tabs.onUpdated.addListener((tabId, info) => {
  if (typeof info?.url !== "string") return;
  for (const [id, p] of [...prompts]) if (p.tab === tabId && info.url !== p.expectUrl) finishPrompt(id, { cancelled: true }); // what the person was shown is not what is there now
});

// Only the extension's own prompt page, for this very request, may read it or answer it. The page is in a window of the extension, so
// its sender has a tab too: what tells it from a content script (whose sender.url is the web page it runs in) is its address, which
// carries the request's unguessable id. No web page can reach this worker with a message at all (nothing is `externally_connectable`),
// and none can load the prompt page (nothing is web accessible).
function fromPrompt(sender, id, p) {
  if (sender?.id !== api.runtime.id || sender.url !== `${api.runtime.getURL(PROMPT_PAGE)}#${id}`) return false;
  return p.windowId === null || sender.tab?.windowId === undefined || sender.tab.windowId === p.windowId;
}

function onPromptMessage(m, sender, respond) {
  const id = String(m.id);
  const p = prompts.get(id);
  if (!p || !fromPrompt(sender, id, p)) return false;
  if (m.type === "deskhand-prompt-init") { respond(p.spec.shown); return false; }
  if (m.type === "deskhand-prompt-answer") {
    if (m.approved === true && m.values && typeof m.values === "object") {
      const values = {};
      for (const f of p.spec.fields) if (typeof m.values[f.el] === "string") values[f.el] = m.values[f.el];
      finishPrompt(id, { approved: true, values });
    } else {
      finishPrompt(id, { cancelled: true });
    }
  }
  return false;
}

const secureOrigin = (u) => u.protocol === "https:" || (u.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(u.hostname));

// Open the window and say so: the answer comes later, through `credentials_status`.
async function credentials(msg, from = port) {
  const els = msg.els;
  if (!Array.isArray(els) || els.length < 1 || els.length > 6 || new Set(els).size !== els.length || !els.every((e) => typeof e === "string" && /^\d+(\.\d+)*$/.test(e))) return { err: "invalid_input" };
  const kinds = Array.isArray(msg.kinds) ? msg.kinds : [];
  const tab = await api.tabs.get(msg.tab);
  if (!tab.url || tab.url !== msg.expect_url || !isWeb(tab.url)) return { err: "not_found" };
  const url = new URL(tab.url);
  const described = await unlessDialog(msg.tab, () => inPage(msg.tab, { cmd: "cred_describe", els, expect_url: msg.expect_url }));
  if (described.err) return described;
  const fields = described.ok.fields.map((f, i) => {
    // what the person is asked for follows the field: one the page treats as secret (a password, a one-time code or card detail by
    // its autocomplete, a masked or "password"-labelled one) is always asked for as a masked input, whatever the agent called it
    const kind = f.type === "password" || f.secret === true ? "password" : CRED_KINDS.includes(kinds[i]) ? kinds[i] : f.type === "email" ? "email" : "text";
    return { el: f.el, token: f.token, kind, label: plain(f.label, 60) };
  });
  const origin = url.origin;
  const shown = { origin, secure: secureOrigin(url), reason: plain(msg.reason, 300), fields: fields.map((f) => ({ el: f.el, kind: f.kind, label: f.label })) };
  const wanted = Number.isFinite(msg.timeout_ms) ? msg.timeout_ms : CRED_DEFAULT_MS;
  const ms = Math.min(Math.max(wanted, CRED_MIN_MS), CRED_MAX_MS);
  const id = crypto.randomUUID(), ticket = crypto.randomUUID();
  const p = { ticket, from, tab: msg.tab, expectUrl: msg.expect_url, spec: { origin, fields, shown }, windowId: null, timer: setTimeout(() => finishPrompt(id, { timedOut: true }), ms) };
  prompts.set(id, p);
  inflight.set(ticket, p);
  try {
    const win = await api.windows.create({ url: `${api.runtime.getURL(PROMPT_PAGE)}#${id}`, type: "popup", width: 440, height: Math.min(330 + 64 * fields.length, 720), focused: true });
    if (prompts.has(id)) p.windowId = win?.id ?? null; else if (win?.id !== undefined) closeWindow(win.id);
  } catch (_) {
    prompts.delete(id); inflight.delete(ticket); clearTimeout(p.timer);
    return { err: "unavailable" };
  }
  return { ok: { ticket, origin } };
}

// The outcome of a request: what the person did, or that they have not yet. Asking again gives the same answer (a reply that was lost on
// the way is not an answer that is gone); the daemon ends it with `credentials_cancel`, or it is forgotten after a while.
function credentialsStatus(msg) {
  const ticket = String(msg.ticket);
  if (outcomes.has(ticket)) return outcomes.get(ticket);
  return inflight.has(ticket) ? { ok: { outcome: "pending" } } : { err: "not_found" };
}

// The agent withdraws a request (it was stopped, gave up waiting, or never heard the ticket): the window closes and nothing is filled. By
// ticket, or by tab when the ticket never reached the daemon. It also ends a finished one, whose outcome is then forgotten.
function credentialsCancel(msg) {
  if (typeof msg.tab === "number") cancelPrompts(msg.tab);
  if (typeof msg.ticket === "string") {
    for (const [id, p] of [...prompts]) if (p.ticket === msg.ticket) finishPrompt(id, { cancelled: true });
    outcomes.delete(msg.ticket);
  }
  return { ok: {} };
}

// A prompt window whose request this worker does not know (the worker was restarted: the requests lived in its memory) is of no use to
// anyone and would sit there with a live button: close it.
async function closeOrphanPrompts() {
  try {
    const wins = await api.windows?.getAll?.({ populate: true });
    for (const w of wins ?? []) if ((w.tabs ?? []).some((t) => String(t.url ?? t.pendingUrl ?? "").startsWith(api.runtime.getURL(PROMPT_PAGE)))) closeWindow(w.id);
  } catch (_) { /* nothing to close */ }
}
void closeOrphanPrompts();

const SENDS_INPUT = new Set(["click", "key", "type", "set", "append"]);

async function onCommand(msg, from = port) {
  if (msg.type === "ready") return;
  const { id, cmd } = msg;
  if (id === undefined) return;
  const reply = replyOn(from);
  try {
    if (cmd === "tabs") return reply(id, { ok: await listTabs() });
    // a command for a frame of another origin (R6.2), whatever it is, never goes anywhere but through here: four commands, and the
    // page agent in the frame checks the rest
    if (msg.frame !== undefined) {
      if (!FRAME_CMDS.has(cmd) || !Number.isInteger(msg.frame) || msg.frame <= 0 || typeof msg.expect_url !== "string") return reply(id, { err: "unsupported" });
      const r = await unlessDialog(msg.tab, () => inPage(msg.tab, { ...msg, third_party: true }, msg.frame));
      return reply(id, r.err ? { err: r.err } : { ok: r.ok });
    }
    if (cmd === "xframes") {
      const r = await unlessDialog(msg.tab, () => xframes(msg));
      return reply(id, r.err ? { err: r.err } : { ok: r.ok });
    }
    if (cmd === "watch") {
      watching = msg.on === true;
      const active = (await listTabs()).find((t) => t.active);
      if (active) await inPage(active.tab, { cmd: "watch", on: watching });
      return reply(id, { ok: {} });
    }
    if (["open_tab", "navigate", "select", "close", "release", "revert", "screenshot"].includes(cmd)) {
      const r = await tabCommand(msg);
      return reply(id, r.err ? { err: r.err } : { ok: r.ok });
    }
    if (["trusted_key", "type_probe", "trusted_type", "page_state", "dialog", "page_errors", "upload"].includes(cmd)) {
      const r = await debugCommand(msg);
      return reply(id, r.err ? { err: r.err } : { ok: r.ok });
    }
    if (["credentials", "credentials_status", "credentials_cancel"].includes(cmd)) {
      const r = cmd === "credentials" ? await credentials(msg, from) : cmd === "credentials_status" ? credentialsStatus(msg) : credentialsCancel(msg);
      return reply(id, r.err ? { err: r.err } : { ok: r.ok });
    }
    if (cmd === "dropdown") { // browser_select_option on a dropdown the page built: reads only (see content.js)
      const r = await unlessDialog(msg.tab, () => inPage(msg.tab, msg));
      return reply(id, r.err ? { err: r.err } : { ok: r.ok });
    }
    if (["snapshot", "text", "form", "frames", "at", "wait_selector", "click", "append", "set", "hover", "key", "key_probe", "type", "focus", "scroll"].includes(cmd)) {
      const r = await unlessDialog(msg.tab, () => inPage(msg.tab, msg));
      // a click, key, text, value or append during which a dialog (alert, confirm, prompt) opened: most likely its own handler's, so it took effect,
      // the page is held behind the dialog, and nothing could be read back. Not a refusal; the answer says so, and that it is not known (below)
      if (SENDS_INPUT.has(cmd) && r.err === "conflict" && r.opened) return reply(id, { ok: { dialog: true } });
      return reply(id, r.err ? { err: r.err } : { ok: r.ok });
    }
    reply(id, { err: "unsupported" });
  } catch (_) {
    reply(id, { err: "unavailable" });
  }
}

// Page events -> daemon
api.runtime.onMessage.addListener((m, sender, respond) => {
  if (typeof m?.type === "string" && m.type.startsWith("deskhand-prompt-")) return onPromptMessage(m, sender, respond);
  if (m?.type === "deskhand-event" && sender.tab && watching) {
    port?.postMessage({ type: "event", tab: sender.tab.id, url: m.url, event: m.event });
  }
});

// Keep watching the tab the user is on.
async function rewatch(tabId) {
  if (watching && tabId !== undefined) await inPage(tabId, { cmd: "watch", on: true });
}
api.tabs.onRemoved.addListener((tabId) => { created.delete(tabId); adopted.delete(tabId); dbg.delete(tabId); typeBinds.delete(tabId); });
api.tabs.onActivated.addListener(({ tabId }) => rewatch(tabId));
api.tabs.onUpdated.addListener((tabId, info, tab) => { if (info.status === "complete" && tab.active) rewatch(tabId); });

connect();
