// R6.7, live: browser_select_option on the dropdowns of dropdowns.html, through the real extension, native host, daemon and
// `deskhand mcp`, in Chrome for Testing (from Playwright's cache), headless, with a throwaway profile. Nothing of the person's own
// browsers is touched: the native-messaging manifest goes into that throwaway profile's NativeMessagingHosts, the host into the work
// directory, and the page is served on 127.0.0.1 only. It also plays the same choices the way an agent had to before (press, read,
// press again), and prints how many tool calls each way took.
//
//   cargo build && node extension/test/dropdowns-live.mjs        (DESKHAND_CHROME=<binary> to choose the browser)
// Exit 0 all passed, 1 something failed, 77 skipped (no browser, no build, not macOS or no Node WebSocket).
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, mkdirSync } from "node:fs";
import http from "node:http";
import { homedir, tmpdir, platform } from "node:os";
import { join, dirname, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const SKIP = 77;
const delay = (ms) => new Promise((r) => setTimeout(r, ms));

function findChrome() {
  if (process.env.DESKHAND_CHROME && existsSync(process.env.DESKHAND_CHROME)) return process.env.DESKHAND_CHROME;
  const base = join(homedir(), "Library/Caches/ms-playwright");
  if (!existsSync(base)) return null;
  for (const d of readdirSync(base).filter((d) => /^chromium-\d+$/.test(d)).sort().reverse()) {
    const p = join(base, d, "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing");
    const x = join(base, d, "chrome-mac/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing");
    if (existsSync(p)) return p;
    if (existsSync(x)) return x;
  }
  return null;
}
const chrome = findChrome();
const deskhand = process.env.DESKHAND_BIN || join(root, "target/debug/deskhand");
if (!chrome || !existsSync(deskhand) || typeof WebSocket === "undefined" || platform() !== "darwin") {
  console.log("skipped: needs macOS, Node with a global WebSocket, a built target/debug/deskhand and Chrome for Testing (set DESKHAND_CHROME)");
  process.exit(SKIP);
}

// a unix socket path must fit in ~100 bytes
const work = mkdtempSync(join(tmpdir().length > 40 ? "/tmp" : tmpdir(), "dhcs-"));
const profile = join(work, "profile");
mkdirSync(profile);
const bridge = join(work, "b.sock"), sock = join(work, "d.sock"), extDir = join(work, "ext"), audit = join(work, "audit.jsonl");
const cleanups = [];
let finishing = false, server;
const finish = async (code) => {
  if (finishing) return new Promise(() => {});
  finishing = true;
  for (const c of cleanups.reverse()) { try { c(); } catch {} }
  try { server?.closeAllConnections?.(); server?.close(); } catch {}
  await delay(300);
  try { rmSync(work, { recursive: true, force: true }); } catch {}
  process.exit(code);
};
for (const sig of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(sig, () => finish(130));
process.on("uncaughtException", (e) => { console.log("uncaught:", e?.stack ?? e); finish(1); });
process.on("unhandledRejection", (e) => { console.log("unhandled rejection:", e?.stack ?? e); finish(1); });
setTimeout(() => { console.log("timed out after 4 minutes"); finish(1); }, 240_000).unref();

// ---- the fixture page ----
const page = readFileSync(join(here, "dropdowns.html"), "utf8");
server = http.createServer((req, res) => { res.setHeader("content-type", "text/html; charset=utf-8"); res.end(page); });
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const URL_OK = `http://127.0.0.1:${server.address().port}/dropdowns`;

// ---- native host manifest (in the throwaway profile), extension, daemon ----
let r = spawnSync(deskhand, ["browser", "install", "--browser", "chrome", "--dir", join(profile, "NativeMessagingHosts"), "--host-dir", join(work, "host")], { encoding: "utf8" });
if (r.status !== 0) { console.log("cannot write the native host manifest:", r.stderr || r.stdout); await finish(1); }
r = spawnSync("sh", [join(root, "extension/build.sh"), "chrome", extDir], { encoding: "utf8" });
if (r.status !== 0) { console.log("extension build failed:", r.stderr || r.stdout); await finish(1); }
const daemon = spawn(deskhand, ["daemon", "--socket", sock, "--audit", audit, "--browser-bridge", "--bridge", bridge, "--bridge-host", join(work, "host", "deskhand-browser-host"), "--allow", "Chrome", "--allow-sites", "127.0.0.1", "--allow-private-network"], { stdio: ["ignore", "ignore", "pipe"] });
let daemonErr = "";
daemon.stderr.on("data", (d) => { daemonErr += d; });
cleanups.push(() => daemon.kill("SIGKILL"));
for (let i = 0; i < 50 && !existsSync(sock); i++) await delay(100);

// ---- the browser: headless, its own profile, only our extension; a debugging port the OS picks (for reading the page) ----
const browser = spawn(chrome, [
  "--headless=new", `--user-data-dir=${profile}`, `--load-extension=${extDir}`, `--disable-extensions-except=${extDir}`,
  "--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--disable-sync", "--password-store=basic", "--use-mock-keychain", "about:blank",
], { env: { ...process.env, DESKHAND_BRIDGE: bridge }, stdio: ["ignore", "ignore", "pipe"], detached: true });
cleanups.push(() => { try { process.kill(-browser.pid, "SIGKILL"); } catch {} });
const devtools = await new Promise((res) => {
  let buf = "";
  const t = setTimeout(() => res(null), 20000);
  browser.stderr.on("data", (d) => { buf += d; const m = buf.match(/DevTools listening on (ws:\/\/\S+)/); if (m) { clearTimeout(t); res(m[1]); } });
});
if (!devtools) { console.log("the browser did not start"); await finish(1); }
const version = spawnSync(chrome, ["--version"], { encoding: "utf8" }).stdout.trim();

// ---- CDP, to look at the real page (never to act on it) ----
const cdpWs = new WebSocket(devtools);
await new Promise((res) => (cdpWs.onopen = res));
let cid = 0; const cwait = new Map();
cdpWs.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && cwait.has(d.id)) { cwait.get(d.id)(d); cwait.delete(d.id); } };
const cdp = (method, params = {}, sessionId) => new Promise((res) => { const id = ++cid; cwait.set(id, res); cdpWs.send(JSON.stringify({ id, method, params, sessionId })); });
let pageSession = null;
const pageEval = async (expression) => {
  if (!pageSession) {
    const t = (await cdp("Target.getTargets")).result.targetInfos.find((x) => x.type === "page" && x.url.startsWith(URL_OK));
    if (!t) throw new Error("the fixture page is not open");
    pageSession = (await cdp("Target.attachToTarget", { targetId: t.targetId, flatten: true })).result.sessionId;
  }
  const v = await cdp("Runtime.evaluate", { expression, returnByValue: true }, pageSession);
  return v.result?.result?.value;
};

