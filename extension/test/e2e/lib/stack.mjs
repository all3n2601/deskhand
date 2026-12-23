// The real chain, started for a test run: Chrome for Testing (headless, a throwaway profile, only our extension), the extension, the
// native host the browser launches (`deskhand-browser-host`), the daemon (`deskhand daemon --browser-bridge`), and `deskhand mcp` as a
// stdio MCP client. Nothing of the person's is touched:
//   - the browser is Chrome for Testing (Playwright's cache, DESKHAND_CHROME, or `playwright install chromium`), never Chrome, Zen or
//     Firefox, always `--headless=new` (no window, nothing takes the front), with a `--user-data-dir` under the work directory;
//   - the native-messaging manifest is written into that profile's `NativeMessagingHosts` and the host copied into the work directory
//     (`deskhand browser install --dir --host-dir`), never into a real browser's directory;
//   - every process gets HOME (and the XDG directories) of the work directory, so nothing can fall back to the real home;
//   - the pages are served on 127.0.0.1 / localhost only.
// Exports `createStack(opts)`; see run.mjs for how a run uses it.
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, mkdirSync, writeFileSync, copyFileSync, appendFileSync, chmodSync } from "node:fs";
import http from "node:http";
import { homedir, tmpdir, platform } from "node:os";
import { join, dirname, resolve } from "node:path";
import { createInterface } from "node:readline";
import { createHash } from "node:crypto";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
export const e2eDir = resolve(here, "..");
export const repoRoot = resolve(here, "../../../..");
export const SKIP = 77;
export const delay = (ms) => new Promise((r) => setTimeout(r, ms));

// ---- finding what to run ----
const exe = (p) => (existsSync(p) ? p : null);

/** Chrome for Testing: DESKHAND_CHROME, else Playwright's cache (the full browser, not the headless shell: that one has no extensions). */
export function findChrome() {
  if (process.env.DESKHAND_CHROME) return exe(process.env.DESKHAND_CHROME);
  const caches = [process.env.PLAYWRIGHT_BROWSERS_PATH, join(homedir(), "Library/Caches/ms-playwright"), join(homedir(), ".cache/ms-playwright")].filter(Boolean);
  for (const base of caches) {
    if (!existsSync(base)) continue;
    const dirs = readdirSync(base).filter((d) => /^chromium-\d+$/.test(d)).sort((a, b) => Number(b.split("-")[1]) - Number(a.split("-")[1]));
    for (const d of dirs) {
      for (const sub of [
        "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        "chrome-mac/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        "chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        "chrome-linux64/chrome", "chrome-linux/chrome",
      ]) { const p = exe(join(base, d, sub)); if (p) return p; }
    }
  }
  return null;
}

export function findDeskhand() {
  const ext = platform() === "win32" ? ".exe" : "";
  const bin = process.env.DESKHAND_BIN || join(repoRoot, `target/debug/deskhand${ext}`);
  return exe(bin);
}

/** Why this machine cannot run the chain, or null. */
export function unsupported() {
  if (platform() !== "darwin" && platform() !== "linux") return `needs macOS or Linux (this is ${platform()})`;
  if (typeof WebSocket === "undefined") return "needs Node with a global WebSocket (Node 22)";
  if (!findChrome()) return "no Chrome for Testing: `npx playwright install chromium`, or set DESKHAND_CHROME";
  if (!findDeskhand()) return "no built deskhand: `cargo build -p deskhand-cli`, or set DESKHAND_BIN";
  return null;
}

// a unix socket path must fit in about 100 bytes: a long TMPDIR would break the bridge
const shortTmp = () => (tmpdir().length > 40 ? "/tmp" : tmpdir());

/**
 * Start the stack. Options: `artifacts` (a directory for logs and screens: it must be one the run owns, see run.mjs), `allowSites` (daemon
 * --allow-sites), `fixtures` (a function (req, res, port, url) -> bool serving a request), `log` (a line logger), `register` (called with the
 * stack as soon as it exists, so a caller can stop a half-started one on a signal).
 * The upload folder (`S.uploadDir`, with one file in it) lives in the work directory, never in `artifacts`.
 * If anything fails while starting, everything started so far is stopped and the work directory removed before the error is thrown.
 * `DESKHAND_E2E_FAIL_AFTER_START=1` (test only, see cleanup-check.mjs) throws once the daemon and the browser are up, to prove that.
 */
