// Live check of the risky gate (R4.4) and type_secret (R4.5) in a real headless Chrome for Testing, isolated from the person's own
// browser: a throwaway --user-data-dir (the native-messaging manifest goes into that profile, never into a real browser's directory),
// the unpacked extension, a private daemon (`--risky deny`, a 0600 secrets file in the work directory, the secret bound to Chrome
// only) and bridge socket, and a scratch page served from 127.0.0.1. Drives the tools through `deskhand mcp`, checks the page
// itself over the DevTools protocol, and reads the private audit log.
//
// R4.4: a press on a control labelled Send is refused `risky_blocked` and the page's click handler never runs; a press on
// "Save draft" next to it goes through. R4.5, the page side: type_secret is refused in a tab (a page's password field, a plain
// field, a name that is not bound) and types nothing, and no answer, read or audit line carries the secret. (Into a native
// secure field it is checked by `deskhand selftest`, check r4.5-type-secret.)
// Part of the live check kit (`deskhand selftest`, docs/live-checks.md).
//
//   cargo build && node extension/test/gates-live.mjs
//   DESKHAND_CHROME=/path/to/Google\ Chrome\ for\ Testing node extension/test/gates-live.mjs
//
// Exit 0 passed, 1 failed, 77 skipped (not macOS, no Chrome for Testing, no built deskhand, or no Node WebSocket).
import { spawn, spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, mkdirSync, writeFileSync } from "node:fs";
import { randomBytes } from "node:crypto";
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
const work = mkdtempSync(join(tmpdir().length > 40 ? "/tmp" : tmpdir(), "dhgt-"));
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

// ---- the scratch page ----
const page = `<!doctype html><html><head><title>deskhand gates fixture</title></head><body>
<h1>Message</h1>
<form onsubmit="return false">
  <label for="user">User name</label> <input id="user" autocomplete="off">
  <label for="pw">Password</label> <input id="pw" type="password" autocomplete="off">
  <label for="note">Note</label> <input id="note" autocomplete="off">
  <button type="button" id="save" onclick="window.saved++">Save draft</button>
  <button type="button" id="send" onclick="window.sent++">Send</button>
</form>
<script>window.sent = 0; window.saved = 0;</script>
</body></html>`;
server = http.createServer((req, res) => { res.setHeader("content-type", "text/html; charset=utf-8"); res.end(page); });
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const URL_FORM = `http://127.0.0.1:${server.address().port}/compose`;

// ---- the secret: random, in a 0600 file in the work directory, bound to Chrome only ----
const SECRET = `sel-${randomBytes(9).toString("hex")}`;
const secrets = join(work, "secrets.json");
writeFileSync(secrets, JSON.stringify({ selftest_pw: SECRET }), { mode: 0o600 });
chmodSync(secrets, 0o600);

// ---- extension, native host manifest (into the throwaway profile only), daemon ----
const built = spawnSync("sh", [join(root, "extension/build.sh"), "chrome", extDir], { encoding: "utf8" });
if (built.status !== 0) { console.log("extension build failed:", built.stderr || built.stdout); await finish(1); }
const inst = spawnSync(deskhand, ["browser", "install", "--browser", "chrome", "--dir", join(profile, "NativeMessagingHosts"), "--host-dir", join(work, "host")], { encoding: "utf8" });
if (inst.status !== 0) { console.log("cannot write the native host manifest:", inst.stderr || inst.stdout); await finish(1); }
const daemon = spawn(deskhand, ["daemon", "--socket", sock, "--audit", join(work, "audit.jsonl"), "--browser-bridge", "--bridge", bridge, "--bridge-host", join(work, "host", "deskhand-browser-host"), "--allow", "Chrome", "--allow-sites", "127.0.0.1", "--allow-private-network", "--risky", "deny", "--secrets-file", secrets, "--secret-bind", "selftest_pw=Chrome"], { stdio: ["ignore", "ignore", "pipe"] });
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
const pageState = () => inPage(`JSON.stringify({ sent: window.sent, saved: window.saved, pw: document.getElementById("pw").value, note: document.getElementById("note").value, user: document.getElementById("user").value, focused: document.activeElement && document.activeElement.id })`).then(JSON.parse);

