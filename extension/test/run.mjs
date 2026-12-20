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

const run = (cmd) => evaluate(`Promise.resolve(__deskhand.run(${JSON.stringify(cmd)})).then(JSON.stringify)`).then(JSON.parse);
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

// ---- page text ----
const read = (await run({ cmd: "text", links: true })).ok;
const lines = read.text.split("\n");
check("page text has the heading marked with #, and the plain text", lines.includes("# Sign up") && lines.some((l) => l.includes("Some plain text that is not interactive.")), read.text.slice(0, 300));
check("page text reads links and buttons as words", lines.some((l) => l.includes("Home")) && lines.some((l) => l.includes("Create account")));
check("page text leaves out hidden elements, scripts and frames", !/Secret admin|Invisible|Aria hidden|Hidden link|in a frame/.test(read.text), read.text);
check("page text never carries a field's value, a password's included", !read.text.includes("hunter2") && !read.text.includes("a@b.c"), read.text);
await evaluate(`document.body.insertAdjacentHTML("beforeend", '<table id="t"><tr><td>Plan</td><td>Pro<span hidden> SECRETCELL</span><script>var CELLSCRIPT = 1</script><input value="CELLVALUE"></td></tr></table>'); true`);
const table = (await run({ cmd: "text" })).ok.text;
check("a table row reads its visible cell words only", table.split("\n").includes("Plan | Pro") && !/SECRETCELL|CELLSCRIPT|CELLVALUE/.test(table), table);
await evaluate(`document.getElementById("t").remove(); true`);
await evaluate(`document.body.insertAdjacentHTML("beforeend", '<div id="shapes"><pre>line one\\n  line two</pre><ul><li><p>loose item</p></li><li></li></ul><nav><a style="display:block" href="https://example.test/a">Alpha</a><a style="display:block" href="https://example.test/b">Beta</a></nav><svg><style>.svgstyle{}</style><text>svg label</text></svg><h3></h3><p>after</p><a href="https://example.test/c">Gamma <span hidden>HIDDENLINK</span></a></div>'); true`);
const shapes = (await run({ cmd: "text", links: true })).ok;
const sl = shapes.text.split("\n");
check("preformatted text keeps its line breaks", sl.includes("line one") && sl.includes("  line two"), shapes.text);
check("a list item whose words sit in a paragraph keeps its mark on the words, no bare marks", sl.includes("- loose item") && !sl.some((l) => /^(-|#+)$/.test(l)), shapes.text);
check("links laid out as blocks are separate lines", sl.includes("Alpha") && sl.includes("Beta"), shapes.text);
check("svg style text is not page text", !shapes.text.includes("svgstyle"), shapes.text);
check("link text leaves out hidden words", shapes.links.some((l) => l.text === "Gamma") && !JSON.stringify(shapes.links).includes("HIDDENLINK"), JSON.stringify(shapes.links));
await evaluate(`document.getElementById("shapes").remove(); true`);
await evaluate(`document.body.insertAdjacentHTML("beforeend", '<div id="big"></div>'); const big = document.getElementById("big"); for (let i = 0; i < 6000; i++) { const p = document.createElement("p"); p.textContent = "x".repeat(100) + i; big.appendChild(p); } true`);
const bigText = (await run({ cmd: "text" })).ok;
check("a page longer than the limit says it was cut", bigText.truncated === true && bigText.text.length <= 400000, String(bigText.text.length));
await evaluate(`document.getElementById("big").remove(); let d = document.createElement("div"); d.id = "deep"; let c = d; for (let i = 0; i < 60; i++) { const n = document.createElement("div"); c.appendChild(n); c = n; } c.textContent = "DEEPWORDS"; document.body.appendChild(d); true`);
const deep = (await run({ cmd: "text" })).ok;
check("words nested deeper than the walk goes are reported as cut, not silently lost", deep.truncated === true && !deep.text.includes("DEEPWORDS"), String(deep.truncated));
await evaluate(`document.getElementById("deep").remove(); true`);
check("page text names the page", read.title === "deskhand fixture" && read.url.endsWith("page.html") && read.truncated === false);
await evaluate(`document.body.insertAdjacentHTML("beforeend", '<a href="https://example.test/docs">Docs</a><a href="javascript:alert(1)">Script</a><div hidden><a href="https://example.test/h">Hidden doc</a></div>'); true`);
const withLinks = (await run({ cmd: "text", links: true })).ok.links;
check("links are listed on request: web addresses only, hidden ones not", withLinks.some((l) => l.text === "Docs" && l.href === "https://example.test/docs") && !withLinks.some((l) => /Script|Hidden/.test(l.text)), JSON.stringify(withLinks));
await evaluate(`[...document.body.querySelectorAll('a[href^="https://example.test"],a[href^="javascript"]')].forEach((a) => a.closest("[hidden]") ? a.closest("[hidden]").remove() : a.remove()); true`);
check("links are not listed unless asked", (await run({ cmd: "text" })).ok.links.length === 0);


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


// ---- fill, select, checkboxes, hover, focus, keys ----
const snap3 = (await run({ cmd: "snapshot" })).ok;
const id3 = (role, title) => findNode(snap3, role, title).id;
const pageLog = async () => JSON.parse(await evaluate("JSON.stringify(window.log)"));
const valueOfId = (domId) => evaluate(`document.getElementById(${JSON.stringify(domId)}).value`);
const set = (role, title, value, extra = {}) => run({ cmd: "set", el: id3(role, title), value, ...extra });

// text input: replace, not append
await run({ cmd: "append", el: id3("AXTextField", "Mail field"), text: "first@x.test" });
r = await set("AXTextField", "Mail field", "second@x.test");
check("fill replaces the old value and reads it back", r.ok?.before === "first@x.test" && r.ok?.after === "second@x.test" && r.ok?.verified === true && r.ok?.kind === "text", JSON.stringify(r));
check("fill leaves exactly the new value in the page", (await valueOfId("mail")) === "second@x.test");
check("fill fires input (not just sets the value)", (await pageLog()).includes("mail-input:insertReplacementText"));
r = await set("AXTextField", "Mail field", "");
check("fill with empty text clears the field, verified", r.ok?.after === "" && r.ok?.verified === true, JSON.stringify(r));
r = await set("AXTextField", "Mail field", "not an address\nwith a newline");
check("a value the field sanitises is reported as not verified", r.ok?.verified === false, JSON.stringify(r));
r = await set("AXTextField", "Seats", "abc");
check("a number field that rejects the text is not verified", r.ok?.verified === false && r.ok?.after === "", JSON.stringify(r));
r = await set("AXTextField", "Seats", "12");
check("a number field takes a number", r.ok?.verified === true && (await valueOfId("num")) === "12", JSON.stringify(r));
r = await set("AXTextField", "Reverting field", "changed");
check("a field that reverts the value inside its input handler is not verified", r.ok?.verified === false && r.ok?.after === "orig", JSON.stringify(r));
r = await set("AXTextField", "Late reverting field", "changed");
check("a field that reverts a few ms later is caught by the second read", r.ok?.verified === false && r.ok?.after === "orig", JSON.stringify(r));
check("a multi-line textarea is replaced whole", (await set("AXTextArea", "Notes area", "new text\nline two")).ok?.after === "new text\nline two" && (await valueOfId("area")) === "new text\nline two");
r = await set("AXTextArea", "Notes", "rich replaced");
check("fill replaces a contenteditable", r.ok?.after === "rich replaced" && r.ok?.verified === true && r.ok?.kind === "rich text", JSON.stringify(r));
r = await set("AXTextField", "Locked field", "x");
check("fill refuses a read-only field", r.err === "unsupported");
r = await set("AXTextField", "Disabled field", "x");
check("fill refuses a disabled field and changes nothing", r.err === "unsupported" && (await valueOfId("disabled-in")) === "d");
const pw3 = findNode(snap3, "AXTextField", "Password");
check("fill refuses a password field and leaves it alone", (await run({ cmd: "set", el: pw3.id, value: "x" })).err === "unsupported" && (await valueOfId("pw")) === "hunter2-secret");
check("fill refuses the second password field too", (await set("AXTextField", "Second password", "x")).err === "unsupported" && (await valueOfId("pw2")) === "");
check("fill on a button is unsupported", (await set("AXButton", "Fake button", "x")).err === "unsupported");
check("fill on a stale id is not_found", (await run({ cmd: "set", el: "99.99", value: "x" })).err === "not_found");
const nameBefore = await valueOfId("name");
check("fill meant for another address is refused and writes nothing", (await set("AXTextField", "Full name", "ZZZ", { expect_url: "https://other.test/" })).err === "not_found" && (await valueOfId("name")) === nameBefore);

// checkboxes and radios
r = await set("AXCheckBox", "I agree", "true");
check("fill checks an unchecked box, verified", r.ok?.before === "false" && r.ok?.after === "true" && r.ok?.verified === true && r.ok?.kind === "checkbox", JSON.stringify(r));
r = await set("AXCheckBox", "I agree", "true");
check("filling true on a checked box changes nothing and is still verified", r.ok?.after === "true" && r.ok?.verified === true);
r = await set("AXCheckBox", "Newsletter", "false");
check("fill unchecks a checked box and the page sees the change event", r.ok?.after === "false" && r.ok?.verified === true && (await pageLog()).includes("news:false"), JSON.stringify(r));
r = await set("AXCheckBox", "Newsletter", "False ");
check("true and false are read without regard to case or spaces", r.ok?.verified === true && r.ok?.after === "false");
check("a checkbox only takes true or false", (await set("AXCheckBox", "Newsletter", "maybe")).err === "invalid_input");
r = await set("AXCheckBox", "Blocked box", "true");
check("a box whose click the page cancels is not verified", r.ok?.verified === false && r.ok?.after === "false", JSON.stringify(r));
r = await set("AXRadioButton", "Radio A", "true");
check("fill chooses a radio button", r.ok?.verified === true && (await evaluate("document.getElementById('ra').checked && !document.getElementById('rb').checked")), JSON.stringify(r));
check("a radio cannot be unchecked", (await set("AXRadioButton", "Radio A", "false")).err === "unsupported");

// selects
r = await set("AXPopUpButton", "Plan", "Free");
check("select by visible label, read back", r.ok?.before === "Pro" && r.ok?.after === "Free" && r.ok?.verified === true && r.ok?.kind === "select", JSON.stringify(r));
check("select fires change", (await evaluate("document.getElementById('plan').value")) === "Free");
r = await set("AXPopUpButton", "Duplicates", "d");
check("select by option value when no label matches", r.ok?.after === "Unique" && r.ok?.verified === true && (await pageLog()).includes("sel:dup:d"), JSON.stringify(r));
check("a label shared by two options is ambiguous, not guessed", (await set("AXPopUpButton", "Duplicates", "Same")).err === "invalid_input");
check("an option that does not exist is invalid_input", (await set("AXPopUpButton", "Duplicates", "Nope")).err === "invalid_input");
check("a disabled option is refused", (await set("AXPopUpButton", "Duplicates", "Off")).err === "unsupported");
check("a multiple select refuses what is neither a name nor a list of names", (await set("AXPopUpButton", "Multi", "nope")).err === "invalid_input" && (await set("AXPopUpButton", "Multi", "{}")).err === "invalid_input" && (await set("AXPopUpButton", "Multi", "[]")).err === "invalid_input" && (await set("AXPopUpButton", "Multi", "[1]")).err === "invalid_input");
const multiSel = () => evaluate("[...document.getElementById('multi').selectedOptions].filter((o) => o.text !== 'keep').map((o) => o.text).join()");
const keepSel = () => evaluate("[...document.getElementById('multi').options].find((o) => o.text === 'keep').selected");
r = await set("AXPopUpButton", "Multi", '["x","z"]');
check("a multiple select ends up with exactly the options named, read back", r.ok?.verified === true && r.ok?.kind === "multiple select" && r.ok?.before === "keep" && r.ok?.after === "x, z, keep" && (await multiSel()) === "x,z", JSON.stringify(r));
check("the page sees change once", (await pageLog()).filter((l) => l.startsWith("sel:multi")).length === 1);
r = await set("AXPopUpButton", "Multi", '["y"]');
check("a second fill replaces the choice, not adds to it", r.ok?.before === "x, z, keep" && r.ok?.after === "y, keep" && (await multiSel()) === "y", JSON.stringify(r));
// from "y" chosen, every refused list names an option that is not chosen (x or z) first: if it were applied before the refusal it would show
check("an option that does not exist, or is named twice, is refused and nothing changes", (await set("AXPopUpButton", "Multi", '["x","nope"]')).err === "invalid_input" && (await set("AXPopUpButton", "Multi", '["z","z"]')).err === "invalid_input" && (await set("AXPopUpButton", "Multi", '["x","X"]')).err === "invalid_input" && (await multiSel()) === "y");
check("a disabled option, alone or in a disabled group, is refused and nothing changes", (await set("AXPopUpButton", "Multi", '["x","w"]')).err === "unsupported" && (await set("AXPopUpButton", "Multi", '["x","g"]')).err === "unsupported" && (await multiSel()) === "y");
check("a locked, preselected option stays as it is through a fill", (await keepSel()) === true);
check("one name that is not a list chooses just that option", (await set("AXPopUpButton", "Multi", "x")).ok?.verified === true && (await multiSel()) === "x");
check("an option can be chosen by its value too", (await set("AXPopUpButton", "Multi", '["x"]')).ok?.verified === true);
await evaluate("document.getElementById('multi').addEventListener('change', (e) => { e.target.options[0].selected = false; }, { once: true }); true");
r = await set("AXPopUpButton", "Multi", '["x","y"]');
check("a page that undoes part of the choice is reported as not verified", r.ok?.verified === false && r.ok?.after === "y, keep", JSON.stringify(r));
check("a list of 101 options is refused", (await set("AXPopUpButton", "Multi", JSON.stringify(Array.from({ length: 101 }, (_, i) => "o" + i)))).err === "invalid_input");
check("the refused selects were left as they were", (await evaluate("document.getElementById('dup').value")) === "d");

// hover
const hovTarget = id3("AXButton", "Hover target");
const beforeHover = (await pageLog()).length;
r = await run({ cmd: "hover", el: hovTarget });
const hovLog = (await pageLog()).slice(beforeHover).filter((x) => x.startsWith("hov:"));
check("hover dispatches pointer and mouse over/enter/move events", ["pointerover", "pointerenter", "mouseover", "mouseenter", "pointermove", "mousemove"].every((t) => hovLog.some((x) => x.startsWith(`hov:${t}:`))), JSON.stringify(hovLog));
check("hover events are honestly untrusted and never click", hovLog.every((x) => x.endsWith(":false")) && !hovLog.some((x) => x.startsWith("hov:click")), JSON.stringify(hovLog));
check("hover on a stale id is not_found", (await run({ cmd: "hover", el: "99.99" })).err === "not_found");

// focus and keys
r = await run({ cmd: "focus", el: id3("AXTextField", "Key sink") });
check("focus moves focus and says so", r.ok?.verified === true && (await evaluate("document.activeElement.id")) === "keys", JSON.stringify(r));
const keyStart = (await pageLog()).length;
const press = (key, code, key_code, mods = {}, text_key = false) => run({ cmd: "key", key: { key, code, key_code, ...mods }, text_key });
r = await press("a", "KeyA", 65, {}, true);
let keyLog = (await pageLog()).slice(keyStart);
check("a character key sends keydown, keypress, keyup to the focused element, all untrusted", ["keydown:a:KeyA:65::false", "keypress:a:KeyA:97::false", "keyup:a:KeyA:65::false"].every((x) => keyLog.includes(x)), JSON.stringify(keyLog));
check("and types nothing (a synthetic key has no default action)", (await valueOfId("keys")) === "" && r.ok?.default_prevented === false, JSON.stringify(r));
check("the answer names the focused element but not its value", /AXTextField Key sink/.test(r.ok?.target ?? ""), JSON.stringify(r));
const k2 = (await pageLog()).length;
await press("Enter", "Enter", 13);
await press("ArrowLeft", "ArrowLeft", 37, { ctrl: true, shift: true });
keyLog = (await pageLog()).slice(k2);
check("Enter sends keypress too, an arrow key does not", keyLog.includes("keypress:Enter:Enter:13::false") && !keyLog.some((x) => x.startsWith("keypress:ArrowLeft")), JSON.stringify(keyLog));
check("modifiers are set on the event", keyLog.includes("keydown:ArrowLeft:ArrowLeft:37:cs:false"), JSON.stringify(keyLog));
await press("c", "KeyC", 67, { meta: true });
check("a shortcut with cmd sends no keypress", !(await pageLog()).slice(k2).some((x) => x.startsWith("keypress:c")) && (await pageLog()).includes("keydown:c:KeyC:67:m:false"));
check("Enter in a text field does not submit its form (no default action)", !(await pageLog()).includes("f2-submit"));
await run({ cmd: "focus", el: id3("AXTextField", "Key refuser") });
const k3 = (await pageLog()).length;
r = await press("x", "KeyX", 88, {}, true);
keyLog = (await pageLog()).slice(k3);
check("a handler that cancels keydown stops keypress, and the answer says so", keyLog.includes("nk-keydown:x") && !keyLog.includes("nk-keypress:x") && keyLog.includes("nk-keyup:x") && r.ok?.default_prevented === true, JSON.stringify([keyLog, r]));
await run({ cmd: "focus", el: id3("AXTextField", "Second password") });
const k4 = (await pageLog()).length;
check("a character is refused when a password field has focus, and no event reaches it", (await press("p", "KeyP", 80, {}, true)).err === "unsupported" && !(await pageLog()).slice(k4).some((x) => x.startsWith("pw-")));
check("a non-text key (Escape) is allowed in a password field", (await press("Escape", "Escape", 27)).ok !== undefined && (await pageLog()).slice(k4).includes("pw-keydown"));
check("a key with no name is invalid_input", (await run({ cmd: "key", key: {} })).err === "invalid_input");
check("a key meant for another address is refused", (await run({ cmd: "key", key: { key: "a", code: "KeyA", key_code: 65 }, expect_url: "https://other.test/" })).err === "not_found");
await evaluate("document.activeElement.blur(); true");
check("with nothing focused, the key goes to the page body", (await press("Escape", "Escape", 27)).ok?.target === "body");
r = await run({ cmd: "scroll", el: id3("AXButton", "Hover target") });
check("scroll into view is accepted and says it is not read back", r.ok?.verified === false, JSON.stringify(r));

// ---- form listing ----
const formOf = (await run({ cmd: "form" })).ok;
const fld = (name, kind) => formOf.fields.find((f) => f.name === name && (kind === undefined || f.kind === kind));
check("the form lists the page's fields with the page's title and address", formOf.title === (await evaluate("document.title")) && formOf.url.endsWith("page.html") && formOf.fields.length > 10 && formOf.truncated === false, JSON.stringify(formOf).slice(0, 200));
check("a label is the name, kept apart from the value", fld("Full name")?.kind === "text" && fld("Full name")?.value === (await valueOfId("name")) && fld("Email address")?.value === "a@b.c" && fld("Email address")?.kind === "email");
check("buttons, links and other controls are not fields", !formOf.fields.some((f) => ["Create account", "Go", "Fake button", "Home"].includes(f.name)));
check("a hidden input and a hidden element are not listed, nor its value", !JSON.stringify(formOf).includes("HIDDENTOKEN") && !formOf.fields.some((f) => /Secret admin|Invisible/.test(f.name)));
check("a password is listed as a secret, with no value and no way to fill it", fld("Password")?.secret === true && fld("Password")?.value === undefined && !!fld("Password")?.unsupported && !JSON.stringify(formOf).includes("hunter2"));
check("a one-time code and a card number are secrets too", fld("Verification code")?.secret === true && fld("Card number")?.secret === true && !JSON.stringify(formOf).includes("424242") && !JSON.stringify(formOf).includes("4111111111111111"));
check("fill refuses a one-time code and a card number", (await run({ cmd: "set", el: fld("Verification code").id, value: "1" })).err === "unsupported" && (await run({ cmd: "set", el: fld("Card number").id, value: "1" })).err === "unsupported" && (await valueOfId("otp")) === "424242");
check("a card select is a secret too: no options, not filled", fld("Expiry month")?.secret === true && fld("Expiry month")?.options === undefined && (await run({ cmd: "set", el: fld("Expiry month").id, value: "02" })).err === "unsupported" && (await evaluate("document.getElementById('ccm').value")) === "01");
check("what the page says is wrong with a secret never reaches the list", !JSON.stringify(formOf).includes("Summer2024") && fld("Password")?.validation === undefined && fld("Password")?.invalid === undefined, JSON.stringify(fld("Password")));
check("a control inside a disabled fieldset is not editable and is not filled", fld("Fieldset field")?.editable === false && (await run({ cmd: "set", el: fld("Fieldset field").id, value: "q" })).err === "unsupported" && (await valueOfId("fs")) === "z");
check("a required field says so", fld("Required name")?.required === true && fld("Pattern field")?.required === undefined);
check("a field that fails its own rules is invalid, with the browser's message", fld("Pattern field")?.invalid === true && /match|format|pattern/i.test(fld("Pattern field")?.validation ?? "") && fld("Required name")?.invalid === true, JSON.stringify(fld("Pattern field")));
check("aria-invalid counts as invalid", fld("Aria invalid field")?.invalid === true);
check("a valid field is not marked invalid", fld("Full name")?.invalid === undefined);
check("a select lists its options and the chosen one", fld("Size")?.kind === "select" && fld("Size")?.value === "Medium" && JSON.stringify(fld("Size")?.options) === JSON.stringify([{ value: "s", label: "Small" }, { value: "m", label: "Medium", selected: true }, { value: "x", label: "Huge", disabled: true }]), JSON.stringify(fld("Size")));
check("a multiple select is listed with what is chosen and can be filled", fld("Multi")?.multiple === true && fld("Multi")?.unsupported === undefined && fld("Multi")?.value === (await evaluate("[...document.getElementById('multi').selectedOptions].map((o) => o.text).join(', ')")) && fld("Multi")?.options.filter((o) => o.selected).map((o) => o.label).join() === (await evaluate("[...document.getElementById('multi').selectedOptions].map((o) => o.text).join()")) && fld("Multi")?.options.find((o) => o.label === "w")?.disabled === true && fld("Multi")?.options.find((o) => o.label === "g")?.disabled === true, JSON.stringify(fld("Multi")));
check("checkboxes carry their checked state as it is now", fld("I agree")?.checked === (await evaluate("document.getElementById('agree').checked")) && fld("Newsletter", "checkbox")?.checked === (await evaluate("document.getElementById('news').checked")));
check("a radio carries its option, its group and checked", fld("Red")?.option === "Red" && fld("Red")?.group === "color" && fld("Red")?.checked === false && fld("Blue")?.checked === true);
check("a read-only or disabled field is not editable", fld("Locked field")?.editable === false && fld("Off field")?.editable === false && fld("Full name")?.editable === undefined);
check("a file input is listed, not filled, without a value", fld("Resume")?.kind === "file" && !!fld("Resume")?.unsupported && fld("Resume")?.value === undefined);
check("a type the fill does not write is marked", fld("Start date")?.kind === "date" && /date/.test(fld("Start date")?.unsupported ?? ""));
check("a custom widget is listed as one, to be clicked", fld("Custom combo")?.kind === "custom" && /custom widget/.test(fld("Custom combo")?.unsupported ?? ""));
check("a contenteditable is a rich text field with its words", fld("Notes", "rich text")?.value !== undefined && fld("Notes", "rich text")?.kind === "rich text");
check("textarea has its value", fld("Notes area")?.kind === "textarea");
const snapNow = (await run({ cmd: "snapshot" })).ok;
const nodeById = (n, id) => all(n).find((x) => x.id === id);
check("every listed field's id names the same element in a snapshot taken now", formOf.fields.every((f) => { const n = nodeById(snapNow, f.id); return n && (n.title ?? "") === f.name; }), formOf.fields.filter((f) => (nodeById(snapNow, f.id)?.title ?? "") !== f.name).map((f) => f.id + ":" + f.name).join(","));
await evaluate(`document.body.insertAdjacentHTML("beforeend", '<div id="manyf"></div>'); for (let i = 0; i < 400; i++) { const e = document.createElement("input"); e.setAttribute("aria-label", "bulk " + i); document.getElementById("manyf").appendChild(e); } true`);
const many = (await run({ cmd: "form" })).ok;
check("more fields than the list holds says it was cut", many.fields.length === 300 && many.truncated === true, `${many.fields.length} ${many.truncated}`);
await evaluate(`document.getElementById("manyf").remove(); true`);
check("a form for another address is refused", (await run({ cmd: "form", expect_url: "https://other.test/" })).err === "not_found");
await evaluate(`{ const top = document.createElement("div"); top.id = "deepf"; let cur = top; for (let k = 0; k < 60; k++) { const n = document.createElement("div"); cur.appendChild(n); cur = n; } const inp = document.createElement("input"); inp.setAttribute("aria-label", "buried"); cur.appendChild(inp); document.body.appendChild(top); } true`);
const buried = (await run({ cmd: "form" })).ok;
check("a field nested deeper than the walk goes is not listed, and the list says it may be incomplete", !buried.fields.some((f) => f.name === "buried") && buried.truncated === true);
await evaluate(`document.getElementById("deepf").remove(); true`);
check("the form counts the page's frames without entering them", formOf.frames === 1);

// ---- size guard ----
await evaluate(`document.body.insertAdjacentHTML('beforeend', '<ul id="big">' + Array.from({length: 5000}, (_, i) => '<li><a href="/p' + i + '">link number ' + i + ' with some words</a></li>').join('') + '</ul>'); true`);
const big = (await run({ cmd: "snapshot" })).ok;
const size = JSON.stringify(big).length;
check(`a 5000-link page still fits the 1 MiB native-message limit (${size} bytes)`, size < 1_000_000, String(size));
check("a truncated page says so", all(big).some((x) => /truncated/.test(x.value ?? "")));

console.log(failed === 0 ? "\nall checks passed" : `\n${failed} check(s) failed`);
process.exit(failed === 0 ? 0 : 1);
