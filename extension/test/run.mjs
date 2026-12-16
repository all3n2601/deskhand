// Runs extension/content.js in a real Chromium page (via the DevTools protocol, no npm
// packages needed) and checks what it does to the fixture page.
//   node extension/test/run.mjs            -> exit 0 pass, 1 fail, 77 skipped (no Chromium/Node support)
import { spawn } from "node:child_process";
import { readFileSync, existsSync, readdirSync, mkdtempSync, rmSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const SKIP = 77;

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
  console.log("skipped: needs Node with a global WebSocket and a Chromium (set DESKHAND_CHROMIUM)");
  process.exit(SKIP);
}

const profile = mkdtempSync(join(tmpdir(), "dh-chromium-"));
const child = spawn(bin, ["--headless", "--no-sandbox", "--disable-gpu", `--user-data-dir=${profile}`, "--remote-debugging-port=0", "about:blank"], { stdio: ["ignore", "ignore", "pipe"] });
const cleanup = () => { child.kill(); try { rmSync(profile, { recursive: true, force: true }); } catch {} };
process.on("exit", cleanup);

const wsUrl = await new Promise((res, rej) => {
  let buf = "";
  const t = setTimeout(() => rej(new Error("chromium did not start")), 15000);
  child.stderr.on("data", (d) => {
    buf += d;
    const m = buf.match(/DevTools listening on (ws:\/\/\S+)/);
    if (m) { clearTimeout(t); res(m[1]); }
  });
});

const ws = new WebSocket(wsUrl);
await new Promise((r) => (ws.onopen = r));
let n = 0; const waiting = new Map();
ws.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && waiting.has(d.id)) { waiting.get(d.id)(d); waiting.delete(d.id); } };
const cdp = (method, params = {}, sessionId) => new Promise((res) => { const id = ++n; waiting.set(id, res); ws.send(JSON.stringify({ id, method, params, sessionId })); });

const { result: { targetId } } = await cdp("Target.createTarget", { url: pathToFileURL(join(here, "page.html")).href });
const { result: { sessionId } } = await cdp("Target.attachToTarget", { targetId, flatten: true });
await cdp("Runtime.enable", {}, sessionId);
await new Promise((r) => setTimeout(r, 300));

const evaluate = async (expression) => {
  const r = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, sessionId);
  if (r.result?.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails.exception?.description ?? r.result.exceptionDetails));
  return r.result.result.value;
};
// page-side helpers
await evaluate(readFileSync(resolve(here, "../content.js"), "utf8"));
await evaluate(`globalThis.__sent = []; (globalThis.chrome ??= {}).runtime = { sendMessage: (m) => __sent.push(m) }; true`);
// the content script resolves `api` at load, so reload it now that chrome.runtime exists
await evaluate(`delete globalThis.__deskhand; true`);
await evaluate(readFileSync(resolve(here, "../content.js"), "utf8"));

const run = (cmd) => evaluate(`JSON.stringify(__deskhand.run(${JSON.stringify(cmd)}))`).then(JSON.parse);
const findNode = (n, role, title) => (n.role === role && (title === undefined || n.title === title)) ? n : (n.children ?? []).map((c) => findNode(c, role, title)).find(Boolean);
const all = (n) => [n, ...(n.children ?? []).flatMap(all)];