// ---- MCP over stdio, through the daemon: every tool call is counted ----
const mcp = spawn(deskhand, ["mcp", "--socket", sock], { stdio: ["pipe", "pipe", "pipe"] });
cleanups.push(() => mcp.kill("SIGKILL"));
const waiting = new Map(); let mid = 0;
createInterface({ input: mcp.stdout }).on("line", (l) => { try { const m = JSON.parse(l); waiting.get(m.id)?.(m); } catch {} });
const rpc = (method, params = {}) => new Promise((res) => { const id = ++mid; waiting.set(id, res); mcp.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n"); setTimeout(() => res({ error: { message: `${method} timed out` } }), 60_000); });
await rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "dropdowns-live", version: "0" } });
mcp.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
let calls = 0;
const tool = async (name, args = {}) => {
  calls++;
  const t0 = Date.now();
  const res = await rpc("tools/call", { name, arguments: { app: "Chrome", ...args } });
  const text = (res.result?.content ?? []).filter((c) => c.type === "text").map((c) => c.text).join("\n") || JSON.stringify(res);
  return { text, error: res.result?.isError === true || !!res.error, ms: Date.now() - t0 };
};
let up = false;
for (let i = 0; i < 100 && !up; i++) { up = !(await tool("browser_tabs")).error; if (!up) await delay(300); }
if (!up) { console.log("the extension never connected to the daemon.\ndaemon said:", daemonErr.slice(-600)); await finish(1); }

