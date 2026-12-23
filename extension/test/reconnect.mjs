// Live check of the extension health check (R6.6) in a real Chrome for Testing, isolated from the person's own browser:
// headless, a throwaway --user-data-dir with its own NativeMessagingHosts, a private daemon and bridge socket, and a
// fixture page on 127.0.0.1. Drives the browser_* tools through `deskhand mcp`, and breaks the link two ways:
//   1. suspend the native host it talks through (SIGSTOP): a link that has gone quiet with the port still open. The
//      daemon must call it silent and fail calls at once saying the extension is reconnecting; the extension's
//      watchdog must drop the port and connect again.
//   2. stop the extension's service worker over DevTools (ServiceWorker.stopAllWorkers), as the browser does to an
//      idle one: the browser closes its port. The keepalive alarm must bring it back,
//      and the next call must succeed without anyone doing anything.
//
//   cargo build && node extension/test/reconnect.mjs
//   DESKHAND_CHROME="/path/to/Google Chrome for Testing" node extension/test/reconnect.mjs
//
// Exit 0 all passed, 1 something failed, 77 skipped (no Chrome for Testing, no built deskhand, or not macOS).
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, mkdirSync } from "node:fs";
import http from "node:http";
import net from "node:net";
import { homedir, tmpdir, platform } from "node:os";
import { join, dirname, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const SKIP = 77;
const delay = (ms) => new Promise((r) => setTimeout(r, ms));

// Chrome for Testing from Playwright's cache: never the person's own Chrome
function findChrome() {
  if (process.env.DESKHAND_CHROME && existsSync(process.env.DESKHAND_CHROME)) return process.env.DESKHAND_CHROME;
  const cache = join(homedir(), "Library/Caches/ms-playwright");
  if (!existsSync(cache)) return null;
  for (const d of readdirSync(cache).filter((d) => /^chromium-\d+$/.test(d)).sort().reverse()) {
    for (const arch of ["chrome-mac-arm64", "chrome-mac", "chrome-mac-x64"]) {
      const p = join(cache, d, arch, "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing");
      if (existsSync(p)) return p;
    }
  }
  return null;
}
const chromePath = findChrome();
const deskhand = process.env.DESKHAND_BIN || join(root, "target/debug/deskhand");
if (!chromePath || !existsSync(deskhand) || typeof WebSocket === "undefined" || platform() !== "darwin") {
  console.log("skipped: needs macOS, Node with a global WebSocket, a built target/debug/deskhand and Chrome for Testing (Playwright's cache, or DESKHAND_CHROME)");
  process.exit(SKIP);
}

// a unix socket path must fit in ~100 bytes
const work = mkdtempSync(join(tmpdir().length > 40 ? "/tmp" : tmpdir(), "dhrc-"));
const profile = join(work, "profile");
mkdirSync(profile);
const bridge = join(work, "b.sock");
const sock = join(work, "d.sock");
const extDir = join(work, "ext");
const cleanups = [];
const results = [];
const say = (s) => console.log(s);
let finishing = false, server, cdpSocket;
const finish = async (code) => {
  if (finishing) return new Promise(() => {});
  finishing = true;
  for (const c of cleanups.reverse()) { try { c(); } catch {} }
  try { cdpSocket?.close(); } catch {}
  try { server?.closeAllConnections?.(); server?.close(); } catch {}
  await delay(300);
  try { rmSync(work, { recursive: true, force: true }); } catch {}
  process.exit(code);
};
for (const sig of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(sig, () => finish(130));
process.on("uncaughtException", (e) => { console.log("uncaught:", e?.stack ?? e); finish(1); });
process.on("unhandledRejection", (e) => { console.log("unhandled rejection:", e?.stack ?? e); finish(1); });
setTimeout(() => { console.log("timed out after 4 minutes"); finish(1); }, 240_000).unref();

// ---- fixture ----
const page = readFileSync(join(here, "page.html"), "utf8");
server = http.createServer((req, res) => { res.setHeader("content-type", "text/html; charset=utf-8"); res.end(page); });
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const URL_OK = `http://127.0.0.1:${server.address().port}/page`;

// ---- extension, native host manifest (inside the throwaway profile only), daemon ----
const built = spawnSync("sh", [join(root, "extension/build.sh"), "chrome", extDir], { encoding: "utf8" });
if (built.status !== 0) { say("extension build failed: " + (built.stderr || built.stdout)); await finish(1); }
const inst = spawnSync(deskhand, ["browser", "install", "--browser", "chrome", "--dir", join(profile, "NativeMessagingHosts"), "--host-dir", join(work, "host")], { encoding: "utf8" });
if (inst.status !== 0) { say("cannot write the host manifest: " + (inst.stderr || inst.stdout)); await finish(1); }

const daemon = spawn(deskhand, ["daemon", "--socket", sock, "--audit", join(work, "audit.jsonl"), "--browser-bridge", "--bridge", bridge, "--bridge-host", join(work, "host", "deskhand-browser-host"), "--allow", "Chrome", "--allow-sites", "127.0.0.1", "--allow-private-network"], { stdio: ["ignore", "ignore", "pipe"] });
let daemonErr = "";
daemon.stderr.on("data", (d) => { daemonErr += d; });
cleanups.push(() => daemon.kill("SIGKILL"));
for (let i = 0; i < 50 && !existsSync(sock); i++) await delay(100);

// ---- the browser: headless, throwaway profile, a debugging port asked of the OS ----
const bport = await new Promise((r) => { const s = net.createServer(); s.listen(0, "127.0.0.1", () => { const p = s.address().port; s.close(() => r(p)); }); });
const chrome = spawn(chromePath, [
  "--headless=new", `--user-data-dir=${profile}`, `--remote-debugging-port=${bport}`, "--no-first-run", "--no-default-browser-check",
  `--load-extension=${extDir}`, `--disable-extensions-except=${extDir}`, "--disable-background-networking", "about:blank",
], { env: { ...process.env, DESKHAND_BRIDGE: bridge }, stdio: ["ignore", "ignore", "pipe"], detached: true });
cleanups.push(() => { try { process.kill(-chrome.pid, "SIGKILL"); } catch {} });
const wsUrl = await new Promise((res) => {
  let buf = "";
  const t = setTimeout(() => res(null), 20_000);
  chrome.stderr.on("data", (d) => { buf += d; const m = buf.match(/DevTools listening on (ws:\/\/\S+)/); if (m) { clearTimeout(t); res(m[1]); } });
});
if (!wsUrl) { say("Chrome for Testing did not start"); await finish(1); }
say(`browser: ${spawnSync(chromePath, ["--version"], { encoding: "utf8" }).stdout.trim()}`);

// ---- DevTools, at the browser level ----
cdpSocket = new WebSocket(wsUrl);
await new Promise((r) => (cdpSocket.onopen = r));
let cid = 0; const cwait = new Map();
cdpSocket.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && cwait.has(d.id)) { cwait.get(d.id)(d); cwait.delete(d.id); } };
const cdp = (method, params = {}, sessionId) => new Promise((res) => { const id = ++cid; cwait.set(id, res); cdpSocket.send(JSON.stringify({ id, method, params, sessionId })); });
const worker = async () => (await cdp("Target.getTargets")).result.targetInfos.find((t) => t.type === "service_worker" && t.url.startsWith("chrome-extension://") && t.url.endsWith("/background.js"));

