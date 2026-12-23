// End-to-end check of the extension in a real Firefox-family browser (Firefox or Zen), isolated from the person's own
// browser: a headless instance with a throwaway profile, the extension installed temporarily over WebDriver BiDi
// (`webExtension.install`, what web-ext does for a temporary add-on), a private daemon and bridge socket, the real native
// host, and local fixture servers on 127.0.0.1. Drives the browser_* tools through `deskhand mcp` and looks at the page
// itself over BiDi.
//
//   cargo build -p deskhand-cli && node extension/test/firefox.mjs [path to the browser binary] [--only <regex>]
//   FIREFOX_BIN=/path/to/firefox node extension/test/firefox.mjs          (DESKHAND_FIREFOX is read too)
//
// Exit 0 all passed, 1 something failed, 77 skipped (no browser, no build, unsupported OS, or no Node WebSocket).
// With DESKHAND_REQUIRE_FIREFOX=1 (CI) a skip is a failure.
//
// Where the native-messaging host manifest goes (see firefox-home.mjs):
//  - by default, into a throwaway HOME inside this test's work directory: the browser, the daemon, the host and
//    `deskhand browser install` all run with HOME (and the XDG directories) pointing there. On Linux Firefox reads its host
//    manifests from $HOME, so nothing outside the work directory is read or written. On macOS CFFIXED_USER_HOME is set as
//    well; if the browser build still reads the real ~/Library/Application Support/Mozilla/NativeMessagingHosts, the
//    extension never connects and the test fails saying so. It never writes there.
//  - with --i-know-real-home, into the person's real Mozilla NativeMessagingHosts directory: installed if missing and
//    removed again at the end, left alone if already there (the behaviour this test had before). Without the flag any plan
//    whose manifest directory resolves inside the real home is refused before anything is written.
// Nothing in the person's own profile is touched either way: the browser here has its own profile and `--no-remote`.
//
// What it covers, and what it marks Chrome-only: see the CHECKS list printed at the end, and docs/manual-tests.md.
import { spawn, spawnSync } from "node:child_process";
import { copyFileSync, statSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync, appendFileSync } from "node:fs";
import http from "node:http";
import net from "node:net";
import { tmpdir, platform } from "node:os";
import { join, dirname, resolve, basename } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { REAL_HOME_FLAG, planHome, assertWritable, realHome, isInside } from "./firefox-home.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const SKIP = 77;
const delay = (ms) => new Promise((r) => setTimeout(r, ms));
const say = (s) => console.log(s);

// ---- arguments ----
const argv = process.argv.slice(2);
const useRealHome = argv.includes(REAL_HOME_FLAG);
const onlyAt = argv.indexOf("--only");
const only = onlyAt >= 0 ? new RegExp(argv[onlyAt + 1] ?? ".", "i") : null;
const positional = argv.filter((a, i) => !a.startsWith("--") && !(onlyAt >= 0 && i === onlyAt + 1));
const skip = (why) => {
  say(`skipped: ${why}`);
  if (process.env.DESKHAND_REQUIRE_FIREFOX === "1") { say("DESKHAND_REQUIRE_FIREFOX=1: a skip is a failure here"); process.exit(1); }
  process.exit(SKIP);
};

const os = platform();
if (os !== "darwin" && os !== "linux") skip(`${os} is not supported (Firefox on Windows reads a registry key, which this test does not write)`);
const onPath = (name) => { const r = spawnSync("sh", ["-c", `command -v ${name}`], { encoding: "utf8" }); return r.status === 0 ? r.stdout.trim() : ""; };
const candidates = [positional[0], process.env.FIREFOX_BIN, process.env.DESKHAND_FIREFOX,
  ...(os === "darwin" ? ["/Applications/Firefox.app/Contents/MacOS/firefox", "/Applications/Zen.app/Contents/MacOS/zen"] : [onPath("firefox")])].filter(Boolean);
// a directory (what some installers report) means the `firefox` binary in it
const asBinary = (p) => { try { return statSync(p).isDirectory() ? join(p, "firefox") : p; } catch { return p; } };
const browserPath = candidates.map(asBinary).find((p) => existsSync(p));
const deskhand = process.env.DESKHAND_BIN || join(root, "target/debug/deskhand");
if (!browserPath) skip("no Firefox-family browser (pass its path, or set FIREFOX_BIN)");
if (!existsSync(deskhand)) skip(`no ${deskhand} (cargo build -p deskhand-cli, or set DESKHAND_BIN)`);
if (typeof WebSocket === "undefined") skip("this Node has no global WebSocket (Node 22 or later)");

// a unix socket path must fit in ~100 bytes, and the throwaway HOME must not be inside the real one: else /tmp
const real = realHome();
const base = tmpdir().length > 40 || isInside(tmpdir(), real) ? "/tmp" : tmpdir();
const work = mkdtempSync(join(base, "dhff-"));
let plan;
try { plan = planHome({ platform: os, work, useRealHome, home: real }); }
catch (e) { say(e.message); rmSync(work, { recursive: true, force: true }); process.exit(1); }