const results = [];
const say = (s) => console.log(s);
async function check(name, fn) {
  try { const note = await fn(); results.push([name, true]); say(`PASS ${name}${note ? `  (${note})` : ""}`); }
  catch (e) { results.push([name, false]); say(`FAIL ${name}: ${e.message}`); }
}
const assert = (c, m) => { if (!c) throw new Error(m); };
const idIn = (text, pattern) => {
  const line = text.split("\n").find((l) => pattern.test(l) && !l.includes("StaticText"));
  return line && /\b(e\d+)\b/.exec(line)?.[1];
};
const auditActs = () => existsSync(audit) ? readFileSync(audit, "utf8").split("\n").filter((l) => l.includes('"act"')).length : 0;

const opened = await tool("browser_open_tab", { url: URL_OK });
if (opened.error) { console.log("could not open the fixture:", opened.text); await finish(1); }
for (let i = 0; i < 30; i++) { try { if (await pageEval("document.readyState") === "complete") break; } catch {} await delay(200); }
await delay(300);

// ---- the new way: one call per dropdown ----
const newCalls = {};
const one = async (label, pattern, option, readBack) => {
  const tree = await tool("read_tree");
  const id = idIn(tree.text, pattern);
  assert(id, `no id for ${label} in the read`);
  const before = calls;
  const r = await tool("browser_select_option", { id, option });
  newCalls[label] = calls - before;
  assert(!r.error, r.text);
  const v = await pageEval(readBack);
  return { r, v, id };
};
await check("ul/li list behind a button: one call, the page holds the choice", async () => {
  const { r, v } = await one("ul/li list behind a button", /Button "Choose a state"/, "Colorado", `document.getElementById("state-btn").textContent`);
  assert(v === "Colorado", `the button says ${v}`);
  return r.text.split("\n")[0];
});
await check("react-select-like combobox with a portal menu: one call, the single value shows it", async () => {
  const acts = auditActs();
  const { r, v } = await one("react-select-like combobox (portal)", /PopUpButton "Location"/, "calif", `document.querySelector("#loc .rs__single-value")?.textContent`);
  assert(v === "California", `the control shows ${v}`);
  assert(auditActs() - acts >= 3, `each step is in the audit log (press, type, press): ${auditActs() - acts} act lines`);
  return `${r.text.split("\n")[0]}; ${auditActs() - acts} act lines in the audit log`;
});
await check("typeahead: one call, the box holds the label", async () => {
  const { r, v } = await one("typeahead", /PopUpButton "City"/, "Boulder", `document.getElementById("city").value`);
  assert(v === "Boulder", `the box holds ${v}`);
  return r.text.split("\n")[0];
});
await check("an ambiguous label is refused with the candidates; the page is unchanged and the list closed", async () => {
  const id = idIn((await tool("read_tree")).text, /Button "Campus"/);
  const r = await tool("browser_select_option", { id, option: "springfield" });
  assert(r.error && /fits 2 options/.test(r.text), r.text);
  assert(await pageEval(`document.getElementById("campus-btn").textContent`) === "Campus", "the campus changed");
  assert(await pageEval(`document.getElementById("campus-list").hidden`) === true, "the list was left open");
  return r.text.split("\n")[0].slice(0, 140);
});
await check("a disabled option is refused and not chosen", async () => {
  const id = idIn((await tool("read_tree")).text, /PopUpButton "Location"/);
  const r = await tool("browser_select_option", { id, option: "Hawaii" });
  assert(r.error && /disabled/.test(r.text), r.text);
  assert(await pageEval(`document.querySelector("#loc .rs__single-value")?.textContent`) === "California", "the choice changed");
  return r.text.split("\n")[0].slice(0, 120);
});
await check("a missing label lists what the list showed", async () => {
  const id = idIn((await tool("read_tree")).text, /Button "Colorado"/);
  const r = await tool("browser_select_option", { id, option: "Atlantis" });
  assert(r.error && /The list shows: "Alabama", "California", "Colorado", "New York", "New York City"/.test(r.text), r.text);
  return r.text.split("\n")[0].slice(0, 160);
});
await check("a button that would submit its form is never pressed", async () => {
  const id = idIn((await tool("read_tree")).text, /Button "Pick and send"/);
  const r = await tool("browser_select_option", { id, option: "One" });
  assert(r.error && /submit/.test(r.text), r.text);
  assert((await pageEval("window.__submitted ?? 0")) === 0, "the form was submitted");
});
await check("the form snapshot lists them as custom selects with what they show", async () => {
  const f = await tool("browser_form_snapshot");
  assert(!f.error, f.text);
  for (const want of [/custom select "Location" = "California"/, /custom select "Colorado" = "Colorado"/, /custom select "City" = "Boulder"/]) assert(want.test(f.text), `${want} not in:\n${f.text}`);
  assert(!/custom widget: use browser_click/.test(f.text), "still marked unsupported");
});
await check("nothing was submitted", async () => assert((await pageEval("window.__submitted ?? 0")) === 0, "submitted"));

