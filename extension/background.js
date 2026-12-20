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

function connect() {
  try {
    port = api.runtime.connectNative(HOST);
  } catch (_) {
    return schedule();
  }
  port.onMessage.addListener(onCommand);
  port.onDisconnect.addListener(() => {
    port = null;
    closeCreated(); // the agent is gone: the tabs it opened go with it, the person's tabs it took over are let go
    void api.runtime.lastError; // read it so the browser does not log an unchecked error
    schedule();
  });
  port.postMessage({ type: "hello", browser: BROWSER, extension_version: api.runtime.getManifest().version });
}

function schedule() {
  setTimeout(connect, retry);
  retry = Math.min(retry * 2, 30000); // back off while the daemon is not running
}

const reply = (id, body) => port?.postMessage({ id, ...body });

async function listTabs() {
  const focused = await api.tabs.query({ active: true, lastFocusedWindow: true });
  const focusedId = focused[0]?.id;
  const tabs = await api.tabs.query({});
  tabs.sort((a, b) => a.windowId - b.windowId || a.index - b.index);
  return tabs.map((t) => ({ tab: t.id, title: t.title ?? "", url: t.url ?? "", active: t.id === focusedId, showing: !!t.active, loading: t.status === "loading" }));
}

// Run a command in a tab's page agent, injecting it first if needed. Pages the browser
// forbids scripting (chrome://, the web store, PDF viewer) answer "unsupported".
async function inPage(tabId, cmd) {
  try {
    await api.scripting.executeScript({ target: { tabId }, files: ["content.js"] });
    const [res] = await api.scripting.executeScript({
      target: { tabId },
      func: (c) => globalThis.__deskhand.run(c),
      args: [cmd],
    });
    return res?.result ?? { err: "unavailable" };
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

async function tabCommand(msg) {
  switch (msg.cmd) {
    case "open_tab": {
      if (!isWeb(msg.url)) return { err: "invalid_input" };
      const t = await openForAgent(msg.url);
      created.add(t.id);
      return { ok: await landed(t.id, await settle(t.id, t.status === "loading")) };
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
      return { ok: await landed(msg.tab, false) };
    }
    case "close": {
      if (!owned(msg.tab)) return { err: "not_found" }; // never a tab we were not given
      created.delete(msg.tab);
      adopted.delete(msg.tab);
      await api.tabs.remove(msg.tab);
      return { ok: {} };
    }
    case "release": {
      created.delete(msg.tab);
      adopted.delete(msg.tab);
      return { ok: {} };
    }
    case "revert": { // the daemon found the tab somewhere it may not be: close it, or blank it
      if (!owned(msg.tab)) return { err: "not_found" };
      if (msg.close === true) {
        created.delete(msg.tab);
        adopted.delete(msg.tab);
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

async function onCommand(msg) {
  if (msg.type === "ready") return;
  const { id, cmd } = msg;
  if (id === undefined) return;
  try {
    if (cmd === "tabs") return reply(id, { ok: await listTabs() });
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
    if (["snapshot", "text", "form", "at", "click", "append", "set", "hover", "key", "type", "focus", "scroll"].includes(cmd)) {
      const r = await inPage(msg.tab, msg);
      return reply(id, r.err ? { err: r.err } : { ok: r.ok });
    }
    reply(id, { err: "unsupported" });
  } catch (_) {
    reply(id, { err: "unavailable" });
  }
}

// Page events -> daemon
api.runtime.onMessage.addListener((m, sender) => {
  if (m?.type === "deskhand-event" && sender.tab && watching) {
    port?.postMessage({ type: "event", tab: sender.tab.id, url: m.url, event: m.event });
  }
});

// Keep watching the tab the user is on.
async function rewatch(tabId) {
  if (watching && tabId !== undefined) await inPage(tabId, { cmd: "watch", on: true });
}
api.tabs.onActivated.addListener(({ tabId }) => rewatch(tabId));
api.tabs.onUpdated.addListener((tabId, info, tab) => { if (info.status === "complete" && tab.active) rewatch(tabId); });

connect();