// ---- MCP over stdio, through the daemon; every call is metered ----
const mcp = spawn(deskhand, ["mcp", "--socket", sock], { stdio: ["pipe", "pipe", "pipe"] });
cleanups.push(() => mcp.kill("SIGKILL"));
const waiting = new Map(); let mid = 0;
createInterface({ input: mcp.stdout }).on("line", (l) => { try { const m = JSON.parse(l); waiting.get(m.id)?.(m); } catch {} });
const rpc = (method, params = {}) => new Promise((r) => { const id = ++mid; waiting.set(id, r); mcp.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n"); setTimeout(() => r({ error: { message: `${method} timed out` } }), 60_000); });
await rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "gates-e2e", version: "0" } });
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
const answers = [];
const act = async (name, args) => { const r = await tool(name, { app: "Chrome", ...args }); answers.push(r.text); return r; };

const opened = await tool("browser_open_tab", { url: URL_FORM });
if (opened.error) { console.log("cannot open the page:", opened.text); await finish(1); }
for (let i = 0; i < 30; i++) { try { if (await inPage("document.readyState") === "complete") break; } catch {} await delay(200); }

// the ref a read gives a control, by its label, whatever its role: ` e8 TextField "Note" = ""`
const refOf = (tree, label) => tree.split("\n").map((l) => l.match(/^\s*(e\d+)\s+(\S+)\s+"([^"]*)"/)).find((m) => m && m[3] === label)?.[1];
const tree = (await act("read_tree", {})).text;
const ids = Object.fromEntries(["Password", "Note", "Send", "Save draft"].map((l) => [l, refOf(tree, l)]));
check("one read names the password field, the note field and both buttons", Object.values(ids).every(Boolean), tree.slice(0, 1500));

// ---- R4.4: the risky gate ----
let r = await act("press", { id: ids["Send"] });
let s = await pageState();
check("R4.4 a press on Send is refused risky_blocked", r.error && /risky_blocked/.test(r.text), r.text);
check("R4.4 and the page's Send handler never ran", s.sent === 0, JSON.stringify(s));
r = await act("press", { id: ids["Save draft"] });
s = await pageState();
check("R4.4 a press on Save draft, next to it, goes through", !r.error && s.saved === 1, `${r.text}\n${JSON.stringify(s)}`);

// ---- R4.5: type_secret, page side. A page's secrets go through browser_request_credentials (the person types them); type_secret,
// which types a bound secret for the agent, is refused in a tab everywhere, and nothing is typed. The native field is checked by
// `deskhand selftest` (r4.5-type-secret).
// each refusal below must be the one named, after a focus press that worked: any other error (a missing element, a dead
// connection) would also leave the field empty, and is not the refusal this checks
const focusOn = async (label, id) => {
  const f = await act("press", { id: ids[label] });
  const st = await pageState();
  check(`R4.5 the press that puts focus in ${label} works`, !f.error && st.focused === id, `${f.text}\nfocused: ${st.focused}`);
};
await focusOn("Password", "pw");
r = await act("type_secret", { name: "selftest_pw" });
s = await pageState();
check("R4.5 type_secret into a page's password field is refused unsupported (a page's secrets are the person's to type) and types nothing", r.error && /^error: unsupported:/.test(r.text) && s.pw === "", `${r.text}\n(password field holds ${s.pw.length} characters)`);
check("R4.5 and its answer does not carry the value", !r.text.includes(SECRET), r.text);
await focusOn("Note", "note");
r = await act("type_secret", { name: "selftest_pw" });
s = await pageState();
check("R4.5 type_secret into a plain text field is refused unsupported and types nothing", r.error && /^error: unsupported:/.test(r.text) && s.note === "", `${r.text}\n${JSON.stringify({ note: s.note.length })}`);
await focusOn("Password", "pw");
r = await act("type_secret", { name: "not_bound" });
check("R4.5 a secret name that is not bound is refused policy_blocked for having no binding", r.error && /^error: policy_blocked:/.test(r.text) && /not_bound has no binding/.test(r.text), r.text);
const reread = (await act("read_tree", {})).text;
check("R4.5 a read after it shows no value in the password field", !reread.includes(SECRET), "the secret is in a read");
await delay(300);
const audit = existsSync(join(work, "audit.jsonl")) ? readFileSync(join(work, "audit.jsonl"), "utf8") : "";
check("R4.5 the audit log was written and never holds the secret", audit.length > 0 && !audit.includes(SECRET), `audit bytes ${audit.length}`);
check("R4.5 no tool answer of the whole run holds the secret", answers.every((a) => !a.includes(SECRET)), "an answer carried it");
console.log(`\n${version}: risky gate and type_secret through the extension, daemon and deskhand mcp`);

const failed = results.filter((r) => !r).length;
console.log(`\n${results.length - failed}/${results.length} passed`);
await finish(failed ? 1 : 0);
