// Live check of browser_fill with `entries` (R6.9) in a real headless Chrome for Testing, isolated from the person's own browser:
// a throwaway --user-data-dir (the native-messaging manifest goes into that profile, never into a real browser's directory), the
// unpacked extension, a private daemon and bridge socket, and a fixture form served from 127.0.0.1. Drives the tools through
// `deskhand mcp` and checks the page itself over the DevTools protocol.
//
// It fills a sixteen-field form twice, once as one batch and once a field per call, and prints the calls and bytes each took.
// Two fields of the form reject what is written (the page's script resets them): the batch must report exactly those two.
//
//   cargo build && node extension/test/batch-fill.mjs
//   DESKHAND_CHROME=/path/to/Google\ Chrome\ for\ Testing node extension/test/batch-fill.mjs
//
// Exit 0 passed, 1 failed, 77 skipped (not macOS, no Chrome for Testing, no built deskhand, or no Node WebSocket).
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

const chrome = findChrome();
const deskhand = process.env.DESKHAND_BIN || join(root, "target/debug/deskhand");
if (platform() !== "darwin" || !chrome || !existsSync(deskhand) || typeof WebSocket === "undefined") {
  console.log("skipped: needs macOS, Node with a global WebSocket, a built target/debug/deskhand and Chrome for Testing (set DESKHAND_CHROME)");
  process.exit(SKIP);
}

// a unix socket path must fit in ~100 bytes: a long TMPDIR would break the bridge, so fall back to /tmp
const work = mkdtempSync(join(tmpdir().length > 40 ? "/tmp" : tmpdir(), "dhbf-"));
const profile = join(work, "profile");
mkdirSync(profile);
const bridge = join(work, "b.sock");
const sock = join(work, "d.sock");
const extDir = join(work, "ext");
const cleanups = [];
let server, cdpSocket, finishing = false;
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

// ---- the fixture ----
const page = readFileSync(join(here, "batch-fill.html"), "utf8");
const extra = readFileSync(join(here, "batch-fill-extra.html"), "utf8");
server = http.createServer((req, res) => { res.setHeader("content-type", "text/html; charset=utf-8"); res.end(req.url.startsWith("/extra") ? extra : page); });
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const URL_FORM = `http://127.0.0.1:${server.address().port}/apply`;
const URL_EXTRA = `http://127.0.0.1:${server.address().port}/extra`;

// ---- extension, native host manifest (into the throwaway profile only), daemon ----
const built = spawnSync("sh", [join(root, "extension/build.sh"), "chrome", extDir], { encoding: "utf8" });
if (built.status !== 0) { console.log("extension build failed:", built.stderr || built.stdout); await finish(1); }
const inst = spawnSync(deskhand, ["browser", "install", "--browser", "chrome", "--dir", join(profile, "NativeMessagingHosts"), "--host-dir", join(work, "host")], { encoding: "utf8" });
if (inst.status !== 0) { console.log("cannot write the native host manifest:", inst.stderr || inst.stdout); await finish(1); }
const daemon = spawn(deskhand, ["daemon", "--socket", sock, "--audit", join(work, "audit.jsonl"), "--browser-bridge", "--bridge", bridge, "--bridge-host", join(work, "host", "deskhand-browser-host"), "--allow", "Chrome", "--allow-sites", "127.0.0.1", "--allow-private-network"], { stdio: ["ignore", "ignore", "pipe"] });
let daemonErr = "";
daemon.stderr.on("data", (d) => { daemonErr += d; });
cleanups.push(() => daemon.kill("SIGKILL"));
for (let i = 0; i < 50 && !existsSync(sock); i++) await delay(100);

// ---- the browser: headless, its own profile, nothing of the person's ----
const browser = spawn(chrome, [
  "--headless=new", `--user-data-dir=${profile}`, `--load-extension=${extDir}`, `--disable-extensions-except=${extDir}`,
  "--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--disable-sync", "--use-mock-keychain", "about:blank",
], { env: { ...process.env, DESKHAND_BRIDGE: bridge }, stdio: "ignore", detached: true });
cleanups.push(() => { try { process.kill(-browser.pid, "SIGKILL"); } catch {} });
const version = spawnSync(chrome, ["--version"], { encoding: "utf8" }).stdout.trim();