// ---- MCP through the daemon ----
const mcp = spawn(deskhand, ["mcp", "--socket", sock], { stdio: ["pipe", "pipe", "pipe"] });
cleanups.push(() => mcp.kill("SIGKILL"));
const waiting = new Map(); let mid = 0;
createInterface({ input: mcp.stdout }).on("line", (l) => { try { const m = JSON.parse(l); waiting.get(m.id)?.(m); } catch {} });
const rpc = (method, params = {}) => new Promise((r) => { const id = ++mid; waiting.set(id, r); mcp.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n"); setTimeout(() => r({ error: { message: `${method} timed out` } }), 60_000); });
await rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "reconnect-e2e", version: "0" } });
mcp.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
const tool = async (name, args = {}) => {
  const t0 = performance.now();
  const r = await rpc("tools/call", { name, arguments: { app: "Chrome", ...args } });
  const text = (r.result?.content ?? []).filter((c) => c.type === "text").map((c) => c.text).join("\n") || JSON.stringify(r);
  return { text, error: r.result?.isError === true || !!r.error, ms: Math.round(performance.now() - t0) };
};
const doctor = () => spawnSync(deskhand, ["doctor", "--socket", sock], { encoding: "utf8" }).stdout.split("\n").find((l) => l.includes("browser bridge")) ?? "";

async function check(name, fn) {
  try { const note = await fn(); results.push([name, true, note]); say(`PASS ${name}${note ? ` (${note})` : ""}`); }
  catch (e) { results.push([name, false, e.message]); say(`FAIL ${name}: ${e.message}`); }
}
const assert = (c, m) => { if (!c) throw new Error(m); };
const until = async (ok, ms) => { const t0 = performance.now(); while (performance.now() - t0 < ms) { if (await ok()) return Math.round(performance.now() - t0); await delay(100); } return null; };

await check("the extension attaches and answers pings", async () => {
  const t = await until(async () => doctor().includes("answers pings"), 30_000);
  assert(t !== null, "doctor never said it answers pings: " + doctor() + "\ndaemon: " + daemonErr.slice(-400));
  return doctor().trim().slice(0, 160);
});

