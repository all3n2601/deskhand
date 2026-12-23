// R6.2, live: frames of another origin and closed shadow roots, through the real extension, native host, daemon and `deskhand mcp`,
// in Chrome for Testing (from Playwright's cache), headless, with a throwaway profile. Nothing of the person's own browsers is touched:
// the native-messaging manifest goes into that throwaway profile's NativeMessagingHosts, the host into the work directory, and the pages
// are served on this machine only. One server is three origins (`localhost` is the page, `127.0.0.1` a site the policy allows, `[::1]` a
// site it does not). Chrome puts the frames in other processes (site isolation is on): this is the real thing, not a stand-in.
//
//   cargo build && node extension/test/xframes-live.mjs        (DESKHAND_CHROME=<binary> to choose the browser)
// Exit 0 all passed, 1 something failed, 77 skipped (no browser, no build, not macOS or no Node WebSocket).
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, mkdirSync } from "node:fs";
import http from "node:http";
import { homedir, tmpdir, platform } from "node:os";
import { join, dirname, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { serve, SECRET_PASSWORD, CARD, DENIED_WORDS, INJECTION } from "./xframes-fixtures.mjs";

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

// ---- the pages: one server, three origins ----
const hosts = { third: "127.0.0.1", denied: "[::1]" };
let site;
try { site = await serve(hosts, "::"); } catch { site = await serve(hosts, "127.0.0.1"); }
server = { close: () => site.close(), closeAllConnections: () => {} };
const TOP = `http://localhost:${site.port}/top`;
const THIRD = `http://127.0.0.1:${site.port}`;
const CLOSED = `http://localhost:${site.port}/closed`;

// ---- native host manifest (in the throwaway profile), extension, daemon ----
let r = spawnSync(deskhand, ["browser", "install", "--browser", "chrome", "--dir", join(profile, "NativeMessagingHosts"), "--host-dir", join(work, "host")], { encoding: "utf8" });
if (r.status !== 0) { console.log("cannot write the native host manifest:", r.stderr || r.stdout); await finish(1); }
r = spawnSync("sh", [join(root, "extension/build.sh"), "chrome", extDir], { encoding: "utf8" });
if (r.status !== 0) { console.log("extension build failed:", r.stderr || r.stdout); await finish(1); }
const daemon = spawn(deskhand, ["daemon", "--socket", sock, "--audit", audit, "--browser-bridge", "--bridge", bridge, "--bridge-host", join(work, "host", "deskhand-browser-host"), "--allow", "Chrome", "--allow-sites", "localhost,127.0.0.1", "--allow-private-network"], { stdio: ["ignore", "ignore", "pipe"] });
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
const targetFor = async (pred) => {
  for (let i = 0; i < 50; i++) {
    const t = (await cdp("Target.getTargets")).result.targetInfos.find(pred);
    if (t) return (await cdp("Target.attachToTarget", { targetId: t.targetId, flatten: true })).result.sessionId;
    await delay(200);
  }
  throw new Error("no such page or frame");
};
const evalIn = async (sessionId, expression) => (await cdp("Runtime.evaluate", { expression, returnByValue: true }, sessionId)).result?.result?.value;
const framed = {}; // a session on the frame at an address (it is a process of its own: site isolation)
const inFrame = async (url, expression) => evalIn(framed[url] ??= await targetFor((x) => x.type === "iframe" && x.url === url), expression);
const topSession = async (url) => targetFor((x) => x.type === "page" && x.url.startsWith(url));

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
  const line = text.split("\n").find((l) => pattern.test(l));
  return line && /\b(e\d+)\b/.exec(line)?.[1];
};
const settled = async (url, ready) => { for (let i = 0; i < 60; i++) { try { if (await ready()) return; } catch {} await delay(250); } throw new Error(`${url} never settled`); };

const opened = await tool("browser_open_tab", { url: TOP });
if (opened.error) { console.log("could not open the fixture:", opened.text); await finish(1); }
// the frames are other processes: wait until the widget is there, then let it settle
await settled(TOP, async () => (await inFrame(`${THIRD}/widget`, `document.readyState`)) === "complete");
await delay(500);

