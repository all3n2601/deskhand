// Smoke-test a generated trace viewer HTML in headless Chromium (same harness as run.mjs).
// Usage: node extension/test/viewer.mjs <path-to.html>
// Exit 0 pass, 1 fail, 77 skipped.
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, readdirSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const SKIP = 77;
const htmlPath = resolve(process.argv[2] || "");
if (!htmlPath || !existsSync(htmlPath)) {
  console.log("usage: node extension/test/viewer.mjs <viewer.html>");
  process.exit(1);
}

function findChromium() {
  if (process.env.DESKHAND_CHROMIUM && existsSync(process.env.DESKHAND_CHROMIUM)) return process.env.DESKHAND_CHROMIUM;
  const root = join(homedir(), "Library/Caches/ms-playwright");
  if (!existsSync(root)) return null;
  for (const d of readdirSync(root).filter((d) => d.startsWith("chromium_headless_shell"))) {
    for (const sub of readdirSync(join(root, d))) {
      const p = join(root, d, sub, "chrome-headless-shell");
      if (existsSync(p)) return p;
    }
  }
  return null;
}

const bin = findChromium();
if (!bin || typeof WebSocket === "undefined") {
  console.log("skipped: needs Node with WebSocket and Chromium (set DESKHAND_CHROMIUM)");
  process.exit(SKIP);
}

const profile = mkdtempSync(join(tmpdir(), "dh-viewer-"));
// A fixed window size: the checks place things by coordinates, and the default window differs between the
// headless shell and full Chrome in headless mode (where some fixtures fell outside the viewport).
const child = spawn(bin, ["--headless", "--no-sandbox", "--disable-gpu", "--window-size=1280,1024", `--user-data-dir=${profile}`, "--remote-debugging-port=0", "about:blank"], {
  stdio: ["ignore", "ignore", "pipe"],
});
const cleanup = () => {
  child.kill();
  try {
    rmSync(profile, { recursive: true, force: true });
  } catch {}
};
process.on("exit", cleanup);

const wsUrl = await new Promise((res, rej) => {
  let buf = "";
  const t = setTimeout(() => rej(new Error("chromium did not start")), 15000);
  child.stderr.on("data", (d) => {
    buf += d;
    const m = buf.match(/DevTools listening on (ws:\/\/\S+)/);
    if (m) {
      clearTimeout(t);
      res(m[1]);
    }
  });
});

const ws = new WebSocket(wsUrl);
await new Promise((r) => (ws.onopen = r));
let n = 0;
const waiting = new Map();
ws.onmessage = (m) => {
  const d = JSON.parse(m.data);
  if (d.id && waiting.has(d.id)) {
    waiting.get(d.id)(d);
    waiting.delete(d.id);
  }
};
const cdp = (method, params = {}, sessionId) =>
  new Promise((res) => {
    const id = ++n;
    waiting.set(id, res);
    ws.send(JSON.stringify({ id, method, params, sessionId }));
  });

const logs = [];
const { result: { targetId } } = await cdp("Target.createTarget", { url: pathToFileURL(htmlPath).href });
const { result: { sessionId } } = await cdp("Target.attachToTarget", { targetId, flatten: true });
await cdp("Runtime.enable", {}, sessionId);
await cdp("Log.enable", {}, sessionId);
cdp("Runtime.consoleAPICalled", {}).catch(() => {});
ws.onmessage = (m) => {
  const d = JSON.parse(m.data);
  if (d.method === "Runtime.consoleAPICalled") logs.push(d.params);
  if (d.id && waiting.has(d.id)) {
    waiting.get(d.id)(d);
    waiting.delete(d.id);
  }
};
await new Promise((r) => setTimeout(r, 500));

const evaluate = async (expression) => {
  const r = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, sessionId);
  if (r.result?.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails));
  return r.result.result.value;
};

const stepCount = await evaluate(`document.querySelectorAll('#steps li').length`);
if (!stepCount) {
  console.log("FAIL: no timeline steps rendered");
  process.exit(1);
}
await evaluate(`document.querySelector('#steps li:last-child').click(); true`);
const detail = await evaluate(`document.getElementById('detail').innerText`);
if (!detail || detail.includes("Select a step")) {
  console.log("FAIL: clicking a step did not populate detail");
  process.exit(1);
}
const severe = logs.filter((l) => l.type === "error");
if (severe.length) {
  console.log("FAIL: console errors", severe);
  process.exit(1);
}
console.log("ok viewer smoke");
process.exit(0);