const profile = join(work, "profile");
mkdirSync(profile);
const bridge = join(work, "b.sock");
const sock = join(work, "d.sock");
const extDir = join(work, "ext");
const hostDir = join(work, "host");
const upDir = join(work, "up");
mkdirSync(upDir);
writeFileSync(join(upDir, "resume.txt"), "a résumé\n");
const results = [];
const cleanups = [];
let socket, servers = [], finishing = false;
// every exit goes through here: it stops what this script started and removes what it installed, whatever went wrong
const finish = async (code) => {
  if (finishing) return new Promise(() => {});
  finishing = true;
  for (const c of cleanups.reverse()) { try { c(); } catch {} }
  try { socket?.close(); } catch {}
  for (const s of servers) { try { s.closeAllConnections?.(); s.close(); } catch {} }
  await delay(300);
  try { rmSync(work, { recursive: true, force: true }); } catch {}
  process.exit(code);
};
for (const sig of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(sig, () => { say(`\n${sig}: cleaning up`); finish(130); });
process.on("uncaughtException", (e) => { say("uncaught: " + (e?.stack ?? e)); finish(1); });
process.on("unhandledRejection", (e) => { say("unhandled rejection: " + (e?.stack ?? e)); finish(1); });
setTimeout(() => { say("timed out after 12 minutes"); finish(1); }, 720_000).unref();

// ---- the pages the tests run against, all on 127.0.0.1; `localhost` is a host the policy does not list ----
const fixture = (f) => readFileSync(join(here, f), "utf8");
const LATE = `<!doctype html><title>Late</title><h1>Waiting</h1><div id="area"></div>
<script>setTimeout(() => { const b = document.createElement("button"); b.id = "late"; b.textContent = "Late button"; document.getElementById("area").append(b); }, 1200);</script>`;
const SEARCH = `<!doctype html><title>Search</title><h1>Release notes</h1><h2>Engines</h2><p>The analytical engine ships in spring.</p>
<p>Nothing about it here.</p><h2>Looms</h2><p>The jacquard loom is retired.</p><p><a href="/page">Sign up page</a> and <a href="http://localhost:1/x">elsewhere</a></p>`;
let portA, portB;
const XFRAME = () => `<!doctype html><title>Frames</title><h1>Frames</h1>
<iframe id="third" src="http://127.0.0.1:${portB}/inner" width="300" height="80"></iframe>
<iframe id="forbidden" src="http://localhost:${portA}/other" width="300" height="80"></iframe>`;
const INNER = `<!doctype html><title>Inner</title><label for="coupon">Coupon</label><input id="coupon" type="text" value=""><p>Inside the other origin</p>`;
const serve = (fn) => { const s = http.createServer(fn); servers.push(s); return new Promise((r) => s.listen(0, "127.0.0.1", () => r(s.address().port))); };
portA = await serve((req, res) => {
  const u = req.url.split("?")[0];
  const html = (body) => { res.setHeader("content-type", "text/html; charset=utf-8"); res.end(body); };
  if (u.startsWith("/other")) return html("<title>Other</title><p>the other host</p>");
  if (u === "/late") return html(LATE);
  if (u === "/search") return html(SEARCH);
  if (u === "/xframe") return html(XFRAME());
  if (u === "/shadow") return html(fixture("shadow.html"));
  if (u === "/dropdowns") return html(fixture("dropdowns.html"));
  if (u === "/stable") return html(fixture("stable-ids.html"));
  if (u === "/batch") return html(fixture("batch-fill.html"));
  if (u.startsWith("/captcha/")) {
    const f = basename(u);
    const p = join(here, "fixtures/captcha", f);
    if (/^[\w.-]+\.html$/.test(f) && existsSync(p)) return html(readFileSync(p, "utf8"));
    res.statusCode = 404; return res.end();
  }
  if (u === "/missing.js") { res.statusCode = 404; return res.end(); }
  html(fixture("page.html"));
});
portB = await serve((req, res) => { res.setHeader("content-type", "text/html; charset=utf-8"); res.end(INNER); });
const at = (path) => `http://127.0.0.1:${portA}${path}`;
const URL_OK = at("/page");
const URL_BLOCKED = `http://localhost:${portA}/other`; // same server, a host the policy does not list

// ---- the native-messaging manifest ----
const MANIFEST = "dev.deskhand.engine.json";
const installEnv = { ...plan.env };
const first = plan.manifestDirs[0];
const firstFile = join(first, MANIFEST);
let usedExisting = false; // --i-know-real-home found a manifest already there: its host is not this test's copy
if (plan.real) {
  if (existsSync(firstFile)) {
    usedExisting = true;
    say(`${REAL_HOME_FLAG}: using the existing ${firstFile} (left in place)`);
  } else {
    assertWritable(plan, first, real);
    cleanups.push(() => spawnSync(deskhand, ["browser", "uninstall", "--browser", "firefox", "--dir", first], { env: installEnv }));
    const r = spawnSync(deskhand, ["browser", "install", "--browser", "firefox", "--host-dir", hostDir, "--dir", first], { encoding: "utf8", env: installEnv });
    if (r.status !== 0) { say("cannot install the native host manifest: " + (r.stderr || r.stdout)); await finish(1); }
    say(`${REAL_HOME_FLAG}: installed ${firstFile} (removed again at the end)`);
  }
} else {
  assertWritable(plan, first, real);
  const r = spawnSync(deskhand, ["browser", "install", "--browser", "firefox", "--host-dir", hostDir, "--dir", first], { encoding: "utf8", env: installEnv });
  if (r.status !== 0) { say("cannot install the native host manifest: " + (r.stderr || r.stdout)); await finish(1); }
  // the same file wherever this Firefox may look for it (the XDG layout on Linux): all inside the throwaway HOME
  for (const d of plan.manifestDirs.slice(1)) { assertWritable(plan, d, real); mkdirSync(d, { recursive: true }); copyFileSync(firstFile, join(d, MANIFEST)); }
  say(`native host manifest in a throwaway HOME: ${plan.manifestDirs.join(", ")}`);
}
const hostBin = join(hostDir, "deskhand-browser-host");

// ---- the extension ----
const built = spawnSync("sh", [join(root, "extension/build.sh"), "firefox", extDir], { encoding: "utf8" });
if (built.status !== 0) { say("extension build failed: " + (built.stderr || built.stdout)); await finish(1); }

// ---- daemon (restartable: one check stops it and starts it again) ----
let daemon = null, daemonErr = "";
const startDaemon = async () => {
  daemon = spawn(deskhand, ["daemon", "--socket", sock, "--audit", join(work, "audit.jsonl"), "--browser-bridge", "--bridge", bridge, "--bridge-host", hostBin,
    "--allow", "Firefox", "--allow-sites", "127.0.0.1", "--allow-private-network", "--upload-dirs", upDir], { stdio: ["ignore", "ignore", "pipe"], env: plan.env });
  daemon.stderr.on("data", (d) => { daemonErr += d; });
  for (let i = 0; i < 50 && !existsSync(sock); i++) await delay(100);
};
cleanups.push(() => daemon?.kill("SIGKILL"));
await startDaemon();

// ---- the browser ----
// The background of a Firefox MV3 extension is an event page: Firefox suspends it after this many idle milliseconds (30000 by
// default). It is short here on purpose, so that a test run meets the suspension a person's browser meets after half a minute.
const IDLE_MS = Number(process.env.DESKHAND_FIREFOX_IDLE_MS ?? 5000);
writeFileSync(join(profile, "user.js"), [
  'user_pref("extensions.autoDisableScopes", 0);',
  'user_pref("browser.shell.checkDefaultBrowser", false);',
  'user_pref("datareporting.policy.dataSubmissionEnabled", false);',
  'user_pref("app.update.auto", false);',
  'user_pref("app.update.enabled", false);',
  'user_pref("browser.startup.homepage_override.mstone", "ignore");',
  'user_pref("toolkit.telemetry.reportingpolicy.firstRun", false);',
  `user_pref("extensions.background.idle.timeout", ${IDLE_MS});`,
].join("\n"));
// a free port, asked of the OS, so this can never reach another browser's debugging port
const bport = await new Promise((r) => { const s = net.createServer(); s.listen(0, "127.0.0.1", () => { const p = s.address().port; s.close(() => r(p)); }); });
const browser = spawn(browserPath, ["--headless", "--no-remote", "--profile", profile, "--remote-debugging-port", String(bport)], {
  env: { ...plan.env, MOZ_HEADLESS: "1", DESKHAND_BRIDGE: bridge },
  stdio: "ignore", detached: true,
});
cleanups.push(() => { try { process.kill(-browser.pid, "SIGKILL"); } catch {} });
for (let i = 0; i < 150 && !socket && browser.exitCode === null; i++) {
  await delay(200);
  socket = await new Promise((r) => { const s = new WebSocket(`ws://127.0.0.1:${bport}/session`); s.onopen = () => r(s); s.onerror = () => r(null); });
}
if (!socket) { say("the browser's BiDi endpoint did not come up"); await finish(1); }
const replies = new Map(); let bid = 0;
socket.onmessage = (e) => { const m = JSON.parse(e.data); replies.get(m.id)?.(m); };
const bidi = (method, params = {}) => new Promise((r) => { const id = ++bid; replies.set(id, r); socket.send(JSON.stringify({ id, method, params })); setTimeout(() => r({ error: "timeout", message: `${method} timed out` }), 30_000); });
const session = await bidi("session.new", { capabilities: {} });
if (session.error) { say("the browser refused a BiDi session: " + JSON.stringify(session)); await finish(1); }
const installed = await bidi("webExtension.install", { extensionData: { type: "path", path: extDir } });
if (installed.error) { say("extension install failed: " + JSON.stringify(installed)); await finish(1); }

const version = spawnSync(browserPath, ["--version"], { encoding: "utf8", env: plan.env }).stdout.trim();
say(`browser: ${version} (${browserPath}); event page idle timeout ${IDLE_MS} ms`);

// ---- MCP over stdio, through the daemon (a new client can be started: one check ends the session) ----
function startMcp() {
  const p = spawn(deskhand, ["mcp", "--socket", sock], { stdio: ["pipe", "pipe", "pipe"], env: plan.env });
  cleanups.push(() => p.kill("SIGKILL"));
  const waiting = new Map(); let mid = 0;
  createInterface({ input: p.stdout }).on("line", (l) => { try { const m = JSON.parse(l); waiting.get(m.id)?.(m); } catch {} });
  const rpc = (method, params = {}) => new Promise((r) => { const id = ++mid; waiting.set(id, r); p.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n"); setTimeout(() => r({ error: { message: `${method} timed out` } }), 60_000); });
  const ready = rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "ff-e2e", version: "0" } })
    .then(() => p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n"));
  const tool = async (name, args = {}) => {
    await ready;
    const t0 = performance.now();
    const r = await rpc("tools/call", { name, arguments: { app: "Firefox", ...args } });
    const content = r.result?.content ?? [];
    const text = content.filter((c) => c.type === "text").map((c) => c.text).join("\n") || JSON.stringify(r);
    return { text, error: r.result?.isError === true || !!r.error, content, ms: Math.round(performance.now() - t0) };
  };
  return { proc: p, tool, end: () => p.stdin.end() };
}
let mcp = startMcp();
const tool = (...a) => mcp.tool(...a);
const doctor = () => spawnSync(deskhand, ["doctor", "--socket", sock], { encoding: "utf8", env: plan.env }).stdout.split("\n").find((l) => l.includes("browser bridge")) ?? "";

// the extension connects to the host, which connects to the daemon: wait for the browser to appear
let up = false;
for (let i = 0; i < 100 && !up; i++) { up = !(await tool("browser_tabs")).error; if (!up) await delay(300); }
if (!up) {
  say("the extension never connected to the daemon.\ndaemon said: " + daemonErr.slice(-600));
  if (os === "darwin" && !plan.real) say(`On macOS this browser may read host manifests from the real ~/Library/Application Support/Mozilla/NativeMessagingHosts whatever HOME says. Rerun with ${REAL_HOME_FLAG} to install it there for the run (see docs/manual-tests.md).`);
  await finish(1);
}

// ---- helpers over BiDi: look at the real page ----
const flat = (cs) => cs.flatMap((c) => [c, ...flat(c.children ?? [])]);
const contexts = async () => (await bidi("browsingContext.getTree", {})).result?.contexts ?? [];
const evalIn = async (ctx, expression) => {
  const r = await bidi("script.evaluate", { expression, target: { context: ctx }, awaitPromise: true, resultOwnership: "none" });
  if (r.error || r.result?.type === "exception") throw new Error(JSON.stringify(r.result?.exceptionDetails?.text ?? r.error ?? r));
  const v = r.result.result;
  return v.type === "string" || v.type === "number" || v.type === "boolean" ? v.value : v.type === "null" || v.type === "undefined" ? null : JSON.stringify(v);
};
const ctxAt = async (url) => (await contexts()).find((c) => c.url.startsWith(url))?.context;
const pageContext = () => ctxAt(URL_OK);
const until = async (ok, ms) => { const t0 = performance.now(); while (performance.now() - t0 < ms) { try { if (await ok()) return Math.round(performance.now() - t0); } catch {} await delay(150); } return null; };
// go to `path` in the agent's tab and wait until the page has loaded
const goTo = async (path, extra = {}) => {
  const r = await tool("browser_navigate", { url: at(path), ...extra });
  if (r.error) throw new Error(`navigate ${path}: ${r.text}`);
  const t = await until(async () => { const c = await ctxAt(at(path)); return c && (await evalIn(c, "document.readyState")) === "complete"; }, 10_000);
  if (t === null) throw new Error(`the page ${path} never finished loading`);
  return { r, ctx: await ctxAt(at(path)) };
};

const CHROME_ONLY = "Chrome-only";
async function check(name, fn, opts = {}) {
  if (only && !only.test(name)) return;
  const tag = opts.chromeOnly ? ` [${CHROME_ONLY} on Firefox: ${opts.chromeOnly}]` : "";
  try { const note = await fn(); results.push({ name, ok: true, note: note ?? "", chromeOnly: opts.chromeOnly }); say(`PASS ${name}${tag}${note ? ` (${note})` : ""}`); }
  catch (e) { results.push({ name, ok: false, note: e.message, chromeOnly: opts.chromeOnly }); say(`FAIL ${name}${tag}: ${e.message}`); }
}
const assert = (c, m) => { if (!c) throw new Error(m); };
const firstLine = (t, n = 100) => t.split("\n")[0].slice(0, n);
// the id of the control labelled `label`: a label's own text (StaticText) is listed first and is not the control
const idIn = (text, pattern) => {
  const line = text.split("\n").find((l) => (typeof pattern === "string" ? l.includes(pattern) : pattern.test(l)) && !l.includes("StaticText"));
  return line && (/\b(e\d+)\b/.exec(line)?.[1] || /\[([\d.]+)\]/.exec(line)?.[1]);
};
// a field's id in browser_form_snapshot's list (`eN kind "Label" ...`)
const fieldId = (list, label) => list.split("\n").find((l) => l.includes(`"${label}"`))?.trim().split(" ")[0];

// The host the browser started must be this test's own copy: that proves the browser read the manifest this test wrote. (A browser
// that ignored the throwaway HOME and found an older manifest in the real home would start another host and could still connect.)
const hostPids = () => spawnSync("pgrep", ["-f", hostBin], { encoding: "utf8" }).stdout.split("\n").filter(Boolean).map(Number).filter((p) => p !== daemon?.pid);
await check("the browser started this test's own native host (it read the manifest this test wrote)", async () => {
  if (usedExisting) return `skipped: ${REAL_HOME_FLAG} with an existing manifest, whose host is not this test's copy`;
  const t = await until(async () => hostPids().length > 0, 5000);
  assert(t !== null, `no process runs ${hostBin}: the browser started another host, so it did not read the manifest in ${plan.manifestDirs[0]}` +
    (os === "darwin" && !plan.real ? ` (on macOS it may read the real ~/Library/Application Support/Mozilla/NativeMessagingHosts; see ${REAL_HOME_FLAG})` : ""));
  return plan.manifestDirs[0];
});

// =====================================================================================================================
// 1. tabs
let tab;
await check("browser_open_tab opens an allowed page", async () => {
  const r = await tool("browser_open_tab", { url: URL_OK });
  assert(!r.error, r.text);
  tab = Number(/tab[_ =:]*(\d+)/i.exec(r.text)?.[1]);
  assert(Number.isInteger(tab), "no tab number in: " + r.text.slice(0, 160));
  assert(await until(async () => !!(await pageContext()), 6000) !== null, "the page never loaded in the browser");
  return firstLine(r.text);
});

await check("browser_tabs lists the agent's tab as its own", async () => {
  const r = await tool("browser_tabs");
  assert(!r.error, r.text);
  const line = r.text.split("\n").find((l) => l.includes(String(tab)) && l.includes("/page"));
  assert(line, "the agent's tab is not listed:\n" + r.text.slice(0, 500));
  assert(/\[yours: you opened it\]/.test(line), "the tab is not marked as the agent's: " + line);
  return line.trim().slice(0, 120);
});

// 2. read
let state = "";
await check("read_tree lists the form; the password value and hidden elements are not sent", async () => {
  await delay(300);
  const r = await tool("read_tree", {});
  assert(!r.error, r.text);
  state = r.text;
  assert(state.includes("Full name"), "no Full name field in:\n" + state.slice(0, 600));
  assert(!state.includes("hunter2-secret"), "a password value was sent");
  assert(!state.includes("Secret admin") && !state.includes("Invisible") && !state.includes("Aria hidden"), "a hidden element was listed");
  return `${state.split("\n").length} lines`;
});

await check("browser_read gives the text, a query (text search) and the links", async () => {
  await goTo("/search");
  const all = await tool("browser_read", {});
  assert(!all.error, all.text);
  assert(/# Release notes/.test(all.text) && all.text.includes("analytical engine ships"), "the page text is not there:\n" + all.text.slice(0, 400));
  const q = await tool("browser_read", { query: "jacquard" });
  assert(!q.error, q.text);
  assert(q.text.includes("jacquard loom") && !q.text.includes("analytical engine"), "the query did not keep only the matching part:\n" + q.text.slice(0, 400));
  assert(q.text.includes("Looms"), "the heading above the match is missing:\n" + q.text.slice(0, 400));
  const l = await tool("browser_read", { include_links: true });
  assert(!l.error && l.text.includes(`127.0.0.1:${portA}/page`), "the allowed link is missing:\n" + l.text.slice(-400));
  assert(!l.text.includes("localhost:1/x"), "a forbidden site's address was shown:\n" + l.text.slice(-400));
  return `query answer ${q.text.length} chars`;
});

// 3. form snapshot, fill, select
await check("browser_form_snapshot lists fields; secret values are withheld; the file input is marked", async () => {
  await goTo("/page");
  const r = await tool("browser_form_snapshot");
  assert(!r.error, r.text);
  assert(r.text.includes('"Full name"') && r.text.includes('"Plan"'), "fields missing:\n" + r.text.slice(0, 500));
  assert(!r.text.includes("hunter2-secret") && !r.text.includes("424242") && !r.text.includes("4111111111111111"), "a secret value was shown");
  assert(r.text.includes("HIDDENTOKEN") === false, "a hidden input was listed");
  const resume = r.text.split("\n").find((l) => l.includes('"Resume"'));
  assert(resume && /file/i.test(resume), "the file input is not listed as a file: " + resume);
  state = (await tool("read_tree", {})).text;
  return `${r.text.split("\n").length} lines`;
});

await check("browser_fill writes a text field and the page holds it", async () => {
  const id = idIn(state, "Full name"); assert(id, "no id for Full name");
  const r = await tool("browser_fill", { id, text: "Ada Lovelace" });
  assert(!r.error, r.text);
  assert((await evalIn(await pageContext(), "document.getElementById('name').value")) === "Ada Lovelace", "the page's value is not what was filled");
  return firstLine(r.text, 80);
});

await check("browser_select_option, a checkbox and a contenteditable", async () => {
  state = (await tool("read_tree", {})).text;
  const ctx = await pageContext();
  let r = await tool("browser_select_option", { id: idIn(state, "Plan"), option: "Free" });
  assert(!r.error, r.text);
  assert((await evalIn(ctx, "document.getElementById('plan').value")) === "Free", "select");
  r = await tool("browser_fill", { id: idIn(state, "I agree"), text: "true" });
  assert(!r.error, r.text);
  assert((await evalIn(ctx, "document.getElementById('agree').checked")) === true, "checkbox");
  r = await tool("browser_fill", { id: idIn(state, "Notes\""), text: "hello rich" });
  assert(!r.error, r.text);
  assert((await evalIn(ctx, "document.getElementById('rich').textContent")) === "hello rich", "contenteditable");
});

await check("a password field cannot be filled", async () => {
  const pwId = idIn(state, '"Password"'); assert(pwId, "no id for the password field");
  const r = await tool("browser_fill", { id: pwId, text: "x" });
  assert(r.error, "a password field accepted text: " + r.text);
  assert((await evalIn(await pageContext(), "document.getElementById('pw').value")) === "hunter2-secret", "the password field changed");
  return firstLine(r.text, 80);
});

await check("press (click) runs the page's handler", async () => {
  const before = Number(await evalIn(await pageContext(), "window.log.length"));
  const r = await tool("press", { id: idIn(state, "Create account") });
  assert(!r.error, r.text);
  const after = Number(await evalIn(await pageContext(), "window.log.length"));
  assert(after === before + 1, `window.log went ${before} -> ${after}`);
});

// 4. hover, keys
await check("browser_hover and browser_press_key reach the page as (synthetic) events", async () => {
  state = (await tool("read_tree", {})).text;
  const ctx = await pageContext();
  await evalIn(ctx, "window.__seen=[];for (const t of ['mouseover','mouseenter','pointerover']) document.getElementById('hov').addEventListener(t,e=>window.__seen.push(t+':'+e.isTrusted));document.getElementById('keys').addEventListener('keydown',e=>window.__seen.push('key:'+e.key+':'+e.isTrusted));0");
  let r = await tool("browser_hover", { id: idIn(state, "Hover target") });
  assert(!r.error, r.text);
  r = await tool("browser_press_key", { key: "Enter", id: idIn(state, "Key sink") });
  assert(!r.error, r.text);
  const seen = await evalIn(ctx, "JSON.stringify(window.__seen)");
  assert(seen.includes("mouseover"), "no hover event: " + seen);
  assert(seen.includes("key:Enter"), "no key event: " + seen);
  return seen;
});

// 5. batch fill (R6.9)
await check("browser_fill with entries: one batch, the two fields the page resets are reported", async () => {
  const { ctx } = await goTo("/batch");
  const list = (await tool("browser_form_snapshot")).text;
  const want = [["First name", "Ada"], ["Last name", "Lovelace"], ["Email", "ada@example.test"], ["Cover letter", "Dear team,\nI write programs."],
    ["Short bio", "Mathematician."], ["I accept the terms", true], ["Languages", ["English", "Rust"]], ["Promo code", "SPRING"], ["Shipping", "Express"]];
  const entries = want.map(([label, value]) => ({ id: fieldId(list, label), value }));
  assert(entries.every((e) => /^e\d+$/.test(e.id ?? "")), "not every field is in the list:\n" + list);
  const r = await tool("browser_fill", { entries });
  const lines = r.text.split("\n");
  assert(lines[0].startsWith("7 of 9 committed"), r.text);
  assert(lines.some((l) => l.includes('"Promo code"')) && lines.some((l) => l.includes('"Shipping"')), r.text);
  const s = JSON.parse(await evalIn(ctx, `JSON.stringify({ first: first.value, last: last.value, email: email.value, letter: letter.value, bio: bio.textContent, terms: terms.checked,
    langs: [...langs.selectedOptions].map((o) => o.value), promo: promo.value, ship: ship.value, submitted: window.submitted })`));
  assert(s.first === "Ada" && s.last === "Lovelace" && s.email === "ada@example.test" && s.letter.startsWith("Dear team") && s.bio === "Mathematician." && s.terms === true, JSON.stringify(s));
  assert(JSON.stringify(s.langs) === '["English","Rust"]' && s.promo === "" && s.ship === "Standard" && s.submitted === false, JSON.stringify(s));
  return firstLine(r.text);
});

// 6. custom select (R6.7)
await check("browser_select_option on dropdowns the page built (list behind a button, react-select-like portal, typeahead)", async () => {
  const { ctx } = await goTo("/dropdowns");
  const pick = async (pattern, option) => {
    const id = idIn((await tool("read_tree")).text, pattern);
    assert(id, `no id for ${pattern}`);
    const r = await tool("browser_select_option", { id, option });
    assert(!r.error, `${pattern}: ${r.text}`);
    return r;
  };
  await pick(/Button "Choose a state"/, "Colorado");
  assert((await evalIn(ctx, `document.getElementById("state-btn").textContent`)) === "Colorado", "the list behind a button");
  await pick(/PopUpButton "Location"/, "calif");
  assert((await evalIn(ctx, `document.querySelector("#loc .rs__single-value")?.textContent`)) === "California", "the react-select-like combobox");
  await pick(/PopUpButton "City"/, "Boulder");
  assert((await evalIn(ctx, `document.getElementById("city").value`)) === "Boulder", "the typeahead");
  const amb = await tool("browser_select_option", { id: idIn((await tool("read_tree")).text, /Button "Campus"/), option: "springfield" });
  assert(amb.error && /fits 2 options/.test(amb.text), "an ambiguous label was not refused: " + amb.text);
  assert((await evalIn(ctx, "window.__submitted ?? 0")) === 0, "the form was submitted");
});

// 7. wait_for_selector (R6.3)
await check("wait_for_selector waits for an element that appears later, and says when one never does", async () => {
  const r = await tool("browser_navigate", { url: at("/late"), wait_for_selector: "#late", wait_timeout_ms: 6000 });
  assert(!r.error, r.text);
  const ctx = await ctxAt(at("/late"));
  assert((await evalIn(ctx, "!!document.getElementById('late')")) === true, "the late button is not in the page");
  const miss = await tool("browser_form_snapshot", { wait_for_selector: "#never-there", wait_timeout_ms: 800 });
  assert(/readiness: TIMEOUT/.test(miss.text) && /never-there/.test(miss.text), "the timeout is not said: " + miss.text.slice(0, 300));
  return `${firstLine(r.text, 70)} / ${firstLine(miss.text, 90)}`;
});

// 8. navigate and the site policy
await check("browser_navigate inside an allowed host, then to a refused one", async () => {
  const ok = await tool("browser_navigate", { url: at("/other"), tab });
  assert(!ok.error, ok.text);
  assert(await until(async () => (await contexts()).some((c) => c.url.includes("/other")), 6000) !== null, "the tab never went to /other");
  const bad = await tool("browser_navigate", { url: URL_BLOCKED, tab });
  assert(bad.error && /policy/.test(bad.text), "a refused host was navigated to: " + bad.text.slice(0, 120));
  await goTo("/page");
});

await check("a tab on a host the policy does not list is refused", async () => {
  const r = await tool("browser_open_tab", { url: URL_BLOCKED });
  assert(r.error && /policy/i.test(r.text), "it was not refused by the site policy: " + r.text.slice(0, 160));
  await delay(500);
  const loaded = flat(await contexts()).find((c) => c.url.includes("localhost"));
  assert(!loaded, "the refused host was loaded in the browser: " + loaded?.url);
  return firstLine(r.text, 90);
});

await check("browser_screenshot of the agent's tab", async () => {
  const r = await tool("browser_screenshot", { max_side: 600 });
  const img = r.content.find((c) => c.type === "image");
  assert(!r.error && img, "no picture: " + r.text.slice(0, 200));
  const bytes = Buffer.from(img.data, "base64");
  assert(bytes.subarray(1, 4).toString() === "PNG" || bytes[0] === 0xff, "not a PNG or JPEG");
  return `${bytes.length} bytes`;
});

// 9. what needs chrome.debugger: Firefox has no such API, so these must say "unsupported", never hang or ask for a switch
const NO_DEBUGGER = "needs chrome.debugger, which Firefox does not have";
await check("browser_upload_file is refused as unsupported", async () => {
  state = (await tool("read_tree", {})).text;
  const id = idIn(state, '"Resume"'); assert(id, "no id for the file input");
  const r = await tool("browser_upload_file", { id, paths: [join(upDir, "resume.txt")] });
  assert(r.error && /unsupported/i.test(r.text), "not refused as unsupported: " + r.text.slice(0, 200));
  assert((await evalIn(await pageContext(), "document.getElementById('file').files.length")) === 0, "a file was set");
  return firstLine(r.text, 90);
}, { chromeOnly: NO_DEBUGGER });

await check("browser_dialog says there is no debugger; browser_handle_dialog is refused as unsupported", async () => {
  const d = await tool("browser_dialog");
  assert(!d.error && /debugger/i.test(d.text) && /(Firefox|this browser has none)/i.test(d.text), d.text);
  const h = await tool("browser_handle_dialog", { dialog: "d1", accept: false });
  assert(h.error && /unsupported/i.test(h.text), "not refused as unsupported: " + h.text.slice(0, 200));
  return `${firstLine(d.text, 80)} / ${firstLine(h.text, 60)}`;
}, { chromeOnly: NO_DEBUGGER });

await check("browser_page_errors is refused as unsupported", async () => {
  const r = await tool("browser_page_errors");
  assert(r.error && /unsupported/i.test(r.text), "not refused as unsupported: " + r.text.slice(0, 200));
  return firstLine(r.text, 90);
}, { chromeOnly: NO_DEBUGGER });

await check("real keys are not claimed: browser_press_key stays synthetic (isTrusted false)", async () => {
  const ctx = await pageContext();
  state = (await tool("read_tree", {})).text;
  await evalIn(ctx, "window.__trusted=[];document.getElementById('keys').addEventListener('keydown',e=>window.__trusted.push(e.isTrusted));0");
  const r = await tool("browser_press_key", { key: "Tab", id: idIn(state, "Key sink") });
  assert(!r.error, r.text);
  const seen = await evalIn(ctx, "JSON.stringify(window.__trusted)");
  assert(seen === "[false]", "expected one synthetic keydown: " + seen);
  return seen;
}, { chromeOnly: "trusted keys need chrome.debugger" });

// 10. shadow DOM (R6.2)
await check("open shadow roots are read and filled; a closed root is not entered", async () => {
  const { ctx } = await goTo("/shadow");
  const t = (await tool("read_tree")).text;
  assert(t.includes("User name") && t.includes("Card number"), "controls in open roots are missing:\n" + t.slice(0, 800));
  assert(!t.includes("Closed Shadow Only"), "a closed root was entered");
  const r = await tool("browser_fill", { id: idIn(t, /TextField "User name"/), text: "ada" });
  assert(!r.error, r.text);
  assert((await evalIn(ctx, `document.getElementById("signin").shadowRoot.getElementById("who").value`)) === "ada", "the field in the open root does not hold it");
  const txt = (await tool("browser_read")).text;
  assert(txt.includes("Words only in the shadow"), "the text of an open root is missing");
  const pw = await tool("browser_fill", { id: idIn(t, /"Account password"/), text: "x" });
  assert(pw.error, "a password in an open root accepted text");
});

// 11. frames: same-origin, another allowed origin (another port of 127.0.0.1), and a forbidden host
await check("browser_frames: a frame of another allowed origin is entered and filled; a forbidden one is listed, not entered", async () => {
  await goTo("/xframe");
  await delay(800);
  const f = await tool("browser_frames");
  assert(!f.error, f.text);
  assert(f.text.includes(`127.0.0.1:${portB}`), "the allowed frame is not listed:\n" + f.text);
  assert(!f.text.includes(`localhost:${portA}`), "a forbidden frame's address was shown:\n" + f.text);
  const form = await tool("browser_form_snapshot");
  const coupon = form.text.split("\n").find((l) => l.includes('"Coupon"'));
  assert(coupon && /third-party/i.test(coupon), "the frame's field is not listed as third-party:\n" + form.text);
  const r = await tool("browser_fill", { id: coupon.trim().split(" ")[0], text: "SAVE5" });
  assert(!r.error, r.text);
  const inner = flat(await contexts()).find((c) => c.url.startsWith(`http://127.0.0.1:${portB}/inner`));
  assert(inner, "no browsing context for the frame");
  assert((await evalIn(inner.context, "document.getElementById('coupon').value")) === "SAVE5", "the frame's field does not hold it");
  return f.text.split("\n").slice(0, 3).join(" | ").slice(0, 200);
});

// 12. CAPTCHA and bot-wall detection (R6.8)
await check("a reCAPTCHA is reported as a challenge; prose about CAPTCHAs is not", async () => {
  await goTo("/captcha/recaptcha-v2.html");
  const f = await tool("browser_form_snapshot");
  assert(/challenges: 1 detected/.test(f.text) && /recaptcha/i.test(f.text), "no challenge reported:\n" + f.text.slice(0, 600));
  await goTo("/captcha/negative-prose.html");
  const n = await tool("browser_form_snapshot");
  assert(!/challenges:/.test(n.text), "prose was taken for a challenge:\n" + n.text.slice(0, 600));
  const t = await tool("browser_read");
  assert(!/challenges:/.test(t.text), "prose was taken for a challenge in the text");
  return f.text.split("\n").find((l) => /recaptcha/i.test(l))?.trim().slice(0, 120);
});

// 13. stable ids across re-renders (R6.10)
await check("ids held from one read follow their controls across a re-render; a gone one is refused as stale", async () => {
  const { ctx } = await goTo("/stable");
  const refOf = (tree, role, label) => tree.split("\n").map((l) => l.match(/^\s*(e\d+)\s+(\S+)\s+"([^"]*)"/)).find((m) => m && m[2] === role && m[3] === label)?.[1];
  const ps = async () => JSON.parse(await evalIn(ctx, `JSON.stringify({ step: state.step, renders: window.renders, values: Object.fromEntries([...document.querySelectorAll("#wiz input")].map((i) => [i.dataset.k, i.value])), saved: state.v })`));
  const t = (await tool("read_tree")).text;
  const held = Object.fromEntries([["TextField", "Full name"], ["TextField", "Email"], ["TextField", "Phone"], ["Button", "Attach résumé"], ["Button", "Next"]].map(([r, l]) => [l, refOf(t, r, l)]));
  assert(Object.values(held).every(Boolean), "the read does not name the five controls:\n" + t.slice(0, 1200));
  assert(!(await tool("set_value", { id: held["Full name"], text: "Ada Lovelace" })).error, "Full name");
  assert(!(await tool("set_value", { id: held["Email"], text: "ada@example.test" })).error, "Email");
  const before = (await ps()).renders;
  assert(!(await tool("press", { id: held["Attach résumé"] })).error && (await ps()).renders === before + 1, "the form did not re-render");
  const r = await tool("set_value", { id: held["Phone"], text: "555 0100" });
  const s = await ps();
  assert(!r.error && s.values.phone === "555 0100" && /healed from/.test(r.text), `Phone by the held id: ${r.text}\n${JSON.stringify(s)}`);
  assert(!(await tool("press", { id: held["Next"] })).error && (await ps()).step === 2, "Next by the held id");
  const stale = await tool("set_value", { id: held["Email"], text: "ada@elsewhere.test" });
  const s2 = await ps();
  assert(stale.error && /is stale/.test(stale.text), "the gone Email id was not refused as stale: " + stale.text);
  assert(Object.values(s2.values).every((v) => v === ""), "a field of step 2 took the value: " + JSON.stringify(s2));
  return firstLine(r.text, 100);
});

// 14. close tabs
await check("browser_close_tab closes a tab the agent opened", async () => {
  const opened = await tool("browser_open_tab", { url: at("/other") });
  assert(!opened.error, opened.text);
  const n = Number(/tab (\d+)/.exec(opened.text)?.[1]);
  const before = (await contexts()).length;
  const r = await tool("browser_close_tab", { tab: n });
  assert(!r.error, r.text);
  assert(await until(async () => (await contexts()).length < before, 6000) !== null, "the tab is still open");
});

// 15. health check (R6.6): a link that goes quiet, and an event page that is suspended while the daemon is away
await check("a link that goes quiet: calls fail at once saying it is reconnecting, then the watchdog reconnects", async () => {
  const ok0 = await until(async () => doctor().includes("answers pings"), 20_000);
  assert(ok0 !== null, "doctor never said it answers pings: " + doctor());
  const pids = hostPids();
  assert(pids.length === 1, "expected one host process, found " + JSON.stringify(pids));
  cleanups.push(() => { try { process.kill(pids[0], "SIGKILL"); } catch {} });
  const t0 = performance.now();
  process.kill(pids[0], "SIGSTOP");
  const silentAt = await until(async () => doctor().includes("not answering pings"), 30_000);
  assert(silentAt !== null, "never judged silent: " + doctor());
  const r = await tool("browser_tabs");
  assert(r.error && /reconnect/i.test(r.text), "a call over a quiet link did not fail saying it reconnects:\n" + r.text);
  const back = await until(async () => doctor().includes("answers pings") && !hostPids().every((p) => p === pids[0]), 60_000);
  assert(back !== null, "the extension never reconnected: " + doctor());
  try { process.kill(pids[0], "SIGKILL"); } catch {}
  const after = await tool("browser_tabs");
  assert(!after.error, after.text);
  return `silent after ${silentAt} ms, reconnected ${Math.round(performance.now() - t0)} ms after the stop`;
});

await check("the extension closes a tab it opened when the session ends", async () => {
  // the reconnect above was a new connection: the extension closed the tabs it had opened, so this opens one of its own
  const o = await tool("browser_open_tab", { url: URL_OK });
  assert(!o.error, o.text);
  assert(await until(async () => !!(await pageContext()), 6000) !== null, "the tab is not open before");
  mcp.end();
  assert(await until(async () => !(await pageContext()), 10_000) !== null, "the agent's tab is still open after the session ended");
});

await check("the daemon goes away for longer than the event page's idle timeout and comes back: the extension reconnects by itself", async () => {
  const away = Math.max(IDLE_MS * 3, 15_000);
  daemon.kill("SIGKILL");
  await until(async () => daemon.exitCode !== null || daemon.signalCode !== null, 5000);
  await delay(away); // the event page has nothing to do: Firefox suspends it
  await startDaemon();
  const t0 = performance.now();
  const back = await until(async () => doctor().includes("answers pings"), 100_000);
  assert(back !== null, `the extension did not come back within 100 s of the daemon's restart (away ${away} ms): ${doctor()}`);
  mcp = startMcp();
  const r = await tool("browser_tabs");
  assert(!r.error, r.text);
  return `daemon away ${away} ms; attached again ${Math.round(performance.now() - t0)} ms after it restarted`;
});

// =====================================================================================================================
const failed = results.filter((r) => !r.ok);
const chromeOnly = results.filter((r) => r.chromeOnly);
say(`\n${results.length - failed.length}/${results.length} passed on ${version} (${chromeOnly.length} of them confirm a ${CHROME_ONLY} feature is refused cleanly)`);
if (failed.length) say("failed: " + failed.map((f) => f.name).join("; "));
if (process.env.GITHUB_STEP_SUMMARY) {
  const esc = (s) => String(s).replace(/\|/g, "\\|").replace(/\n/g, " ").slice(0, 220);
  appendFileSync(process.env.GITHUB_STEP_SUMMARY, [`### Extension in ${version}`, "", "| check | result | note |", "| --- | --- | --- |",
    ...results.map((r) => `| ${esc(r.name)} | ${r.ok ? (r.chromeOnly ? `pass (${CHROME_ONLY}: ${esc(r.chromeOnly)})` : "pass") : "**FAIL**"} | ${esc(r.note)} |`), ""].join("\n") + "\n");
}
await finish(failed.length ? 1 : 0);