let failed = 0;
const check = (name, ok, extra = "") => { console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : "  " + extra}`); if (!ok) failed++; };

// ---- snapshot ----
const snap = (await run({ cmd: "snapshot" })).ok;
const nodes = all(snap);
const titles = nodes.map((x) => x.title).filter(Boolean);
check("root is the web area with title and url", snap.role === "AXWebArea" && snap.title === "deskhand fixture" && snap.value.endsWith("page.html"));
check("ids are child-index paths and unique", nodes.every((x) => typeof x.id === "string") && new Set(nodes.map((x) => x.id)).size === nodes.length && snap.id === "");
check("heading, links and buttons are found with names", !!findNode(snap, "AXHeading", "Sign up") && !!findNode(snap, "AXLink", "Home") && !!findNode(snap, "AXButton", "Create account"));
check("aria-label wins over text content", !!findNode(snap, "AXLink", "Get help") && !findNode(snap, "AXLink", "?"));
check("label[for] names an input", !!findNode(snap, "AXTextField", "Full name"));
check("aria-label names an input and its value is read", findNode(snap, "AXTextField", "Email address")?.value === "a@b.c");
check("placeholder names a textarea", !!findNode(snap, "AXTextArea", "Tell us about yourself"));
check("select shows the chosen option", findNode(snap, "AXPopUpButton", "Plan")?.value === "Pro");
check("checkbox value is checked state", findNode(snap, "AXCheckBox", "I agree")?.value === "false");
check("input type=submit takes its label from value", !!findNode(snap, "AXButton", "Go"));
check("role=button on a div is a button", !!findNode(snap, "AXButton", "Fake button"));
check("contenteditable is a text area with its text", findNode(snap, "AXTextArea", "Notes")?.value === "start");
check("image has its alt text", !!findNode(snap, "AXImage", "Logo"));
check("plain text is included", nodes.some((x) => x.role === "AXStaticText" && x.value?.includes("plain text")));
check("wrappers are hoisted (no generic div nodes)", !nodes.some((x) => /wrapper|inner/.test(x.title ?? "")));
check("display:none, visibility:hidden and aria-hidden are invisible", !titles.some((t) => /Secret admin|Invisible|Aria hidden|Hidden link/.test(t)));
check("iframes are not entered", !titles.includes("in a frame"));
const pw = findNode(snap, "AXTextField", "Password");
check("password field is listed but its value is never read", !!pw && pw.value === undefined && !JSON.stringify(snap).includes("hunter2"));

// ---- append ----
const idOf = (role, title) => findNode(snap, role, title).id;
let r = await run({ cmd: "append", el: idOf("AXTextField", "Full name"), text: "Ada" });
check("append to a text input is verified", r.ok?.before === "" && r.ok?.after === "Ada" && r.ok?.verified === true, JSON.stringify(r));
r = await run({ cmd: "append", el: idOf("AXTextField", "Full name"), text: " Lovelace" });
check("append is cumulative", r.ok?.after === "Ada Lovelace", JSON.stringify(r));
check("the page saw real input events with the new value", (await evaluate("JSON.stringify(window.log)")).includes("name:Ada Lovelace"));
r = await run({ cmd: "append", el: idOf("AXTextArea", "Tell us about yourself"), text: "hi" });
check("append to a textarea fires input and change", r.ok?.verified === true && (await evaluate("window.log.includes('bio-change')")), JSON.stringify(r));
r = await run({ cmd: "append", el: idOf("AXTextArea", "Notes"), text: " + more" });
check("append to contenteditable is verified", r.ok?.after === "start + more" && r.ok?.verified === true, JSON.stringify(r));
r = await run({ cmd: "append", el: idOf("AXTextField", "Seats"), text: "" });
check("number input accepts an (empty) append", r.ok?.verified === true, JSON.stringify(r));
check("append to a password field is refused and changes nothing", (await run({ cmd: "append", el: pw.id, text: "x" })).err === "unsupported" && (await evaluate("document.getElementById('pw').value")) === "hunter2-secret");
check("append to a readonly field is refused", (await run({ cmd: "append", el: idOf("AXTextField", "Locked field"), text: "x" })).err === "unsupported");
check("append to a checkbox is refused", (await run({ cmd: "append", el: idOf("AXCheckBox", "I agree"), text: "x" })).err === "unsupported");
check("append to a missing id is not_found", (await run({ cmd: "append", el: "99.99", text: "x" })).err === "not_found");

// ---- click ----
r = await run({ cmd: "click", el: idOf("AXButton", "Create account") });
check("click runs the page's handler", r.ok && (await evaluate("window.log.includes('submit')")), JSON.stringify(r));
const submits = () => evaluate("window.log.filter((x) => x === 'submit').length");
const before = await submits();
check("an action meant for another address is refused and does nothing", (await run({ cmd: "click", el: idOf("AXButton", "Create account"), expect_url: "https://other.test/" })).err === "not_found" && (await submits()) === before);
check("an action for this address goes through", (await run({ cmd: "click", el: idOf("AXButton", "Create account"), expect_url: await evaluate("location.href") })).ok !== undefined && (await submits()) === before + 1);
const appendOther = await run({ cmd: "append", el: idOf("AXTextField", "Full name"), text: "ZZZ", expect_url: "https://other.test/" });
check("a write meant for another address is refused and writes nothing", appendOther.err === "not_found" && !(await evaluate("document.getElementById('name').value")).includes("ZZZ"));
check("a click on a stale id is not_found", (await run({ cmd: "click", el: "0.0.0.0.0.0" })).err === "not_found");
check("the hidden button was never clicked", !(await evaluate("window.log.includes('HIDDEN CLICKED')")));
await evaluate("document.getElementById('submit').remove()");
check("a removed element is not_found, not a stale click", (await run({ cmd: "click", el: idOf("AXButton", "Create account") })).err === "not_found");

// ---- re-snapshot reflects the page ----
const snap2 = (await run({ cmd: "snapshot" })).ok;
check("a new snapshot shows the typed value and drops the removed button", findNode(snap2, "AXTextField", "Full name")?.value === "Ada Lovelace" && !findNode(snap2, "AXButton", "Create account"));

// ---- events ----
await run({ cmd: "watch", on: true });
await evaluate("__sent.length = 0; true");
const name2 = findNode(snap2, "AXTextField", "Full name");
await run({ cmd: "append", el: name2.id, text: "!" });
await evaluate("document.title = 'renamed'; true");
await evaluate("document.getElementById('email').focus(); true");
await new Promise((r) => setTimeout(r, 200));
const __sentRaw = JSON.parse(await evaluate("JSON.stringify(__sent)"));
const pageUrl = await evaluate("location.href");
const sent = __sentRaw.map((m) => m.event);
check("value_changed carries the element id and new value", sent.some((e) => e.kind === "value_changed" && e.id === name2.id && e.value === "Ada Lovelace!"), JSON.stringify(sent));
check("every event says which page it came from", __sentRaw.length > 0 && __sentRaw.every((m) => m.url === pageUrl), JSON.stringify(__sentRaw));
check("title_changed fires on document.title", sent.some((e) => e.kind === "title_changed" && e.title === "renamed"), JSON.stringify(sent));
check("focus_changed names the focused element", sent.some((e) => e.kind === "focus_changed" && e.title === "Email address"), JSON.stringify(sent));
await evaluate("__sent.length = 0; true");
await evaluate("document.getElementById('pw').focus(); document.getElementById('pw').dispatchEvent(new InputEvent('input', {bubbles:true})); true");
await new Promise((r) => setTimeout(r, 100));
check("password fields produce no events at all", (await evaluate("__sent.length")) === 0);
await run({ cmd: "watch", on: false });
await evaluate("__sent.length = 0; document.title = 'again'; true");
await new Promise((r) => setTimeout(r, 100));
check("watch(false) stops events", (await evaluate("__sent.length")) === 0);
check("an unknown command is unsupported", (await run({ cmd: "format_disk" })).err === "unsupported");

// ---- size guard ----
await evaluate(`document.body.insertAdjacentHTML('beforeend', '<ul id="big">' + Array.from({length: 5000}, (_, i) => '<li><a href="/p' + i + '">link number ' + i + ' with some words</a></li>').join('') + '</ul>'); true`);
const big = (await run({ cmd: "snapshot" })).ok;
const size = JSON.stringify(big).length;
check(`a 5000-link page still fits the 1 MiB native-message limit (${size} bytes)`, size < 1_000_000, String(size));
check("a truncated page says so", all(big).some((x) => /truncated/.test(x.value ?? "")));

console.log(failed === 0 ? "\nall checks passed" : `\n${failed} check(s) failed`);
process.exit(failed === 0 ? 0 : 1);
