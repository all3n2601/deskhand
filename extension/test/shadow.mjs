// R6.2 / R6.3: the page agent's open shadow DOM reach and its `wait_selector` command, in a real headless Chromium (DevTools protocol,
// no npm packages). The fixture (shadow.html) is made of web components with OPEN shadow roots (a sign-in form with a password in it,
// a card form with one component per field, nested components, a frame inside a root), one CLOSED root, a sandboxed frame and
// elements that appear later. The checks: the snapshot, the page text, the form list and a fill reach controls in open roots; the
// secret guard holds there; a closed root and a frame that cannot be entered are said so; `wait_selector` waits, and says what it saw.
//   node extension/test/shadow.mjs   -> exit 0 pass, 1 fail, 77 skipped (no Chromium/Node support)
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
const child = spawn(bin, ["--headless", "--no-sandbox", "--disable-gpu", "--window-size=1280,1024", `--user-data-dir=${profile}`, "--remote-debugging-port=0", "about:blank"], { stdio: ["ignore", "ignore", "pipe"] });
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

const { result: { targetId } } = await cdp("Target.createTarget", { url: pathToFileURL(join(here, "shadow.html")).href });
const { result: { sessionId } } = await cdp("Target.attachToTarget", { targetId, flatten: true });
await cdp("Runtime.enable", {}, sessionId);
await new Promise((r) => setTimeout(r, 300));

const evaluate = async (expression) => {
  const r = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, sessionId);
  if (r.result?.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails.exception?.description ?? r.result.exceptionDetails));
  return r.result.result.value;
};
await evaluate(`(globalThis.chrome ??= {}).runtime = { sendMessage: () => {} }; true`);
await evaluate(readFileSync(resolve(here, "../content.js"), "utf8"));


const run = (cmd) => evaluate(`Promise.resolve(__deskhand.run(${JSON.stringify(cmd)})).then(JSON.stringify)`).then(JSON.parse);
const all = (x) => [x, ...(x.children ?? []).flatMap(all)];
const snap = async () => (await run({ cmd: "snapshot" })).ok;
const find = (tree, role, title) => all(tree).find((x) => x.role === role && x.title === title);
const form = async () => (await run({ cmd: "form" })).ok;
const fieldNamed = (f, name) => f.fields.find((x) => x.name === name);
// a closed root as the browser tells an extension of it: the page keeps what it made, and the stand-in for the extension's own API
// (`chrome.dom.openOrClosedShadowRoot`) hands it out. Without that API no browser says anything about closed roots.
const withClosedApi = (on) => evaluate(on
  ? `chrome.dom = { openOrClosedShadowRoot: (el) => window.__closedRoots.get(el) ?? null }; true`
  : `delete chrome.dom; true`);