// ---- the old way, on a fresh copy of the page: press, read, press the option, read back ----
const nav = await tool("browser_navigate", { url: URL_OK });
assert(!nav.error, nav.text);
pageSession = null;
for (let i = 0; i < 30; i++) { try { if (await pageEval(`document.getElementById("state-btn")?.textContent`) === "Choose a state") break; } catch {} await delay(200); }
const oldCalls = {}, oldChose = {};
// what an agent had: press the control, read, press what the read names, read the value back. `chose` is judged on the page itself.
const oldWay = async (label, steps, chose) => { const before = calls; const note = await steps(); oldCalls[label] = calls - before; oldChose[label] = await chose(); return `${note}; chosen: ${oldChose[label] ? "yes" : "no"}`; };
await check("before: the ul/li list behind a button, press by press", async () => oldWay("ul/li list behind a button", async () => {
  let tree = (await tool("read_tree")).text;
  await tool("press", { id: idIn(tree, /Button "Choose a state"/) });
  tree = (await tool("read_tree")).text;
  // a plain li has no role: it is text in the read, with no id a press can take
  const opt = idIn(tree, /"Colorado"/);
  if (opt) await tool("press", { id: opt });
  await tool("browser_form_snapshot");
  return `pressed ${opt ?? "nothing (no id for the option)"}; the button says ${await pageEval(`document.getElementById("state-btn").textContent`)}`;
}, async () => (await pageEval(`document.getElementById("state-btn").textContent`)) === "Colorado"));
await check("before: the react-select-like combobox, press by press", async () => oldWay("react-select-like combobox (portal)", async () => {
  let tree = (await tool("read_tree")).text;
  const id = idIn(tree, /PopUpButton "Location"/);
  await tool("press", { id }); // a scripted click: this widget opens on mousedown, so nothing shows
  tree = (await tool("read_tree")).text;
  await tool("type_text", { text: "calif" }); // typing filters and opens it
  tree = (await tool("read_tree")).text;
  const opt = idIn(tree, /"California"/);
  if (opt) await tool("press", { id: opt });
  await tool("browser_form_snapshot");
  return `pressed ${opt ?? "nothing"} (${(tree.split("\n").find((l) => l.includes(opt + " ")) ?? "").trim().slice(0, 60)}); the control shows ${await pageEval(`document.querySelector("#loc .rs__single-value, #loc .rs__placeholder")?.textContent`)}`;
}, async () => (await pageEval(`document.querySelector("#loc .rs__single-value")?.textContent`)) === "California"));
await check("before: the typeahead, press by press", async () => oldWay("typeahead", async () => {
  let tree = (await tool("read_tree")).text;
  await tool("press", { id: idIn(tree, /PopUpButton "City"/) });
  await tool("type_text", { text: "Boulder" });
  tree = (await tool("read_tree")).text;
  const opt = idIn(tree, /"Boulder"/);
  if (opt) await tool("press", { id: opt });
  await tool("browser_form_snapshot");
  return `pressed ${opt ?? "nothing"} (${(tree.split("\n").find((l) => l.includes(opt + " ")) ?? "").trim().slice(0, 60)}); the box holds what was typed, list still open: ${!(await pageEval(`document.getElementById("city-list").hidden`))}`;
}, async () => (await pageEval(`document.getElementById("city").value === "Boulder" && document.getElementById("city-list").hidden`)) === true));

say(`\ntool calls per dropdown (the new way counts its read_tree for the id; the old way ends with a form snapshot to read the value back):`);
say(`| dropdown | before: calls (chosen?) | now: calls (chosen?) |`);
say(`|---|---|---|`);
for (const k of Object.keys(newCalls)) say(`| ${k} | ${oldCalls[k] ?? "-"} (${oldChose[k] ? "yes" : "no"}) | ${newCalls[k] + 1} (yes) |`);
const failedN = results.filter((x) => !x[1]).length;
say(`\n${results.length - failedN}/${results.length} passed on ${version}`);
await finish(failedN ? 1 : 0);