export async function createStack(opts) {
  const log = opts.log ?? ((s) => console.log(s));
  const artifacts = opts.artifacts;
  mkdirSync(artifacts, { recursive: true });
  const chrome = findChrome(), deskhand = findDeskhand();
  const work = mkdtempSync(join(shortTmp(), "dhe2e-"));
  const home = join(work, "home"), profile = join(work, "profile"), hostDir = join(work, "host"), extDir = join(work, "ext");
  const sock = join(work, "d.sock"), bridge = join(work, "b.sock"), audit = join(work, "audit.jsonl");
  const tmp = join(work, "tmp");
  for (const d of [home, profile, tmp, join(home, ".config"), join(home, ".cache"), join(home, ".local/share")]) mkdirSync(d, { recursive: true });
  // every process below gets this environment: no real home, no real config
  const env = {
    ...process.env, HOME: home, USERPROFILE: home, XDG_CONFIG_HOME: join(home, ".config"), XDG_CACHE_HOME: join(home, ".cache"), XDG_DATA_HOME: join(home, ".local/share"),
    DESKHAND_BRIDGE: bridge,
    TMPDIR: tmp, // the browser's own scratch folders (Linux: org.chromium.Chromium.*, left behind by a killed browser) go with the work directory
    DESKHAND_NO_INDICATOR: "1", // the on-screen "an app is being used" pill is a window: a test run shows none (macOS)
  };
  delete env.DESKHAND_SOCKET; delete env.DESKHAND_AUDIT;
  const cleanups = [];
  const uploadDir = join(work, "upload");
  mkdirSync(uploadDir, { recursive: true });
  writeFileSync(join(uploadDir, "resume.txt"), "A plain text résumé used by the browser_upload_file check.\n");
  const S = { uploadDir, work, profile, sock, bridge, audit, audit_path: audit, home, chrome, deskhand, artifacts, env, extDir, hostDir, cleanups, log };

  const logFile = (name) => join(artifacts, name);
  // stop everything, whatever has been started so far (safe to call twice, and while the stack is only half up)
  let stopped = false;
  S.stop = async (code = 0) => {
    if (stopped) return;
    stopped = true;
    for (const c of [...cleanups].reverse()) { try { c(); } catch {} }
    try { S.server?.closeAllConnections?.(); S.server?.close(); } catch {}
    await delay(300);
    try { if (existsSync(audit)) copyFileSync(audit, logFile("audit.jsonl")); } catch {}
    if (!process.env.DESKHAND_E2E_KEEP) { try { rmSync(work, { recursive: true, force: true }); } catch {} }
  };
  opts.register?.(S);
  try {
    writeFileSync(logFile("daemon.log"), ""); writeFileSync(logFile("browser.log"), ""); writeFileSync(logFile("mcp-transcript.jsonl"), "");

    // ---- fixtures: one local server ----
    S.server = http.createServer((req, res) => {
      const u = new URL(req.url, "http://x");
      S.requests.push(`${req.method} ${u.pathname}${u.search}`);
      try { if (opts.fixtures(req, res, S.port, u)) return; } catch (e) { res.statusCode = 500; return res.end(String(e)); }
      res.statusCode = 404; res.setHeader("content-type", "text/plain"); res.end("nothing here");
    });
    S.requests = [];
    await new Promise((r) => S.server.listen(0, "127.0.0.1", r));
    S.port = S.server.address().port;
    S.url = (path) => `http://127.0.0.1:${S.port}${path}`;
    S.localhostUrl = (path) => `http://localhost:${S.port}${path}`; // another origin of the same server

    // ---- the extension and the native host manifest, both inside the work directory ----
    let r = spawnSync("sh", [join(repoRoot, "extension/build.sh"), "chrome", extDir], { encoding: "utf8", env });
    if (r.status !== 0) throw new Error("extension build failed: " + (r.stderr || r.stdout));
    r = spawnSync(deskhand, ["browser", "install", "--browser", "chrome", "--dir", join(profile, "NativeMessagingHosts"), "--host-dir", hostDir], { encoding: "utf8", env });
    if (r.status !== 0) throw new Error("cannot write the native host manifest: " + (r.stderr || r.stdout));
    S.hostManifest = readFileSync(join(profile, "NativeMessagingHosts/dev.deskhand.engine.json"), "utf8");
    writeFileSync(logFile("native-host-manifest.json"), S.hostManifest);

    // ---- the daemon (can be killed and started again: that is a test) ----
    const daemonArgs = ["daemon", "--socket", sock, "--audit", audit, "--browser-bridge", "--bridge", bridge, "--bridge-host", join(hostDir, "deskhand-browser-host"),
      "--allow", "Chrome", "--allow-sites", opts.allowSites ?? "127.0.0.1,localhost", "--allow-private-network", "--upload-dirs", uploadDir];
    S.daemonErr = "";
    S.startDaemon = async () => {
      appendFileSync(logFile("daemon.log"), `\n--- daemon start ${new Date().toISOString()}: ${daemonArgs.join(" ")}\n`);
      const d = spawn(deskhand, daemonArgs, { stdio: ["ignore", "ignore", "pipe"], env });
      d.stderr.on("data", (c) => { S.daemonErr += c; appendFileSync(logFile("daemon.log"), c); });
      S.daemon = d;
      S.daemonExit = new Promise((res) => d.once("exit", res));
      for (let i = 0; i < 100 && !existsSync(sock); i++) await delay(100);
      if (!existsSync(sock)) throw new Error("the daemon did not start: " + S.daemonErr.slice(-600));
      return d;
    };
    S.killDaemon = async (signal = "SIGKILL") => { const d = S.daemon; d.kill(signal); await S.daemonExit; };
    cleanups.push(() => S.daemon?.kill("SIGKILL"));
    await S.startDaemon();

    // ---- the browser ----
    const version = spawnSync(chrome, ["--version"], { encoding: "utf8" }).stdout.trim();
    S.version = version;
    const sandboxOff = process.env.DESKHAND_E2E_NO_SANDBOX === "1" || (platform() === "linux" && (process.env.CI || process.getuid?.() === 0));
    const flags = [
      "--headless=new", `--user-data-dir=${profile}`, `--load-extension=${extDir}`, `--disable-extensions-except=${extDir}`,
      "--remote-debugging-port=0", "--remote-debugging-address=127.0.0.1", "--no-first-run", "--no-default-browser-check", "--disable-sync", "--disable-background-networking",
      "--password-store=basic", "--use-mock-keychain", "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1", // nothing but this machine can be reached, whatever a fixture names
       "--window-size=1280,1024", "--disable-gpu", "--disable-dev-shm-usage", ...(sandboxOff ? ["--no-sandbox"] : []), "about:blank",
    ];
    writeFileSync(logFile("browser.log"), `${version}\n${chrome} ${flags.join(" ")}\n\n`);
    const browser = spawn(chrome, flags, { env, stdio: ["ignore", "ignore", "pipe"], detached: true });
    S.browser = browser;
    cleanups.push(() => { try { process.kill(-browser.pid, "SIGKILL"); } catch { try { browser.kill("SIGKILL"); } catch {} } });
    let browserErr = "";
    browser.stderr.on("data", (c) => { browserErr += c; appendFileSync(logFile("browser.log"), c); });
    const wsUrl = await new Promise((res) => {
      const t = setTimeout(() => res(null), 30_000);
      const tick = () => { const m = browserErr.match(/DevTools listening on (ws:\/\/\S+)/); if (m) { clearTimeout(t); res(m[1]); } else if (browser.exitCode === null) setTimeout(tick, 100); else { clearTimeout(t); res(null); } };
      tick();
    });
    if (!wsUrl) throw new Error("Chrome for Testing did not start:\n" + browserErr.slice(-800));
    if (process.env.DESKHAND_E2E_FAIL_AFTER_START === "1") throw new Error("DESKHAND_E2E_FAIL_AFTER_START: failing on purpose with the daemon and the browser running");

    // ---- DevTools, at the browser level: to look at the real page and to flip the extension's switch; never to act on the page ----
    const cdpSocket = new WebSocket(wsUrl);
    await new Promise((res, rej) => { cdpSocket.onopen = res; cdpSocket.onerror = () => rej(new Error("no DevTools socket")); });
    let cid = 0; const cwait = new Map();
    cdpSocket.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && cwait.has(d.id)) { cwait.get(d.id)(d); cwait.delete(d.id); } };
    cleanups.push(() => { try { cdpSocket.close(); } catch {} });
    const cdp = (method, params = {}, sessionId, timeout = 15_000) => new Promise((res) => {
      const id = ++cid; cwait.set(id, res); cdpSocket.send(JSON.stringify({ id, method, params, sessionId }));
      setTimeout(() => { if (cwait.delete(id)) res({ error: { message: `${method} timed out` } }); }, timeout);
    });
    S.cdp = cdp;
    const targets = async () => (await cdp("Target.getTargets")).result?.targetInfos ?? [];
    /** Run `expression` in the page whose address starts with `urlPrefix` (the newest one); returns its value. */
    S.inPage = async (urlPrefix, expression) => {
      const all = (await targets()).filter((x) => x.type === "page" && x.url.startsWith(urlPrefix));
      const t = all[all.length - 1];
      if (!t) throw new Error(`no open page at ${urlPrefix} (open: ${(await targets()).filter((x) => x.type === "page").map((x) => x.url).join(", ")})`);
      const { result: { sessionId } } = await cdp("Target.attachToTarget", { targetId: t.targetId, flatten: true });
      const v = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, sessionId);
      await cdp("Target.detachFromTarget", { sessionId });
      if (v.result?.exceptionDetails) throw new Error("page eval threw: " + JSON.stringify(v.result.exceptionDetails.exception?.description ?? v.result.exceptionDetails.text));
      return v.result?.result?.value;
    };
    /** Run `expression` in the iframe whose address is `url` (a frame of another site is a target of its own: site isolation). */
    S.inFrame = async (url, expression) => {
      let t;
      for (let i = 0; i < 50 && !t; i++) { t = (await targets()).find((x) => x.type === "iframe" && x.url === url); if (!t) await delay(200); }
      if (!t) throw new Error(`no frame at ${url}`);
      const { result: { sessionId } } = await cdp("Target.attachToTarget", { targetId: t.targetId, flatten: true });
      const v = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, sessionId);
      await cdp("Target.detachFromTarget", { sessionId });
      return v.result?.result?.value;
    };
    S.screenshot = async (urlPrefix, name) => {
      try {
        const t = (await targets()).filter((x) => x.type === "page" && x.url.startsWith(urlPrefix)).pop();
        if (!t) return null;
        const { result: { sessionId } } = await cdp("Target.attachToTarget", { targetId: t.targetId, flatten: true });
        const shot = await cdp("Page.captureScreenshot", { format: "png" }, sessionId, 5_000); // a page behind a dialog does not answer
        await cdp("Target.detachFromTarget", { sessionId });
        if (!shot.result?.data) return null;
        const f = join(artifacts, `${name.replace(/[^a-z0-9._-]+/gi, "-")}.png`);
        writeFileSync(f, Buffer.from(shot.result.data, "base64"));
        return f;
      } catch { return null; }
    };
    S.pages = async () => (await targets()).filter((x) => x.type === "page").map((x) => x.url);

    // the extension's id: the browser derives it from the manifest's pinned key (the built-in component extensions of Chrome for Testing
    // have service workers of their own, so the first one is not ours)
    const manifest = JSON.parse(readFileSync(join(extDir, "manifest.json"), "utf8"));
    const idFromKey = (key) => createHash("sha256").update(Buffer.from(key, "base64")).digest().subarray(0, 16).toString("hex").replace(/[0-9a-f]/g, (h) => String.fromCharCode("a".charCodeAt(0) + parseInt(h, 16)));
    S.extensionId = idFromKey(manifest.key);
    const ours = async () => (await targets()).find((t) => t.type === "service_worker" && t.url === `chrome-extension://${S.extensionId}/background.js`);
    for (let i = 0; i < 100 && !(await ours()); i++) await delay(200);
    if (!(await ours())) throw new Error(`the extension did not load (no service worker for ${S.extensionId}); browser said:\n` + browserErr.slice(-800));
    /**
     * The debugger switch, flipped the way the person does it: the extension's options page, its toggle button. Off until then. Returns
     * what the page says afterwards ("on" or "off").
     */
    S.setDebugger = async (on) => {
      const { result: { targetId } } = await cdp("Target.createTarget", { url: `chrome-extension://${S.extensionId}/options.html` });
      const { result: { sessionId } } = await cdp("Target.attachToTarget", { targetId, flatten: true });
      const ev = async (expression) => (await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, sessionId)).result?.result?.value;
      // `data-on` is set by the page once it has read the extension's storage: until then the text still says the HTML's default ("off"),
      // which is not what the switch holds (a toggle judged from it would not be pressed)
      let state = null;
      for (let i = 0; i < 100; i++) {
        const on_ = await ev(`document.getElementById("toggle")?.dataset.on`);
        state = on_ === "true" ? "on" : on_ === "false" ? "off" : null;
        if (state === (on ? "on" : "off")) break;
        if (state) await ev(`document.getElementById("toggle").click(); true`);
        await delay(250);
      }
      await cdp("Target.closeTarget", { targetId });
      if (state !== (on ? "on" : "off")) throw new Error(`the options page says the switch is ${state}, wanted ${on ? "on" : "off"}`);
      await delay(300);
      return state;
    };

    // ---- MCP over stdio, through the daemon ----
    let mcp, mid = 0, waiting = new Map();
    const transcript = (o) => appendFileSync(logFile("mcp-transcript.jsonl"), JSON.stringify(o) + "\n");
    S.startMcp = async () => {
      const mine = new Map(); // this process's own calls: an older process that exits later must not take this one's with it
      waiting = mine;
      mcp = spawn(deskhand, ["mcp", "--socket", sock], { stdio: ["pipe", "pipe", "pipe"], env });
      S.mcp = mcp;
      mcp.stderr.on("data", (c) => appendFileSync(logFile("daemon.log"), `[mcp stderr] ${c}`));
      createInterface({ input: mcp.stdout }).on("line", (l) => { try { const m = JSON.parse(l); mine.get(m.id)?.(m); } catch {} });
      mcp.on("exit", () => { for (const [, f] of mine) f({ error: { message: "the mcp process exited" } }); mine.clear(); });
      const init = await S.rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "deskhand-e2e", version: "0" } });
      if (init.error) throw new Error("mcp initialize failed: " + JSON.stringify(init.error));
      mcp.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
    };
    S.stopMcp = () => { try { mcp?.kill("SIGKILL"); } catch {} };
    cleanups.push(() => S.stopMcp());
    S.rpc = (method, params = {}, timeout = 60_000) => new Promise((res) => {
      const id = ++mid, mine = waiting; mine.set(id, res);
      try { mcp.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n"); } catch (e) { mine.delete(id); return res({ error: { message: String(e) } }); }
      setTimeout(() => { if (mine.delete(id)) res({ error: { message: `${method} timed out` } }); }, timeout);
    });
    S.calls = 0;
    /** Call a tool (app defaults to "Chrome"). Returns { text, error, ms, raw }. */
    S.tool = async (name, args = {}, timeout) => {
      S.calls++;
      const t0 = performance.now();
      const a = { app: "Chrome", ...args };
      const raw = await S.rpc("tools/call", { name, arguments: a }, timeout);
      const text = (raw.result?.content ?? []).filter((c) => c.type === "text").map((c) => c.text).join("\n") || JSON.stringify(raw);
      const out = { text, error: raw.result?.isError === true || !!raw.error, ms: Math.round(performance.now() - t0), raw };
      transcript({ t: new Date().toISOString(), tool: name, args: a, error: out.error, ms: out.ms, text: text.length > 6000 ? text.slice(0, 6000) + `... (${text.length} chars)` : text });
      return out;
    };
    S.doctor = () => spawnSync(deskhand, ["doctor", "--socket", sock], { encoding: "utf8", env, timeout: 20_000 }).stdout ?? "";
    S.bridgeLine = () => S.doctor().split("\n").find((l) => l.includes("browser bridge")) ?? "";
    /** Wait until the extension is attached to the daemon and a tool call goes through. */
    S.waitUp = async (ms = 60_000) => {
      const t0 = performance.now();
      while (performance.now() - t0 < ms) { const r = await S.tool("browser_tabs", {}, 10_000); if (!r.error) return Math.round(performance.now() - t0); await delay(300); }
      return null;
    };
    S.hostPids = () => spawnSync("pgrep", ["-f", hostDir], { encoding: "utf8" }).stdout.split("\n").filter(Boolean).map(Number).filter((p) => p !== S.daemon?.pid);
    S.audit = () => (existsSync(audit) ? readFileSync(audit, "utf8") : "");

    await S.startMcp();
    const up = await S.waitUp();
    if (up === null) throw new Error("the extension never connected to the daemon.\ndaemon said:\n" + S.daemonErr.slice(-800) + "\nbrowser said:\n" + browserErr.slice(-800));
    S.upMs = up;

    return S;
  } catch (e) {
    await S.stop(1);
    throw e;
  }
}
