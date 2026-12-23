// Live check of element ids across page changes (R6.10) in a real headless Chrome for Testing, isolated from the person's own browser:
// a throwaway --user-data-dir (the native-messaging manifest goes into that profile, never into a real browser's directory), the
// unpacked extension, a private daemon and bridge socket, and a fixture form served from 127.0.0.1. Drives the tools through
// `deskhand mcp` and checks the page itself over the DevTools protocol.
//
// It walks a three-step application form that re-renders itself (an upload, an added row, a step: every element replaced, the
// address unchanged) with ids held from one read, and checks that the ids follow the controls they named and that an id whose
// control is gone is refused as stale and never written to the control now in its place. Never presses "Submit application".
//
//   cargo build && node extension/test/stable-ids.mjs
//   DESKHAND_CHROME=/path/to/Google\ Chrome\ for\ Testing node extension/test/stable-ids.mjs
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
const work = mkdtempSync(join(tmpdir().length > 40 ? "/tmp" : tmpdir(), "dhsi-"));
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
const page = readFileSync(join(here, "stable-ids.html"), "utf8");
server = http.createServer((req, res) => { res.setHeader("content-type", "text/html; charset=utf-8"); res.end(page); });
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const URL_FORM = `http://127.0.0.1:${server.address().port}/apply`;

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
const pageState = () => inPage(`JSON.stringify({ step: state.step, uploaded: state.uploaded, renders: window.renders, submitted: window.submitted,
  values: Object.fromEntries([...document.querySelectorAll("#wiz input")].map((i) => [i.dataset.k, i.value])), saved: state.v })`).then(JSON.parse);

// ---- MCP over stdio, through the daemon; every call is metered ----
const mcp = spawn(deskhand, ["mcp", "--socket", sock], { stdio: ["pipe", "pipe", "pipe"] });
cleanups.push(() => mcp.kill("SIGKILL"));
const waiting = new Map(); let mid = 0;
createInterface({ input: mcp.stdout }).on("line", (l) => { try { const m = JSON.parse(l); waiting.get(m.id)?.(m); } catch {} });
const rpc = (method, params = {}) => new Promise((r) => { const id = ++mid; waiting.set(id, r); mcp.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n"); setTimeout(() => r({ error: { message: `${method} timed out` } }), 60_000); });
await rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "stable-ids-e2e", version: "0" } });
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

// the ref a read gives a control: ` e8 TextField "Full name" = ""` in read_tree's lines
const refOf = (tree, role, label) => tree.split("\n").map((l) => l.match(/^\s*(e\d+)\s+(\S+)\s+"([^"]*)"/)).find((m) => m && m[2] === role && m[3] === label)?.[1];
const calls = { reads: 0, acts: 0 };
const read = async () => { calls.reads++; return (await tool("read_tree", { app: "Chrome" })).text; };
const act = async (name, args) => { calls.acts++; return tool(name, { app: "Chrome", ...args }); };

// step 1: one read, then every id comes from it
const first = await read();
const need = [["TextField", "Full name"], ["TextField", "Email"], ["TextField", "Phone"], ["Button", "Attach résumé"], ["Button", "Next"]];
const held = Object.fromEntries(need.map(([r, l]) => [l, refOf(first, r, l)]));
check("one read of step 1 names the five controls the walk will use", Object.values(held).every(Boolean), first.slice(0, 1500));
let r = await act("set_value", { id: held["Full name"], text: "Ada Lovelace" });
check("Full name is filled from the read", !r.error, r.text);
r = await act("set_value", { id: held["Email"], text: "ada@example.test" });
check("Email is filled from the read", !r.error, r.text);
const before = (await pageState()).renders;
r = await act("press", { id: held["Attach résumé"] });
check("Attach résumé is pressed from the read and re-renders the form (every element replaced)", !r.error && (await pageState()).renders === before + 1, r.text);

// the page re-rendered: the ids held from the read are of elements that are gone. Phone and Next must still be found.
r = await act("set_value", { id: held["Phone"], text: "555 0100" });
let s = await pageState();
check("Phone, by the id held from before the upload, is filled (the form moved down a line and every element is new)", !r.error && s.values.phone === "555 0100" && s.values.name === "Ada Lovelace" && s.values.email === "ada@example.test", `${r.text}\n${JSON.stringify(s)}`);
check("and the answer says it followed the control", /healed from/.test(r.text), r.text);
r = await act("press", { id: held["Next"] });
s = await pageState();
check("Next, by the id held from before the upload, moves the form to step 2", !r.error && s.step === 2, `${r.text}\n${JSON.stringify(s)}`);

// step 2 has no Email: the position Email had on step 1 now holds another text field (Role). The id must be refused, saying why.
r = await act("set_value", { id: held["Email"], text: "ada@elsewhere.test" });
s = await pageState();
check("Email, by the id held from step 1, is refused: nothing on step 2 is that control", r.error, r.text);
check("and the refusal names the id as stale and says to read again", /is stale/.test(r.text) && /read the page again/.test(r.text), r.text);
check("and no field of step 2 took the value (Role sits where Email was)", Object.values(s.values).every((v) => v === "") && s.saved.email === "ada@example.test", JSON.stringify(s));

// step 2 needs a read: its controls were never in the first
const second = await read();
const emp = refOf(second, "TextField", "Employer"), add = refOf(second, "Button", "Add another employer"), role = refOf(second, "TextField", "Role"), next = refOf(second, "Button", "Next");
check("a read of step 2 names its controls", [emp, add, role, next].every(Boolean), second.slice(0, 1500));
await act("set_value", { id: emp, text: "Analytical Engines Ltd" });
await act("press", { id: add });
r = await act("set_value", { id: role, text: "Programmer" });
s = await pageState();
check("Role, by the id held from before the row was added, is filled", !r.error && s.values.role === "Programmer" && s.values.employer === "Analytical Engines Ltd" && "employer2" in s.values, `${r.text}\n${JSON.stringify(s)}`);
r = await act("press", { id: next });
s = await pageState();
check("Next, held across the added row, reaches the review", !r.error && s.step === 3, `${r.text}\n${JSON.stringify(s)}`);
check("nothing was submitted, and the walk took two reads of the page for nine controls named", s.submitted === false && calls.reads === 2, JSON.stringify({ calls, s }));
console.log(`\n${version}: ${calls.reads} reads of the page and ${calls.acts} actions for 9 steps that name a control, across 3 re-renders`);

const failed = results.filter((r) => !r).length;
console.log(`\n${results.length - failed}/${results.length} passed`);
await finish(failed ? 1 : 0);