let failed = 0;
const check = (name, ok, extra = "") => { console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : "  " + extra}`); if (!ok) failed++; };

// ---- the snapshot reaches open shadow roots ----
await withClosedApi(true);
let tree = await snap();
check("a control of the light DOM is still listed", !!find(tree, "AXButton", "Light button"));
check("a button inside an open shadow root is listed, by its own name", !!find(tree, "AXButton", "Sign in now"));
check("a text field is listed with the label that sits next to it in the root", !!find(tree, "AXTextField", "User name"));
check("a component inside a component inside a component is reached", !!find(tree, "AXTextField", "City") && !!find(tree, "AXCheckBox", "Newsletter") && !!find(tree, "AXPopUpButton", "Plan"));
check("words that only a shadow root has are in the outline", all(tree).some((x) => x.role === "AXStaticText" && x.value === "Words only in the shadow"));
check("a slot shows what is slotted into it, once, and a named slot shows its own", all(tree).filter((x) => x.title === "Slotted help").length === 1 && all(tree).some((x) => x.value === "Slotted note"));
check("light DOM that no slot shows is not on the page, so not in the outline", !find(tree, "AXButton", "Slot nobody has") && !find(tree, "AXButton", "Hidden in shadow"));
const ids = all(tree).map((x) => x.id);
check("ids stay child-index paths and unique across roots", new Set(ids).size === ids.length && ids.every((i) => i === "" || /^\d+(\.\d+)*$/.test(i)));
check("a frame inside an open shadow root is entered like any other", !!find(tree, "AXButton", "In a frame in a shadow root"));

// ---- page text reaches them too ----
const text = (await run({ cmd: "text", links: true })).ok.text;
check("the page text reads words inside open roots and slotted words, and not what is hidden", text.includes("Words only in the shadow") && text.includes("Slotted note") && text.includes("Sign in now") && !text.includes("Hidden in shadow"), text);

// ---- the form list and a fill ----
let f = await form();
const city = fieldNamed(f, "City");
check("the form list has the controls in open roots, with their kinds and values", city?.kind === "text" && city.value === "Oslo" && fieldNamed(f, "Newsletter")?.kind === "checkbox" && fieldNamed(f, "Plan")?.kind === "select", JSON.stringify(f.fields.map((x) => x.name)));
let r = (await run({ cmd: "set", el: city.id, value: "Bergen" })).ok;
check("a fill into a field in an open root is written and read back", r?.verified === true && r.after === "Bergen", JSON.stringify(r));
const who = find(tree, "AXTextField", "User name");
r = (await run({ cmd: "set", el: who.id, value: "ada" })).ok;
const heard = await evaluate(`window.__heard`);
check("a fill into the sign-in component is verified, and its host hears the input event with the real target named", r?.verified === true && heard.includes("input:who"), JSON.stringify([r, heard]));
r = await run({ cmd: "set", el: fieldNamed(f, "Newsletter").id, value: "true" });
check("a checkbox in an open root is ticked", r.ok?.verified === true && (await evaluate(`document.getElementById("ship").shadowRoot.querySelector("addr-line").shadowRoot.getElementById("news").checked`)) === true, JSON.stringify(r));
r = await run({ cmd: "set", el: fieldNamed(f, "Plan").id, value: "Pro" });
check("a select in an open root takes an option by its label", r.ok?.verified === true, JSON.stringify(r));

// ---- the secret guard holds inside shadow roots ----
const pwNode = find(tree, "AXTextField", "Account password");
check("a password field in an open root is listed and its value is never read", !!pwNode && pwNode.value === undefined);
await evaluate(`document.getElementById("signin").shadowRoot.getElementById("pw").value = "hunter2-in-shadow"; true`);
tree = await snap();
f = await form();
check("... even once it holds something", !JSON.stringify(tree).includes("hunter2-in-shadow") && !JSON.stringify(f).includes("hunter2-in-shadow"));
for (const [name, why] of [["Account password", "a password field"], ["Code", "a one-time-code field"], ["Recovery code", "a field whose label says recovery code"]]) {
  const fi = fieldNamed(f, name);
  check(`${why} in an open root is listed as a secret and unsupported`, fi?.secret === true && !!fi.unsupported && fi.value === undefined, JSON.stringify(fi));
  r = await run({ cmd: "set", el: fi.id, value: "x" });
  check("... and a fill into it is refused", r.err === "unsupported", JSON.stringify(r));
}
check("... and nothing was written", (await evaluate(`document.getElementById("signin").shadowRoot.getElementById("pw").value`)) === "hunter2-in-shadow");
// a card form with a component per field: the number is a secret by its label, and so is a month input in another component beside it
const pay = f.fields.filter((x) => /Card number|Month|Security code/.test(x.name));
check("a card number, a security code and an expiry month, each alone in its own root, are all secrets", pay.length === 3 && pay.every((x) => x.secret === true && !!x.unsupported), JSON.stringify(pay));
r = await run({ cmd: "set", el: pay.find((x) => /Month/.test(x.name)).id, value: "2030-01" });
check("a fill into the expiry month is refused", r.err === "unsupported", JSON.stringify(r));
// the same month input with no card anywhere near it is an ordinary date field
await evaluate(`{ document.getElementById("pay").remove(); const c = document.createElement("div"); c.id = "birth"; c.attachShadow({ mode: "open" }).innerHTML = '<label>Month of birth <input type="month"></label>'; document.body.append(c); } true`);
f = await form();
const bm = fieldNamed(f, "Month of birth");
check("a month input alone in a root with no card on the page is not taken for a secret", !!bm && !bm.secret, JSON.stringify(bm));
await evaluate(`document.getElementById("birth").remove(); true`);

// ---- what cannot be reached says so ----
tree = await snap();
check("a closed shadow root is marked in the outline, and nothing inside it is", all(tree).some((x) => x.role === "AXGroup" && /closed shadow root/.test(x.title ?? "")) && !find(tree, "AXTextField", "Closed secret") && !find(tree, "AXButton", "Closed Shadow Only"));
f = await form();
const closed = f.fields.find((x) => /closed shadow root/.test(x.unsupported ?? ""));
check("the form list says it as a field marked unsupported", !!closed && closed.kind === "custom", JSON.stringify(f.fields.map((x) => [x.name, x.unsupported])));
r = await run({ cmd: "set", el: closed.id, value: "x" });
check("a fill into it is refused", r.err === "unsupported", JSON.stringify(r));
check("the page text says a closed root was not read", (await run({ cmd: "text" })).ok.text.includes("closed shadow root"));
const note = all(tree).filter((x) => x.role === "AXStaticText" && /not entered/.test(x.value ?? ""));
check("the sandboxed frame is said not to be entered, after everything else (no id moves)", note.length === 1 && /1 frame not entered/.test(note[0].value) && tree.children.at(-1).id === note[0].id, JSON.stringify(note));
check("the form list counts it too", f.frames === 1, String(f.frames));
await withClosedApi(false);
tree = await snap();
check("where the browser cannot say, no closed root is claimed", !all(tree).some((x) => /closed shadow root/.test(x.title ?? "")));
await withClosedApi(true);

// ---- element_at ----
const at = async (sel) => run({ cmd: "at", ...(JSON.parse(await evaluate(`(() => { const e = ${sel}; e.scrollIntoView(); const r = e.getBoundingClientRect(); return JSON.stringify({ x: Math.round(r.left + 3), y: Math.round(r.top + 3) }); })()`))) });
tree = await snap();
r = await at(`document.getElementById("signin").shadowRoot.getElementById("go")`);
check("a point on a button in an open root names that button, with the id the outline gave it", r.ok?.title === "Sign in now" && r.ok.id === find(tree, "AXButton", "Sign in now").id, JSON.stringify(r));
r = await at(`document.getElementById("closed")`);
check("a point where a closed root paints is refused, not answered with something around the host", r.err === "unsupported" || r.err === "not_found", JSON.stringify(r));

// ---- wait_selector ----
const wait = (selector, wait_ms) => run({ cmd: "wait_selector", selector, wait_ms });
const timed = async (selector, wait_ms) => { const t = Date.now(); const x = await wait(selector, wait_ms); return { x, ms: Date.now() - t }; };
let w = await timed("#light", 2000);
check("a selector that matches at once answers at once", w.x.ok?.visible === 1 && w.x.ok.hidden === 0 && w.ms < 400, JSON.stringify(w));
w = await timed("button", 0);
check("buttons in open roots count, as the page shows them: the light one, a slotted one and the sign-in button are visible; the one no slot shows and the one in a hidden block are counted as hidden", w.x.ok?.visible === 3 && w.x.ok.hidden === 2, JSON.stringify(w));
await evaluate(`setTimeout(() => { document.getElementById("late-area").innerHTML = '<button id="late-one" style="width:50px;height:20px">Late button</button>'; }, 350); true`);
w = await timed("#late-one", 2500);
check("it waits for an element that is added later, and answers as soon as it is there", w.x.ok?.visible === 1 && w.ms >= 250 && w.ms < 1500 && w.x.ok.waited_ms >= 250, JSON.stringify(w));
await evaluate(`setTimeout(() => { document.getElementById("late-box").shadowRoot.innerHTML = '<button id="late-two" style="width:50px;height:20px">Late in shadow</button>'; }, 350); true`);
w = await timed("#late-two", 2500);
check("... also one added inside an open shadow root", w.x.ok?.visible === 1 && w.ms < 1500, JSON.stringify(w));
await evaluate(`setTimeout(window.showToggle, 350); true`);
w = await timed("#toggle", 2500);
check("... also one that was there and is shown by a style change", w.x.ok?.visible === 1 && w.ms < 1500, JSON.stringify(w));
w = await timed("#never-shown", 600);
check("an element that exists but stays hidden times out and says how many were hidden, not visible", w.x.ok?.visible === 0 && w.x.ok.hidden === 1 && w.ms >= 550 && w.ms < 1500, JSON.stringify(w));
w = await timed("#no-such-thing", 500);
check("an element that never comes times out at the limit with nothing seen", w.x.ok?.visible === 0 && w.x.ok.hidden === 0 && w.ms >= 450 && w.ms < 1500, JSON.stringify(w));
w = await timed("#no-such-thing", 0);
check("0 looks once and answers at once", w.x.ok?.visible === 0 && w.ms < 300, JSON.stringify(w));
w = await timed("#no-such-thing", 600000);
check("a wait is bounded to one slice whatever it is asked for", w.x.ok?.visible === 0 && w.ms < 5000, JSON.stringify(w));
for (const bad of ["", "div[", ")(", "a b >> c", "x".repeat(2001)]) {
  const e = await wait(bad, 100);
  check(`a selector that is not valid CSS (${JSON.stringify(bad.slice(0, 12))}) is refused as invalid_input`, e.err === "invalid_input", JSON.stringify(e));
}
w = await wait("#pw", 0);
check("a secret field is never counted: a selector cannot be used to test it", w.ok?.visible === 0 && w.ok.hidden === 0, JSON.stringify(w));
w = await wait("sign-in input[type=password]", 0);
check("...whatever the selector names about it", w.ok?.visible === 0 && w.ok.hidden === 0, JSON.stringify(w));
for (const probe of ["form:has(input[value^=a])", "input[value^=a] + button", "input[ VALUE *= 'a' ] ~ *", ":is(input[value$=z])", "input[\\76 alue^=a]", "input[type=password][value]", "input[/*]*/value^=a] + button", "input[title=\"]\"][value^=a] + button", "input[/**/ value^=a]"]) {
  w = await wait(probe, 0);
  check(`a selector that could read a value is refused (${probe})`, w.err === "invalid_input", JSON.stringify(w));
}
const keys = Object.keys((await wait("#light", 0)).ok).sort().join(",");
check("the answer is counts only: no text, no names, no values of the page", keys === "hidden,visible,waited_ms", keys);
r = await run({ cmd: "wait_selector", selector: "#light", wait_ms: 0, expect_url: "https://elsewhere.test/" });
check("for a page other than the one the daemon judged it answers not_found, as every command does", r.err === "not_found", JSON.stringify(r));

// ---- big pages stay fast ----
await evaluate(`{ const box = document.createElement("div"); box.id = "many"; for (let i = 0; i < 140; i++) { const h = document.createElement("div"); h.attachShadow({ mode: "open" }).innerHTML = '<label>Month ' + i + ' <input type="month"></label><label>Name ' + i + ' <input type="text"></label><button>Go ' + i + '</button>'; box.append(h); } document.body.append(box); } true`);
let ms = await evaluate(`(() => { const t = performance.now(); __deskhand.run({ cmd: "form" }); return performance.now() - t; })()`);
check(`140 components with a month, a text field and a button each: the form list takes well under a second (${Math.round(ms)} ms)`, ms < 1000);
ms = await evaluate(`(() => { const t = performance.now(); __deskhand.run({ cmd: "snapshot" }); return performance.now() - t; })()`);
check(`... and so does the snapshot (${Math.round(ms)} ms)`, ms < 1000);
f = await form();
check("... and none of those months is a card expiry (no card is anywhere near)", f.fields.filter((x) => /^Month \d+$/.test(x.name)).length === 140 && f.fields.filter((x) => /^Month \d+$/.test(x.name)).every((x) => !x.secret));

console.log(failed === 0 ? "\nall checks passed" : `\n${failed} check(s) failed`);
process.exit(failed === 0 ? 0 : 1);