// ---- DevTools, to look at the real page ----
const portFile = join(profile, "DevToolsActivePort");
for (let i = 0; i < 100 && !existsSync(portFile); i++) await delay(100);
if (!existsSync(portFile)) { console.log("the browser did not start"); await finish(1); }
const [port, path] = readFileSync(portFile, "utf8").trim().split("\n");
cdpSocket = new WebSocket(`ws://127.0.0.1:${port}${path}`);
await new Promise((r, j) => { cdpSocket.onopen = r; cdpSocket.onerror = j; });
let cid = 0; const cdpWait = new Map();
cdpSocket.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && cdpWait.has(d.id)) { cdpWait.get(d.id)(d); cdpWait.delete(d.id); } };
const cdp = (method, params = {}, sessionId) => new Promise((r) => { const id = ++cid; cdpWait.set(id, r); cdpSocket.send(JSON.stringify({ id, method, params, sessionId })); });
async function inPage(expression, url = URL_FORM) {
  const { result } = await cdp("Target.getTargets");
  const t = result.targetInfos.find((x) => x.type === "page" && x.url.startsWith(url));
  if (!t) throw new Error("the form page is not open");
  const { result: { sessionId } } = await cdp("Target.attachToTarget", { targetId: t.targetId, flatten: true });
  const r = await cdp("Runtime.evaluate", { expression, returnByValue: true }, sessionId);
  await cdp("Target.detachFromTarget", { sessionId });
  return r.result?.result?.value;
}
const pageState = () => inPage(`JSON.stringify((() => { const v = (id) => document.getElementById(id);
  return { first: v("first").value, last: v("last").value, email: v("email").value, phone: v("phone").value, street: v("street").value,
    city: v("city").value, postcode: v("postcode").value, country: v("country").value, langs: [...v("langs").selectedOptions].map((o) => o.text),
    letter: v("letter").value, bio: v("bio").textContent, news: v("news").checked, terms: v("terms").checked, part: v("part").checked,
    full: v("full").checked, promo: v("promo").value, ship: v("ship").value, submitted: window.submitted }; })())`).then(JSON.parse);

// ---- MCP over stdio, through the daemon; every call is metered ----
const mcp = spawn(deskhand, ["mcp", "--socket", sock], { stdio: ["pipe", "pipe", "pipe"] });
cleanups.push(() => mcp.kill("SIGKILL"));
const waiting = new Map(); let mid = 0;
createInterface({ input: mcp.stdout }).on("line", (l) => { try { const m = JSON.parse(l); waiting.get(m.id)?.(m); } catch {} });
const rpc = (method, params = {}) => new Promise((r) => { const id = ++mid; waiting.set(id, r); mcp.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n"); setTimeout(() => r({ error: { message: `${method} timed out` } }), 60_000); });
await rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "batch-fill-e2e", version: "0" } });
mcp.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
let meter = null;
const tool = async (name, args = {}) => {
  const a = { app: "Chrome", ...args };
  const t0 = Date.now();
  const r = await rpc("tools/call", { name, arguments: a });
  const text = (r.result?.content ?? []).filter((c) => c.type === "text").map((c) => c.text).join("\n") || JSON.stringify(r);
  if (meter) { meter.calls++; meter.sent += Buffer.byteLength(JSON.stringify({ name, arguments: a })); meter.got += Buffer.byteLength(text); meter.ms += Date.now() - t0; }
  return { text, error: r.result?.isError === true || !!r.error };
};

let up = false;
for (let i = 0; i < 100 && !up; i++) { up = !(await tool("browser_tabs")).error; if (!up) await delay(300); }
if (!up) { console.log("the extension never connected to the daemon.\ndaemon said:", daemonErr.slice(-600)); await finish(1); }