await check("a tab opens and its page is read", async () => {
  const r = await tool("browser_open_tab", { url: URL_OK });
  assert(!r.error, r.text);
  await delay(500);
  const t = await tool("read_tree");
  assert(!t.error && t.text.includes("Full name"), t.text.slice(0, 300));
  return `open ${r.ms} ms, read ${t.ms} ms`;
});

// ---- 1. a link that goes quiet with the port still open ----
// The native host Chrome started for this profile is suspended (SIGSTOP): the port stays open and nothing gets through
// either way. The daemon must call the connection silent and fail calls at once; the extension's watchdog must give
// up on the port and connect again through a new host, and the next call must work.
const hostPids = () => spawnSync("pgrep", ["-f", join(work, "host")], { encoding: "utf8" }).stdout.split("\n").filter(Boolean).map(Number).filter((p) => p !== daemon.pid); // the daemon's own command line names the host (--bridge-host)
await check("a link that goes quiet: calls fail at once saying it is reconnecting, then the watchdog reconnects", async () => {
  const pids = hostPids();
  assert(pids.length === 1, "expected one host process, found " + JSON.stringify(pids));
  cleanups.push(() => { try { process.kill(pids[0], "SIGKILL"); } catch {} });
  const t0 = performance.now();
  process.kill(pids[0], "SIGSTOP");
  const silentAt = await until(async () => doctor().includes("not answering pings"), 30_000);
  assert(silentAt !== null, "never judged silent: " + doctor());
  const d = doctor();
  const r = await tool("browser_tabs");
  assert(r.error, "a call over a quiet link succeeded?\n" + r.text);
  assert(/reconnect/i.test(r.text), "the error does not say it is reconnecting:\n" + r.text);
  assert(r.ms < 1500, `the call took ${r.ms} ms`);
  const back = await until(async () => doctor().includes("answers pings") && !hostPids().every((p) => p === pids[0]), 60_000);
  assert(back !== null, "the extension never reconnected: " + doctor());
  const backAt = Math.round(performance.now() - t0);
  const after = await tool("browser_tabs");
  assert(!after.error, after.text);
  try { process.kill(pids[0], "SIGKILL"); } catch {}
  return `judged silent ${silentAt} ms after the host stopped; a call then failed in ${r.ms} ms: "${r.text.replace(/\s+/g, " ").slice(0, 420)}"; doctor: "${d.trim()}"; reconnected through a new host ${backAt} ms after the stop; next call ${after.ms} ms`;
});

// ---- 2. a worker that is stopped ----
// The page session that stops it is opened first and closed only at the end: closing a tab would wake the worker
// (tabs.onRemoved), and this is to show the keepalive alarm bringing it back with nothing else happening.
await check("a stopped worker: the keepalive brings it back by itself and the next call succeeds", async () => {
  const before = await worker();
  assert(before, "no service worker target before the stop");
  const { result: { targetId: blank } } = await cdp("Target.createTarget", { url: "about:blank" });
  const { result: { sessionId } } = await cdp("Target.attachToTarget", { targetId: blank, flatten: true });
  await cdp("ServiceWorker.enable", {}, sessionId);
  await delay(3_000); // let the tab events of opening that page pass
  const t0 = performance.now();
  const stopped = await cdp("ServiceWorker.stopAllWorkers", {}, sessionId);
  assert(!stopped.error, JSON.stringify(stopped.error));
  const gone = await until(async () => !doctor().includes("attached: Chrome"), 10_000);
  assert(gone !== null, "the daemon never saw the browser go: " + doctor());
  const whileGone = doctor().trim();
  const noWorker = !(await worker());
  const back = await until(async () => doctor().includes("answers pings"), 90_000);
  assert(back !== null, "it never came back: " + doctor());
  const backAt = Math.round(performance.now() - t0);
  const r = await tool("browser_tabs");
  assert(!r.error, r.text);
  const o = await tool("browser_open_tab", { url: URL_OK });
  assert(!o.error, o.text);
  await delay(500);
  const t = await tool("read_tree");
  assert(!t.error && t.text.includes("Full name"), t.text.slice(0, 300));
  await cdp("Target.detachFromTarget", { sessionId });
  await cdp("Target.closeTarget", { targetId: blank });
  return `the daemon saw it go ${gone} ms after the stop (worker target gone: ${noWorker}); doctor meanwhile: "${whileGone}"; answering again ${backAt} ms after the stop; next calls: tabs ${r.ms} ms, open ${o.ms} ms, read ${t.ms} ms`;
});

const failed = results.filter((r) => !r[1]).length;
say(`\n${results.length - failed} of ${results.length} passed`);
await finish(failed ? 1 : 0);
