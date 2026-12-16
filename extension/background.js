// deskhand service worker. Holds the native-messaging connection to `deskhand-browser-host`,
// turns commands from the daemon into calls on the page agent (content.js), and forwards
// page events back. It decides nothing: policy, leases and auditing live in the daemon.
const api = globalThis.browser ?? globalThis.chrome;
const HOST = "dev.deskhand.engine";
const BROWSER = typeof browser !== "undefined" && navigator.userAgent.includes("Firefox") ? "firefox" : "chrome";

let port = null;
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
  return tabs.map((t) => ({ tab: t.id, title: t.title ?? "", url: t.url ?? "", active: t.id === focusedId }));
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
    if (["snapshot", "click", "append"].includes(cmd)) {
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