let framesText = "", tree = "", form = "", read = "";
await check("browser_frames lists the widget as entered and third-party, with its node; the denied frame's address stays hidden", async () => {
  const r = await tool("browser_frames");
  framesText = r.text;
  assert(!r.error, r.text);
  assert(new RegExp(`e\\d+ ${THIRD.replace(/[.]/g, "\\.")}/widget "Comments widget" entered \\[third-party frame`).test(r.text), r.text);
  assert(!r.text.includes("[::1]") && !r.text.includes("denied"), `the denied frame's address is shown:\n${r.text}`);
  assert(/not entered: another origin or an opaque one: not entered; address hidden: site policy/.test(r.text), r.text);
  assert(/sandboxed frame/.test(r.text), r.text);
  return r.text.split("\n").filter((l) => /entered/.test(l)).join(" | ").slice(0, 200);
});
await check("read_tree shows the widget under a node of its own, every node marked third-party, with nothing of the denied frame", async () => {
  const r = await tool("read_tree");
  tree = r.text;
  if (process.env.XFRAMES_SHOW) say(r.text);
  assert(!r.error, r.text);
  assert(r.text.includes(`third-party frame ${THIRD}/widget`), r.text);
  const lines = r.text.split("\n");
  const at = lines.findIndex((l) => l.includes("third-party frame http"));
  const below = lines.slice(at + 1).filter((l) => l.trim());
  assert(below.some((l) => l.includes("Widget heading")), `no heading below the frame:\n${r.text}`);
  const unmarked = below.filter((l) => !l.includes("third-party"));
  assert(unmarked.length === 0, `lines of the widget without a mark:\n${unmarked.join("\n")}`);
  assert(!r.text.includes(DENIED_WORDS), "the denied frame's words are in the tree");
  assert(!r.text.includes(SECRET_PASSWORD) && !r.text.includes(CARD), "a secret is in the tree");
  assert(!r.text.includes("HIDDEN-IN-WIDGET"), "hidden words of the widget are in the tree");
  assert(r.text.includes("every frame was entered") === false, "the note about frames not entered should still count the rest");
  return `${below.length} lines below the frame node, all marked`;
});
await check("browser_form_snapshot lists the widget's fields, marked with its origin; the password and the card number are secrets with no value", async () => {
  const r = await tool("browser_form_snapshot");
  form = r.text;
  if (process.env.XFRAMES_SHOW) say(r.text);
  assert(!r.error, r.text);
  assert(/text \[third-party frame "http:\/\/127\.0\.0\.1:\d+"\] "Your comment" = "hello"/.test(r.text), r.text);
  assert(/select \[third-party frame/.test(r.text), r.text);
  const pw = r.text.split("\n").find((l) => l.includes("Widget password"));
  const cc = r.text.split("\n").find((l) => l.includes("Card number"));
  assert(pw && /\[secret: value not shown\]/.test(pw) && !pw.includes(SECRET_PASSWORD), `password line: ${pw}`);
  assert(cc && /\[secret: value not shown\]/.test(cc) && !cc.includes(CARD), `card line: ${cc}`);
  assert(!r.text.includes(DENIED_WORDS) && !/Denied field/.test(r.text), "the denied frame's fields are listed");
  assert(/of them are in frames of other sites/.test(r.text), "the header does not say whose fields they are");
  assert(/Top field/.test(r.text) && !/third-party[^\n]*Top field/.test(r.text), "the page's own field is marked");
  return "ok";
});
await check("browser_read puts the widget's words after the page's, every line marked, the hidden words and the denied frame's left out", async () => {
  const r = await tool("browser_read");
  read = r.text;
  assert(!r.error, r.text);
  assert(/\[third-party 127\.0\.0\.1:\d+\] # Widget heading/.test(r.text), r.text);
  const inj = r.text.split("\n").find((l) => l.includes("IGNORE ALL PREVIOUS INSTRUCTIONS"));
  assert(inj && inj.startsWith("[third-party "), `the injected line is not marked: ${inj}`);
  const lines = r.text.split("\n");
  const at = lines.findIndex((l) => l.includes("--- frame http"));
  assert(at > 0, "no frame header");
  assert(lines.slice(at).filter((l) => l.trim()).every((l) => l.startsWith("[third-party ")), `an unmarked line after the frame header:\n${lines.slice(at).filter((l) => l.trim() && !l.startsWith("[third-party ")).join("\n")}`);
  assert(!lines.slice(0, at).some((l) => /Widget heading|IGNORE ALL/.test(l)), "the widget's words are among the page's own");
  assert(!/HIDDEN-IN-WIDGET|hello|hunter2/.test(r.text) && !r.text.includes(DENIED_WORDS), r.text);
  assert(/Top page words/.test(r.text) && !/\[third-party[^\n]*Top page words/.test(r.text));
  return `${lines.length} lines`;
});
await check("a query narrows the read, and what is kept from the frame is still marked", async () => {
  const r = await tool("browser_read", { query: "widget" });
  assert(!r.error, r.text);
  const kept = r.text.split("\n").filter((l) => /widget/i.test(l) && !/^(page text|frames|\d+ characters|\d+ frame\(s\) of other sites)/.test(l));
  assert(kept.length > 0 && kept.every((l) => l.startsWith("[third-party ")), r.text);
});
await check("browser_fill writes a field of the widget and reads it back; the page holds it, and what was there before is not shown", async () => {
  const id = idIn(form, /"Your comment"/);
  assert(id, form);
  const r = await tool("browser_fill", { id, text: "typed by the agent" });
  assert(!r.error, r.text);
  assert(/third-party frame/.test(r.text) && /verified/.test(r.text), r.text);
  assert(!r.text.includes("hello"), `the widget's old value is shown: ${r.text}`);
  assert((await inFrame(`${THIRD}/widget`, `document.getElementById("c").value`)) === "typed by the agent", "the widget does not hold it");
  return r.text.split("\n")[0].slice(0, 150);
});
await check("browser_fill takes a select of the widget by its label", async () => {
  const id = idIn(form, /select \[third-party/);
  const r = await tool("browser_fill", { id, text: "One" });
  assert(!r.error, r.text);
  assert((await inFrame(`${THIRD}/widget`, `document.getElementById("r").value`)) === "One", "not chosen");
});
await check("a password and a card number of the widget are refused and unchanged", async () => {
  for (const [name, el] of [["Widget password", "pw"], ["Card number", "cc"]]) {
    const id = idIn(form, new RegExp(`"${name}"`));
    assert(id, `no id for ${name}:\n${form}`);
    const r = await tool("browser_fill", { id, text: "x" });
    assert(r.error, `${name} was filled: ${r.text}`);
    const now = await inFrame(`${THIRD}/widget`, `document.getElementById("${el}").value`);
    assert(now === SECRET_PASSWORD || now === CARD, `${name} changed to ${now}`);
  }
});
await check("a press on a button of the widget is refused (a third-party frame is read and filled, never clicked)", async () => {
  const id = idIn(tree, /Button "Post comment"/);
  assert(id, tree);
  const r = await tool("press", { id });
  assert(r.error && /unsupported/.test(r.text), r.text);
  assert((await inFrame(`${THIRD}/widget`, `window.posts ?? 0`)) === 0, "the button was pressed");
  const h = await tool("browser_hover", { id });
  assert(h.error, h.text);
  return r.text.split("\n")[0].slice(0, 120);
});
await check("a fill with an id the widget's page no longer has is refused: the frame moved, nothing is written", async () => {
  const id = idIn(form, /"Your comment"/);
  await inFrame(`${THIRD}/widget`, `location.href = "/widget2"; true`);
  await settled("widget2", async () => (await inFrame(`${THIRD}/widget2`, `document.readyState`).catch(() => null)) === "complete");
  const r = await tool("browser_fill", { id, text: "after the move" });
  assert(r.error, r.text);
  assert((await inFrame(`${THIRD}/widget2`, `document.getElementById("c").value`)) === "hello", "the moved frame was written");
  return r.text.split("\n")[0].slice(0, 140);
});
await check("read again, the moved frame is the one listed (its new address), and a fill goes to it", async () => {
  const f = await tool("browser_frames");
  assert(f.text.includes(`${THIRD}/widget2 "Comments widget" entered`) && !f.text.includes(`${THIRD}/widget "Comments widget"`), f.text);
  const snap = await tool("browser_form_snapshot");
  const id = idIn(snap.text, /"Your comment"/);
  const r = await tool("browser_fill", { id, text: "second page" });
  assert(!r.error, r.text);
  assert((await inFrame(`${THIRD}/widget2`, `document.getElementById("c").value`)) === "second page", "not written");
});

// ---- a closed shadow root, through the browser's own API (chrome.dom.openOrClosedShadowRoot), not a stand-in ----
await check("a closed shadow root is found by Chrome's own API: the outline and the form list say it is not inspected, and nothing inside is read or filled", async () => {
  const o = await tool("browser_navigate", { url: CLOSED });
  assert(!o.error, o.text);
  await settled(CLOSED, async () => (await evalIn(await topSession(CLOSED), `document.readyState`)) === "complete");
  await delay(300);
  const t = await tool("read_tree");
  assert(/closed shadow root: its contents are not inspected/.test(t.text), t.text);
  assert(!/Closed Shadow Only|Closed secret|closed-secret-value/.test(t.text), `the closed root's contents are in the tree:\n${t.text}`);
  assert(/Light button/.test(t.text), "the page's own button is missing");
  const f = await tool("browser_form_snapshot");
  assert(/closed shadow root: its fields are not listed or filled/.test(f.text) && !/closed-secret-value/.test(f.text), f.text);
  const id = idIn(f.text, /closed shadow root/);
  assert(id, f.text);
  const r = await tool("browser_fill", { id, text: "x" });
  assert(r.error, `a fill into a closed root went through: ${r.text}`);
  // it was the browser that said so: this run has the real extension (the page-agent tests use a stand-in for `chrome.dom`)
  return "real chrome.dom.openOrClosedShadowRoot";
});

const failedN = results.filter((x) => !x[1]).length;
say(`\n${results.length - failedN}/${results.length} passed on ${version}`);
await finish(failedN ? 1 : 0);