const results = [];
const check = (name, ok, extra = "") => { results.push(ok); console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : "\n  " + extra}`); };

const opened = await tool("browser_open_tab", { url: URL_FORM });
if (opened.error) { console.log("cannot open the form:", opened.text); await finish(1); }
for (let i = 0; i < 30; i++) { try { if (await inPage("document.readyState") === "complete") break; } catch {} await delay(200); }

// the field a label names, from browser_form_snapshot's list (`eN kind "Label" ...`)
const idOf = (list, label) => list.split("\n").find((l) => l.includes(`"${label}"`))?.split(" ")[0];
const WANT = { first: "Ada", last: "Lovelace", email: "ada@example.test", phone: "+44 20 7946 0000", street: "12 Analytical Row", city: "London",
  postcode: "N1 9GU", country: "United Kingdom", langs: ["English", "Rust"], letter: "Dear team,\nI write programs for engines.", bio: "Mathematician.",
  news: false, terms: true, part: true, promo: "SPRING", ship: "Express" };
const PLAN = [
  ["First name", "first"], ["Last name", "last"], ["Email", "email"], ["Phone", "phone"], ["Street", "street"], ["City", "city"], ["Postcode", "postcode"],
  ["Country", "country", "select"], ["Languages", "langs", "select"], ["Cover letter", "letter"], ["Short bio", "bio"], ["Send me news", "news"],
  ["I accept the terms", "terms"], ["Full time", "part", "radio"], ["Promo code", "promo"], ["Shipping", "ship", "select"],
];
const expectPage = (s, label) => {
  const keep = ["first", "last", "email", "phone", "street", "city", "postcode", "country", "letter", "bio", "news", "terms", "part"];
  const bad = keep.filter((k) => s[k] !== WANT[k]);
  check(`${label}: the fourteen fields that take their value hold it in the page`, bad.length === 0 && JSON.stringify(s.langs) === JSON.stringify(WANT.langs) && s.full === false, JSON.stringify(s));
  check(`${label}: the two fields the page resets were reset`, s.promo === "" && s.ship === "Standard", JSON.stringify(s));
  check(`${label}: nothing was submitted`, s.submitted === false);
};

// ---- one batch ----
meter = { calls: 0, sent: 0, got: 0, ms: 0 };
let list = (await tool("browser_form_snapshot")).text;
const entries = PLAN.map(([label, key, kind]) => ({ id: idOf(list, label), value: kind === "radio" ? "Part time" : WANT[key] }));
check("every field of the plan is in the form list", entries.every((e) => /^e\d+$/.test(e.id ?? "")), list);
const batch = await tool("browser_fill", { entries });
const batchMeter = meter; meter = null;
const lines = batch.text.split("\n");
console.log("batch answer:\n  " + lines.join("\n  "));
check("the batch says 14 of 16 committed", lines[0].startsWith("14 of 16 committed"), batch.text);
check("only the two fields the page resets are reported", lines.length === 3 && lines.some((l) => l.includes('"Promo code"') && l.includes('wanted "SPRING"') && l.includes('found ""')) && lines.some((l) => l.includes('"Shipping"') && l.includes('wanted "Express"') && l.includes('found "Standard"')), batch.text);
expectPage(await pageState(), "batch");

// ---- the same form, a field per call ----
const back = await tool("browser_navigate", { url: URL_FORM });
if (back.error) { console.log("cannot reload the form:", back.text); await finish(1); }
for (let i = 0; i < 30; i++) { await delay(200); try { const s = await pageState(); if (s.first === "") break; } catch {} }
meter = { calls: 0, sent: 0, got: 0, ms: 0 };
list = (await tool("browser_form_snapshot")).text;
let singleFailed = 0;
for (const [label, key, kind] of PLAN) {
  const id = kind === "radio" ? idOf(list, "Part time") : idOf(list, label);
  const want = WANT[key];
  const r = kind === "select"
    ? await tool("browser_select_option", Array.isArray(want) ? { id, options: want } : { id, option: want })
    : await tool("browser_fill", { id, text: typeof want === "boolean" ? String(want) : want });
  if (r.error) singleFailed++;
}
const singleMeter = meter; meter = null;
check("one call per field: the same two are refused", singleFailed === 2, String(singleFailed));
expectPage(await pageState(), "single");

// ---- the review's cases, on a second page (the measured form above is unchanged) ----
const toExtra = await tool("browser_navigate", { url: URL_EXTRA });
if (toExtra.error) { console.log("cannot open the second page:", toExtra.text); await finish(1); }
for (let i = 0; i < 30; i++) { try { if (await inPage("document.readyState", URL_EXTRA) === "complete") break; } catch {} await delay(200); }
const xlist = (await tool("browser_form_snapshot")).text;
const access = xlist.split("\n").find((l) => l.includes('"Access"')) ?? "";
check("a field only its masking says is a secret is listed as one, with no value", access.includes("[secret: value not shown]"), xlist);
const xbatch = await tool("browser_fill", { entries: [
  { id: idOf(xlist, "Nickname"), value: "Ada" }, { id: idOf(xlist, "Access"), value: "hunter2-live" }, { id: idOf(xlist, "Postcode"), value: "75001" },
  { id: idOf(xlist, "Country"), value: "France" }, { id: idOf(xlist, "Free"), value: "Pro" }, { id: idOf(xlist, "Basic"), value: "Premium" },
] });
const xl = xbatch.text.split("\n");
console.log("second page answer:\n  " + xl.join("\n  "));
check("radio groups of the same name in two forms are filled as two groups; the secret is set aside; the postcode the country cleared is not kept", xl[0].startsWith("4 of 6 committed") && xl.length === 3 && xl.some((l) => l.includes('"Access"') && l.includes("not attempted: a secret")) && xl.some((l) => l.includes('"Postcode"') && l.includes("changed it since")), xbatch.text);
check("a value meant for a secret is never echoed", !xbatch.text.includes("hunter2"), xbatch.text);
const xs = JSON.parse(await inPage(`JSON.stringify({ nick: nick.value, access: access.value, pc: pc.value, ctry: ctry.value, aPro: document.getElementById("a-pro").checked, bPremium: document.getElementById("b-premium").checked, submitted: window.submitted })`, URL_EXTRA));
check("the second page holds what the answer says", xs.nick === "Ada" && xs.access === "" && xs.pc === "" && xs.ctry === "France" && xs.aPro && xs.bPremium && !xs.submitted, JSON.stringify(xs));

const row = (name, m) => `| ${name} | ${m.calls} | ${m.sent} | ${m.got} | ${m.sent + m.got} | ${m.ms} |`;
console.log(`\n${version}, 16 fields (2 the page resets)\n| run | tool calls | bytes sent | bytes answered | total bytes | ms |\n| --- | --- | --- | --- | --- | --- |\n${row("browser_fill entries", batchMeter)}\n${row("a call per field", singleMeter)}`);

const failed = results.filter((r) => !r).length;
console.log(`\n${results.length - failed}/${results.length} passed`);
await finish(failed ? 1 : 0);
