// End-to-end check of the extension in a real Firefox-family browser (Firefox or Zen), isolated from the person's own
// browser: a headless instance with a throwaway profile, the extension installed temporarily over WebDriver BiDi,
// a private daemon and bridge socket, and a local fixture server. Drives the browser_* tools through `deskhand mcp`.
//
//   cargo build && node extension/test/firefox.mjs [path to the browser binary]
//   DESKHAND_FIREFOX=/Applications/Firefox.app/Contents/MacOS/firefox node extension/test/firefox.mjs
//
// Exit 0 all passed, 1 something failed, 77 skipped (no browser, or no Node WebSocket).
//
// It needs the native-messaging host manifest `dev.deskhand.engine.json` in the browser's directory (Firefox and Zen both
// read ~/Library/Application Support/Mozilla/NativeMessagingHosts). If the file is not there, the test installs it with
// `deskhand browser install --browser firefox` and removes it again at the end; if it is already there it is used and left.
// Nothing in the person's own profile is touched: the browser started here has its own profile and `--no-remote`.
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync, mkdirSync } from "node:fs";
import http from "node:http";
import { homedir, tmpdir, platform } from "node:os";
import { join, dirname, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const SKIP = 77;
const delay = (ms) => new Promise((r) => setTimeout(r, ms));

const candidates = [process.argv[2], process.env.DESKHAND_FIREFOX, "/Applications/Firefox.app/Contents/MacOS/firefox", "/Applications/Zen.app/Contents/MacOS/zen"].filter(Boolean);
const browserPath = candidates.find((p) => existsSync(p));
const deskhand = process.env.DESKHAND_BIN || join(root, "target/debug/deskhand");
if (!browserPath || !existsSync(deskhand) || typeof WebSocket === "undefined" || platform() !== "darwin") {
  console.log("skipped: needs macOS, Node with a global WebSocket, a built target/debug/deskhand and Firefox or Zen (set DESKHAND_FIREFOX)");
  process.exit(SKIP);
}

const work = mkdtempSync(join(tmpdir(), "dhff-"));
const profile = join(work, "profile");
mkdirSync(profile);
const bridge = join(work, "b.sock");
const sock = join(work, "d.sock");
const extDir = join(work, "ext");
const results = [];
const cleanups = [];
const say = (s) => console.log(s);

// ---- the page the tests run against, and a second host the site policy must refuse ----
const page = readFileSync(join(here, "page.html"), "utf8");
const server = http.createServer((req, res) => {
  res.setHeader("content-type", "text/html; charset=utf-8");
  if (req.url.startsWith("/other")) return res.end("<title>Other</title><p>the other host</p>");
  res.end(page);
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const port = server.address().port;
const URL_OK = `http://127.0.0.1:${port}/page`;
const URL_BLOCKED = `http://localhost:${port}/other`; // same server, a host the policy does not list

// ---- the native-messaging manifest ----
const manifest = join(homedir(), "Library/Application Support/Mozilla/NativeMessagingHosts/dev.deskhand.engine.json");
const hadManifest = existsSync(manifest);
if (!hadManifest) {
  const r = spawnSync(deskhand, ["browser", "install", "--browser", "firefox"], { encoding: "utf8" });
  if (r.status !== 0) { console.log("cannot install the native host manifest:", r.stderr || r.stdout); process.exit(1); }
  cleanups.push(() => spawnSync(deskhand, ["browser", "uninstall", "--browser", "firefox"]));
  say(`installed ${manifest} (removed again at the end)`);
} else {
  say(`using the existing ${manifest} (left in place)`);
}

// ---- the extension ----
spawnSync("sh", [join(root, "extension/build.sh"), "firefox", extDir]);

// ---- daemon ----
const daemon = spawn(deskhand, ["daemon", "--socket", sock, "--audit", join(work, "audit.jsonl"), "--browser-bridge", "--bridge", bridge, "--allow", "Firefox", "--allow-sites", "127.0.0.1"], { stdio: ["ignore", "ignore", "pipe"] });
let daemonErr = "";
daemon.stderr.on("data", (d) => { daemonErr += d; });
cleanups.push(() => daemon.kill("SIGKILL"));
for (let i = 0; i < 50 && !existsSync(sock); i++) await delay(100);

// ---- the browser ----
writeFileSync(join(profile, "user.js"), [
  'user_pref("extensions.autoDisableScopes", 0);',
  'user_pref("browser.shell.checkDefaultBrowser", false);',
  'user_pref("datareporting.policy.dataSubmissionEnabled", false);',
  'user_pref("app.update.auto", false);',
].join("\n"));
const bport = 9400 + Math.floor(Math.random() * 500);
const browser = spawn(browserPath, ["--headless", "--no-remote", "--profile", profile, "--remote-debugging-port", String(bport)], {
  env: { ...process.env, MOZ_HEADLESS: "1", DESKHAND_BRIDGE: bridge },
  stdio: "ignore", detached: true,
});
cleanups.push(() => { try { process.kill(-browser.pid, "SIGKILL"); } catch {} });
let socket;
for (let i = 0; i < 100 && !socket; i++) {
  await delay(200);
  socket = await new Promise((r) => { const s = new WebSocket(`ws://127.0.0.1:${bport}/session`); s.onopen = () => r(s); s.onerror = () => r(null); });
}
const finish = async (code) => {
  for (const c of cleanups.reverse()) { try { c(); } catch {} }
  try { socket?.close(); } catch {}
  server.closeAllConnections?.(); server.close();
  await delay(300);
  rmSync(work, { recursive: true, force: true });
  process.exit(code);
};
if (!socket) { console.log("the browser's BiDi endpoint did not come up"); await finish(1); }
const replies = new Map(); let bid = 0;
socket.onmessage = (e) => { const m = JSON.parse(e.data); replies.get(m.id)?.(m); };
const bidi = (method, params = {}) => new Promise((r) => { const id = ++bid; replies.set(id, r); socket.send(JSON.stringify({ id, method, params })); });
await bidi("session.new", { capabilities: {} });
const installed = await bidi("webExtension.install", { extensionData: { type: "path", path: extDir } });
if (installed.error) { console.log("extension install failed:", JSON.stringify(installed)); await finish(1); }

const version = spawnSync(browserPath, ["--version"], { encoding: "utf8" }).stdout.trim();
say(`browser: ${version} (${browserPath})`);

// ---- MCP over stdio, through the daemon ----
const mcp = spawn(deskhand, ["mcp", "--socket", sock], { stdio: ["pipe", "pipe", "pipe"] });
cleanups.push(() => mcp.kill("SIGKILL"));
const waiting = new Map(); let mid = 0;
createInterface({ input: mcp.stdout }).on("line", (l) => { try { const m = JSON.parse(l); waiting.get(m.id)?.(m); } catch {} });
const rpc = (method, params = {}) => new Promise((r) => { const id = ++mid; waiting.set(id, r); mcp.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n"); });
await rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "ff-e2e", version: "0" } });
mcp.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
const tool = async (name, args = {}) => {
  for (let attempt = 0; ; attempt++) {
    const r = await rpc("tools/call", { name, arguments: { app: "Firefox", ...args } });
    const content = r.result?.content ?? [];
    const text = content.filter((c) => c.type === "text").map((c) => c.text).join("\n") || JSON.stringify(r);
    // "the lease on this app lapsed; retry" is what the first call after a long wait answers: the message says to retry
    if (r.result?.isError && /no_lease/.test(text) && attempt < 2) continue;
    return { text, error: r.result?.isError === true, content };
  }
};

// the extension connects to the host, which connects to the daemon: wait for the browser to appear
let up = false;
for (let i = 0; i < 100 && !up; i++) { up = !(await tool("browser_tabs")).error; if (!up) await delay(300); }
if (!up) {
  console.log("the extension never connected to the daemon.\ndaemon said:", daemonErr.slice(-600));
  await finish(1);
}

// ---- helpers over BiDi: look at the real page ----
const contexts = async () => (await bidi("browsingContext.getTree", {})).result?.contexts ?? [];
const evalIn = async (ctx, expression) => {
  const r = await bidi("script.evaluate", { expression, target: { context: ctx }, awaitPromise: true, resultOwnership: "none" });
  if (r.error || r.result?.type === "exception") throw new Error(JSON.stringify(r.result?.exceptionDetails?.text ?? r.error ?? r));
  const v = r.result.result;
  return v.type === "string" || v.type === "number" || v.type === "boolean" ? v.value : v.type === "null" ? null : JSON.stringify(v);
};
const pageContext = async () => (await contexts()).find((c) => c.url.startsWith(URL_OK))?.context;

async function check(name, fn) {
  try { const note = await fn(); results.push([name, true, note]); say(`PASS ${name}${note ? ` (${note})` : ""}`); }
  catch (e) { results.push([name, false, e.message]); say(`FAIL ${name}: ${e.message}`); }
}
const assert = (c, m) => { if (!c) throw new Error(m); };

let tab;
await check("open a tab on an allowed page", async () => {
  const r = await tool("browser_open_tab", { url: URL_OK });
  assert(!r.error, r.text);
  tab = Number(/tab[_ =:]*(\d+)/i.exec(r.text)?.[1] ?? /(\d+)/.exec(r.text)?.[1]);
  for (let i = 0; i < 30 && !(await pageContext()); i++) await delay(200);
  assert(await pageContext(), "the page never loaded in the browser");
  return r.text.split("\n")[0].slice(0, 100);
});

let state = "";
await check("snapshot lists the form; password value and hidden elements are not sent", async () => {
  await delay(500);
  const r = await tool("read_tree", {});
  assert(!r.error, r.text);
  state = r.text;
  assert(state.includes("Full name"), "no Full name field in:\n" + state.slice(0, 600));
  assert(!state.includes("hunter2-secret"), "a password value was sent");
  assert(!state.includes("Secret admin") && !state.includes("Invisible") && !state.includes("Aria hidden"), "a hidden element was listed");
  return `${state.split("\n").length} lines`;
});

// the id of the control labelled `label`: a label's own text (StaticText) is listed first and is not the control
const find = (label) => {
  const line = state.split("\n").find((l) => l.includes(label) && !l.includes("StaticText"));
  return line && /\b(e\d+)\b/.exec(line)?.[1] || (line && /\[([\d.]+)\]/.exec(line)?.[1]);
};

await check("fill a text field and read it back in the page", async () => {
  const id = find("Full name"); assert(id, "no id for Full name");
  const r = await tool("browser_fill", { id, text: "Ada Lovelace" });
  assert(!r.error, r.text);
  assert((await evalIn(await pageContext(), "document.getElementById('name').value")) === "Ada Lovelace", "the page's value is not what was filled");
  return r.text.split("\n")[0].slice(0, 80);
});

await check("select an option, tick a checkbox, fill a contenteditable", async () => {
  state = (await tool("read_tree", {})).text;
  const ctx = await pageContext();
  let r = await tool("browser_select_option", { id: find("Plan"), option: "Free" });
  assert(!r.error, r.text);
  assert((await evalIn(ctx, "document.getElementById('plan').value")) === "Free", "select");
  r = await tool("browser_fill", { id: find("I agree"), text: "true" });
  assert(!r.error, r.text);
  assert((await evalIn(ctx, "document.getElementById('agree').checked")) === true, "checkbox");
  r = await tool("browser_fill", { id: find("Notes"), text: "hello rich" });
  assert(!r.error, r.text);
  assert((await evalIn(ctx, "document.getElementById('rich').textContent")) === "hello rich", "contenteditable");
});

await check("a password field cannot be filled", async () => {
  const r = await tool("browser_fill", { id: find("Password"), text: "x" });
  assert(r.error, "a password field accepted text: " + r.text);
  assert((await evalIn(await pageContext(), "document.getElementById('pw').value")) === "hunter2-secret", "the password field changed");
  return r.text.split("\n")[0].slice(0, 80);
});

await check("press (click) runs the page's handler", async () => {
  const before = Number(await evalIn(await pageContext(), "window.log.length"));
  const r = await tool("press", { id: find("Create account") });
  assert(!r.error, r.text);
  const after = Number(await evalIn(await pageContext(), "window.log.length"));
  assert(after === before + 1, `window.log went ${before} -> ${after}`);
});

await check("hover and a key press reach the page as events", async () => {
  state = (await tool("read_tree", {})).text;
  const ctx = await pageContext();
  await evalIn(ctx, "window.__seen=[];for (const t of ['mouseover','mouseenter','pointerover']) document.getElementById('hov').addEventListener(t,()=>window.__seen.push(t));document.getElementById('keys').addEventListener('keydown',e=>window.__seen.push('key:'+e.key));0");
  let r = await tool("browser_hover", { id: find("Hover target") });
  assert(!r.error, r.text);
  r = await tool("browser_press_key", { key: "Enter", id: find("Key sink") });
  assert(!r.error, r.text);
  const seen = await evalIn(ctx, "JSON.stringify(window.__seen)");
  assert(seen.includes("mouseover") || seen.includes("pointerover"), "no hover event: " + seen);
  assert(seen.includes("key:Enter"), "no key event: " + seen);
  return seen;
});

await check("navigate inside an allowed host, then to a refused one", async () => {
  const ok = await tool("browser_navigate", { url: `http://127.0.0.1:${port}/other`, tab });
  assert(!ok.error, ok.text);
  let title = "";
  for (let i = 0; i < 30 && title !== "Other"; i++) { await delay(200); title = (await contexts()).find((c) => c.url.includes("/other"))?.url ? "Other" : ""; }
  assert(title === "Other", "the tab never went to /other");
  const bad = await tool("browser_navigate", { url: URL_BLOCKED, tab });
  assert(bad.error && /policy/.test(bad.text), "a refused host was navigated to: " + bad.text.slice(0, 120));
  // back to the fixture page for what follows
  const back = await tool("browser_navigate", { url: URL_OK, tab });
  assert(!back.error, back.text);
  for (let i = 0; i < 30 && !(await pageContext()); i++) await delay(200);
  assert(await pageContext(), "did not come back to the fixture page");
});

await check("a tab on a host the policy does not list is refused", async () => {
  const r = await tool("browser_open_tab", { url: URL_BLOCKED });
  assert(r.error || /block|policy/i.test(r.text), "it opened: " + r.text);
  const tabs = (await tool("browser_tabs")).text;
  assert(!tabs.includes("the other host") && !/localhost/.test(tabs.replace(/blocked/g, "")) || /blocked|policy/i.test(tabs), "the blocked page shows in the list:\n" + tabs);
  return r.text.split("\n")[0].slice(0, 90);
});

await check("a screenshot of the visible tab", async () => {
  // only the tab showing in its window can be photographed and deskhand never switches tabs for a picture
  const first = await tool("browser_screenshot", { max_side: 600 });
  assert(first.error && /foreground_required/.test(first.text), "a background tab was photographed or refused for another reason: " + first.text.slice(0, 160));
  const sel = await tool("browser_select_tab", { tab });
  assert(!sel.error, sel.text);
  const r = await tool("browser_screenshot", { max_side: 600 });
  const img = r.content.find((c) => c.type === "image");
  assert(!r.error && img, "no picture: " + r.text.slice(0, 200));
  const bytes = Buffer.from(img.data, "base64");
  assert(bytes.subarray(1, 4).toString() === "PNG" || bytes[0] === 0xff, "not a PNG or JPEG");
  return `${bytes.length} bytes`;
});

await check("close a tab the agent opened", async () => {
  const opened = await tool("browser_open_tab", { url: `http://127.0.0.1:${port}/other` });
  assert(!opened.error, opened.text);
  const n = Number(/tab (\d+)/.exec(opened.text)?.[1]);
  const before = (await contexts()).length;
  const r = await tool("browser_close_tab", { tab: n });
  assert(!r.error, r.text);
  let after = before;
  for (let i = 0; i < 30 && after >= before; i++) { await delay(200); after = (await contexts()).length; }
  assert(after < before, `${before} tabs before, ${after} after`);
});

await check("the extension closes a tab it opened when the session ends", async () => {
  assert(await pageContext(), "the tab is not open before");
  mcp.stdin.end();
  let gone = false;
  for (let i = 0; i < 40 && !gone; i++) { await delay(250); gone = !(await pageContext()); }
  assert(gone, "the agent's tab is still open after the session ended");
});

const failed = results.filter((r) => !r[1]);
say(`\n${results.length - failed.length}/${results.length} passed on ${version}`);
if (failed.length) say("failed: " + failed.map((f) => f[0]).join("; "));
await finish(failed.length ? 1 : 0);
