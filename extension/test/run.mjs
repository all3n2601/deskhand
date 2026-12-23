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
// A fixed window size: the checks place things by coordinates, and the default window differs between the
// headless shell and full Chrome in headless mode (where some fixtures fell outside the viewport).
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
check("a same-origin iframe is entered, under a node of its own", !!findNode(snap, "AXButton", "in a frame") && nodes.some((x) => x.role === "AXGroup" && /^frame/.test(x.title ?? "") && all(x).some((c) => c.title === "in a frame")));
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
// what the fill refuses as a secret is listed as one and its value never read: a field masked with CSS and labelled plainly,
// and one whose label says PIN (the fill's own judge, `secretLike`, not only the markup); a snapshot never reads it either
await evaluate(`document.body.insertAdjacentHTML("beforeend", '<div id="likes"><input id="masked" aria-label="Access" value="MASKEDVALUE" style="-webkit-text-security: disc"><label for="pinny">Your PIN</label><input id="pinny" value="PINVALUE"><form id="ra"><input type="radio" name="tier" aria-label="Tier A1"><input type="radio" name="tier" aria-label="Tier A2"></form><form id="rb"><input type="radio" name="tier" aria-label="Tier B1"></form><input type="radio" name="tier" aria-label="Tier loose"></div>'); true`);
{
  const likes = (await run({ cmd: "form" })).ok;
  const lf = (name) => likes.fields.find((f) => f.name === name);
  check("a masked or PIN-labelled text field is listed as a secret, with no value", lf("Access")?.secret === true && lf("Access")?.value === undefined && lf("Your PIN")?.secret === true && lf("Your PIN")?.value === undefined && !JSON.stringify(likes).includes("MASKEDVALUE") && !JSON.stringify(likes).includes("PINVALUE"), JSON.stringify([lf("Access"), lf("Your PIN")]));
  const sn = JSON.stringify((await run({ cmd: "snapshot" })).ok);
  check("and a snapshot never reads its value", !sn.includes("MASKEDVALUE") && !sn.includes("PINVALUE"));
  const [a1, a2, b1, loose] = ["Tier A1", "Tier A2", "Tier B1", "Tier loose"].map(lf);
  check("a radio says which form its group is in: one key per form, another outside any form", !!a1?.form && a1.form === a2?.form && a1.form !== b1?.form && !!b1?.form && !!loose?.form && loose.form !== a1.form && loose.form !== b1.form && a1.group === "tier" && b1.group === "tier", JSON.stringify([a1, a2, b1, loose]));
  check("the radios of one group share a key", fld("Red")?.form !== undefined && fld("Red")?.form === fld("Blue")?.form);
}
await evaluate(`document.getElementById("likes").remove(); true`);
check("a read-only or disabled field is not editable", fld("Locked field")?.editable === false && fld("Off field")?.editable === false && fld("Full name")?.editable === undefined);
check("a file input is listed, not filled, without a value", fld("Resume")?.kind === "file" && !!fld("Resume")?.unsupported && fld("Resume")?.value === undefined);
check("a date input is listed with its ISO value, and is one the fill writes", fld("Start date")?.kind === "date" && fld("Start date")?.unsupported === undefined && fld("Start date")?.value === "2026-01-02");
check("a combobox the page built is a custom select with what it shows, for browser_select_option", fld("Custom combo")?.kind === "custom select" && fld("Custom combo")?.unsupported === undefined && fld("Custom combo")?.value === "pick", JSON.stringify(fld("Custom combo")));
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
check("the form counts only the frames it did not enter", formOf.frames === 0);

// ---- typing at the caret ----
await evaluate(`document.body.insertAdjacentHTML("beforeend", '<div id="typef">' +
  '<input id="t1" type="text" aria-label="Typed" value="ab">' +
  '<textarea id="t2" aria-label="Typed area"></textarea>' +
  '<div id="t3" contenteditable="true" aria-label="Typed rich">xy</div>' +
  '<input id="t4" type="text" aria-label="Short" maxlength="3" value="ab">' +
  '<input id="t5" type="text" aria-label="Card number" value="">' +
  '<input id="t6" type="text" aria-label="Frozen" value="q" readonly>' +
  '<input id="t7" type="checkbox" aria-label="Box">' +
  '<button id="t8" type="button">Plain</button>' +
  '<input id="t9" type="number" aria-label="Count" value="1">' +
  '<input id="t10" type="text" aria-label="Vetoed" value="v">' +
  '<input id="t11" type="text" aria-label="Your PIN" value="">' +
  '<input id="t12" type="text" aria-label="Wide" value="">' +
  '<input id="s1" type="text" aria-label="Search" placeholder="Password" value="">' +
  '<input id="s2" type="text" aria-label="Code" name="cardNumber" value="">' +
  '<input id="s3" type="text" aria-label="Value" id="x" style="-webkit-text-security: disc" value="">' +
  '<input id="s4" type="text" aria-label="Field" aria-describedby="s4d" value=""><span id="s4d">Enter your recovery code</span>' +
  '<input id="s5" type="text" aria-label="Field" value=""><label for="s5">Your 2FA code</label>' +
  '<input id="s6" type="text" aria-label="Notes" name="current_password" value="">' +
  '<div id="t13" contenteditable="true" role="textbox" aria-label="Composer"></div>' +
  '<div id="t14" contenteditable="true" role="textbox" aria-multiline="false" aria-label="One line">q</div>' +
  '<div id="t15" contenteditable="true" role="textbox" aria-readonly="true" aria-label="Frozen rich">r</div>' +
  '<div id="t16" contenteditable="true" role="textbox" aria-label="Notes about billing">password reset</div>' +
  '<input id="t17" type="email" aria-label="Mail address" value="a@b.c">' +
  '<input id="t18" type="text" aria-label="Masked by the page" value="">' +
  '<input id="t19" type="text" aria-label="Opener" value=""><div id="t19host"></div>' +
  '</div>');
  const lg = (id) => ["beforeinput", "input", "change"].forEach((t) => document.getElementById(id).addEventListener(t, (e) => window.log.push(t + ":" + id + ":" + (e.inputType ?? "") + ":" + e.isTrusted)));
  lg("t1"); lg("t2"); lg("t3");
  document.getElementById("t10").addEventListener("beforeinput", (e) => e.preventDefault());
  document.getElementById("t18").addEventListener("beforeinput", (e) => { e.preventDefault(); e.target.value += "<" + e.data + ">"; });
  for (const t of ["input"]) document.getElementById("t13").addEventListener(t, (e) => window.log.push(t + ":" + e.inputType));
  document.getElementById("t19").addEventListener("click", () => document.getElementById("t12").focus());
  { const h = document.getElementById("t19host").attachShadow({ mode: "open" }); h.innerHTML = '<input id="sh" type="text" aria-label="In shadow" value="ab"><input id="shp" type="text" aria-label="Pass word" name="password" value="">'; }
  document.getElementById("t10").addEventListener("input", () => window.log.push("t10-input"));
  true`);
let snapT;
const typeSnap = (await run({ cmd: "snapshot" })).ok;
const tid = (role, title) => findNode(typeSnap, role, title).id;
const typed = (text, extra = {}) => run({ cmd: "type", text, ...extra });
const field = (id) => evaluate(`(() => { const e = document.getElementById(${JSON.stringify(id)}); return e.value ?? e.textContent; })()`);
const focused = () => evaluate(`document.activeElement?.id ?? ""`);
await evaluate(`document.activeElement?.blur(); window.log.length = 0; true`);
check("typing with nothing focused is refused", (await typed("x")).err === "not_found");
check("a click on a text field puts the caret in it, at the end", (await run({ cmd: "click", el: tid("AXTextField", "Typed") })).ok && (await focused()) === "t1" && (await evaluate(`document.getElementById("t1").selectionStart`)) === 2);
r = await typed("cd");
check("text goes in at the caret, is read back, and moves the caret on", r.ok?.verified === true && (await field("t1")) === "abcd" && r.ok.before === "ab" && r.ok.after === "abcd" && (await evaluate(`document.getElementById("t1").selectionStart`)) === 4, JSON.stringify(r));
const events = await evaluate(`window.log.filter((l) => l.includes(":t1:"))`);
check("the page is told of an edit (beforeinput, then input), and no change before blur", events.join() === "beforeinput:t1:insertText:false,input:t1:insertText:false", events.join());
await evaluate(`document.getElementById("t1").setSelectionRange(1, 3); true`);
r = await typed("Z");
check("typing over a selection replaces it", r.ok?.verified === true && (await field("t1")) === "aZd", JSON.stringify(r));
r = await typed("1\n2");
check("a line break is never typed into a single-line field, and nothing changes", r.err === "invalid_input" && (await field("t1")) === "aZd");
await evaluate(`document.getElementById("t2").focus(); true`);
r = await typed("one\ntwo");
check("a text area takes line breaks", r.ok?.verified === true && (await field("t2")) === "one\ntwo", JSON.stringify(r));
check("a focused text area is typed into without a click", (await focused()) === "t2");
check("a click on a rich text editor puts the caret at its end", (await run({ cmd: "click", el: tid("AXTextArea", "Typed rich") })).ok && (await focused()) === "t3");
r = await typed("!");
check("a rich text editor is typed into and read back", r.ok?.verified === true && (await field("t3")) === "xy!", JSON.stringify(r));
await evaluate(`{ const e = document.getElementById("t3"); const rg = document.createRange(); rg.selectNodeContents(e); getSelection().removeAllRanges(); getSelection().addRange(rg); } true`);
r = await typed("new");
check("typing over a selected rich text replaces it", r.ok?.verified === true && (await field("t3")) === "new", JSON.stringify(r));
await evaluate(`document.getElementById("t4").focus(); document.getElementById("t4").setSelectionRange(2, 2); true`);
check("text past the field's own limit is refused whole", (await typed("cd")).err === "invalid_input" && (await field("t4")) === "ab");
check("text up to the limit goes in", (await typed("c")).ok?.verified === true && (await field("t4")) === "abc");
await evaluate(`document.getElementById("t9").focus(); true`);
r = await typed("5");
check("a number field gets the text at its end", r.ok?.verified === true && (await field("t9")) === "15", JSON.stringify(r));
r = await typed("x");
check("text a number field cannot hold is reported as not taken, and the field keeps what it had", r.ok?.verified === false && (await field("t9")) === "15", JSON.stringify(r));
await evaluate(`document.getElementById("t17").focus(); true`);
r = await typed(" x");
check("an email field gets the text at its end or is left as it was, never emptied", (await field("t17")) === "a@b.c" || (r.ok?.verified === true && (await field("t17")).startsWith("a@b.c")), JSON.stringify(r) + (await field("t17")));
for (const [id, what] of [["s1", "a field whose placeholder says password"], ["s2", "a field whose name is cardNumber"], ["s3", "a field the page masks with CSS"], ["s4", "a field whose description says recovery code"], ["s5", "a field whose label says 2FA code"], ["s6", "a field named current_password"], ["pw", "a password"], ["otp", "a one-time code"], ["card", "a card number"], ["t5", "a field named Card number"], ["t11", "a field named PIN"], ["t6", "a read-only field"], ["disabled-in", "a disabled field"], ["fs", "a field in a disabled fieldset"], ["t7", "a checkbox"], ["t8", "a button"]]) {
  await evaluate(`document.getElementById(${JSON.stringify(id)}).focus(); true`);
  const before = await field(id);
  const rr = await typed("secret");
  check(`typing is refused for ${what}`, rr.err === "unsupported" && (await field(id)) === before, JSON.stringify(rr));
}
await evaluate(`document.getElementById("sh") ?? true; true`);
await evaluate(`document.getElementById("t19host").shadowRoot.getElementById("shp").focus(); true`);
r = await typed("secret");
check("typing is refused for a password-named field in a shadow root", r.err === "unsupported" && (await evaluate(`document.getElementById("t19host").shadowRoot.getElementById("shp").value`)) === "");
await evaluate(`{ const i = document.getElementById("t19host").shadowRoot.getElementById("sh"); i.focus(); i.setSelectionRange(2, 2); } true`);
r = await typed("cd");
check("a field in a shadow root is typed into", r.ok?.verified === true && (await evaluate(`document.getElementById("t19host").shadowRoot.getElementById("sh").value`)) === "abcd", JSON.stringify(r));
await evaluate(`document.getElementById("t14").focus(); true`);
check("a line break is refused in a rich editor marked single-line", (await typed("a\nb")).err === "invalid_input");
for (const [id, what] of [["t15", "a rich editor marked read-only"]]) {
  await evaluate(`document.getElementById(${JSON.stringify(id)}).focus(); true`);
  check(`typing is refused for ${what}`, (await typed("x")).err === "unsupported" && (await field(id)) === "r");
}
await evaluate(`document.getElementById("t16").focus(); true`);
r = await typed("x");
check("a rich editor is judged by its label, not by the words it holds", r.ok?.verified === true && (await field("t16")) === "xpassword reset", JSON.stringify(r));
await evaluate(`document.getElementById("t13").focus(); window.log.length = 0; true`);
r = await typed("one\r\ntwo");
check("a line break in a rich editor is a soft break, never a paragraph", r.ok?.verified === true && (await evaluate(`document.getElementById("t13").innerHTML`)).replace(/<br>/g, "|") === "one|two" && (await evaluate(`window.log.filter((l) => l.startsWith("input:")).join()`)) === "input:insertText,input:insertLineBreak,input:insertText", JSON.stringify(r) + (await evaluate(`document.getElementById("t13").innerHTML + window.log.join()`)));
await evaluate(`document.getElementById("t2").focus(); document.getElementById("t2").value = ""; true`);
r = await typed("a\r\nb");
check("a text area gets \\n for \\r\\n and is read back as such", r.ok?.verified === true && (await field("t2")) === "a\nb", JSON.stringify(r));
await evaluate(`document.getElementById("t18").focus(); true`);
r = await typed("k");
check("a page that takes over the edit is told apart from one that cancelled it", r.ok?.cancelled === true && r.ok.changed === true && r.ok.verified === false && (await field("t18")) === "<k>", JSON.stringify(r));
await evaluate(`document.getElementById("t12").value = ""; document.getElementById("t12").blur(); true`);
await run({ cmd: "click", el: (await run({ cmd: "snapshot" })).ok && findNode((await run({ cmd: "snapshot" })).ok, "AXTextField", "Opener").id });
check("a click whose handler moved focus elsewhere is left there", (await focused()) === "t12");
// a click moves focus, so text meant for the field clicked is never typed into the one that had it before
await evaluate(`document.getElementById("t12").focus(); true`);
snapT = (await run({ cmd: "snapshot" })).ok;
await run({ cmd: "click", el: findNode(snapT, "AXTextField", "Password").id });
check("a click on a password field takes focus there, so typing meant for it is refused, not put in the field before", (await focused()) === "pw" && (await typed("hunter3")).err === "unsupported" && (await field("t12")) === "");
await evaluate(`document.getElementById("t12").focus(); true`);
await run({ cmd: "click", el: findNode(snapT, "AXHeading", "Sign up").id });
check("a click on something that cannot take focus takes it from the field it was in", (await focused()) === "");
await evaluate(`document.getElementById("t10").focus(); window.log.length = 0; true`);
r = await typed("w");
check("an edit the page cancels is reported, and nothing is written", r.ok?.cancelled === true && r.ok.verified === false && (await field("t10")) === "v" && !(await evaluate(`window.log.includes("t10-input")`)), JSON.stringify(r));
await evaluate(`document.getElementById("revert").focus(); document.getElementById("revert").setSelectionRange(4, 4); true`);
r = await typed("zz");
check("text the page puts back is reported as not taken", r.ok?.verified === false, JSON.stringify(r));
await evaluate(`document.getElementById("t12").focus(); true`);
check("typing meant for another address is refused", (await typed("x", { expect_url: "https://other.test/" })).err === "not_found" && (await field("t12")) === "");
r = await typed("😀 日本");
check("any text, emoji included, goes in whole", r.ok?.verified === true && (await field("t12")) === "😀 日本", JSON.stringify(r));
await evaluate(`document.getElementById("typef").remove(); document.activeElement?.blur(); true`);

// ---- the control at a point ----
await evaluate(`document.body.insertAdjacentHTML('beforeend', '<div id="atbox" style="position:fixed;left:10px;top:300px;width:300px;height:200px;background:#eee"><button id="atbtn" style="position:absolute;left:10px;top:10px;width:120px;height:40px"><span id="atspan">Press <b>me</b></span></button><div id="atplain" style="position:absolute;left:150px;top:10px;width:100px;height:40px">plain div</div><a id="atlink" href="#x" style="position:absolute;left:10px;top:80px">a link</a><iframe id="atframe" style="position:absolute;left:150px;top:80px;width:140px;height:60px"></iframe><div id="atcover" style="position:absolute;left:10px;top:150px;width:100px;height:40px"><button id="under" style="width:100px;height:40px">Under</button></div></div>'); true`);
const snapAt = (await run({ cmd: "snapshot" })).ok;
const centre = async (id) => JSON.parse(await evaluate(`(() => { const r = document.getElementById(${JSON.stringify(id)}).getBoundingClientRect(); return JSON.stringify({ x: r.left + r.width / 2, y: r.top + r.height / 2 }); })()`));
const at = async (id, off = {}) => { const c = await centre(id); return run({ cmd: "at", x: c.x + (off.dx ?? 0), y: c.y + (off.dy ?? 0) }); };
r = await at("atbtn");
check("the control under a point is named by its id, role and label", r.ok?.id === findNode(snapAt, "AXButton", "Press me")?.id && r.ok.role === "AXButton" && r.ok.title === "Press me", JSON.stringify(r));
r = await at("atspan");
check("a point on text inside a button is the button", r.ok?.id === findNode(snapAt, "AXButton", "Press me")?.id, JSON.stringify(r));
r = await at("atlink");
check("a link is a control too", r.ok?.role === "AXLink" && r.ok.title === "a link", JSON.stringify(r));
check("a plain div is no control: nothing to press, and not the container around it either", (await at("atplain")).err === "not_found");
check("a frame cannot be entered", (await at("atframe")).err === "unsupported");
await evaluate(`document.getElementById("atcover").insertAdjacentHTML('beforeend', '<div id="veil" style="position:absolute;left:0;top:0;width:100px;height:40px;background:rgba(0,0,0,.1)"></div>'); true`);
check("what is painted on top is what is meant: a button under an overlay is not found", (await at("under")).err === "not_found");
const outside = [await run({ cmd: "at", x: -1, y: 5 }), await run({ cmd: "at", x: 5, y: 999999 }), await run({ cmd: "at", y: 5 })];
check("a point outside the page is refused", outside.every((o) => o.err === "invalid_input"), JSON.stringify(outside));
await evaluate(`document.getElementById("atbtn").insertAdjacentHTML('afterend', '<button id="late" style="position:absolute;left:200px;top:150px">Late</button>'); true`);
r = await at("late");
check("an element the last snapshot never saw is not named (read the page again)", r.err === "not_found", JSON.stringify(r));
await evaluate(`document.getElementById("atbox").insertAdjacentHTML('beforeend', '<nav id="atnav" style="position:absolute;left:150px;top:150px;width:100px;height:40px">only words in a nav</nav><div id="athost" style="position:absolute;left:10px;top:200px;width:120px;height:40px"></div>'); const h = document.getElementById("athost").attachShadow({ mode: "open" }); h.innerHTML = '<button id="shbtn" style="width:120px;height:40px">In shadow</button>'; true`);
await run({ cmd: "snapshot" });
check("a point on words inside a navigation group is not a control: the group is not pressed", (await at("atnav")).err === "unsupported");
r = await run({ cmd: "at", ...(JSON.parse(await evaluate(`(() => { const r = document.getElementById("athost").shadowRoot.getElementById("shbtn").getBoundingClientRect(); return JSON.stringify({ x: r.left + 5, y: r.top + 5 }); })()`))) });
check("a point inside an open shadow root names the control there (the snapshot lists it), not something around the host", r.ok?.role === "AXButton" && r.ok.title === "In shadow" && r.ok.id !== undefined, JSON.stringify(r));
await evaluate(`document.getElementById("atbox").remove(); true`);

// ---- what a real key press would land on ----
await evaluate(`document.body.insertAdjacentHTML('beforeend', '<div id="kpbox"><form id="kpform" onsubmit="return false"><input id="kpemail" type="text" aria-label="Email"><input id="kppass" type="password" aria-label="Pass"><textarea id="kptext" aria-label="Notes"></textarea><button id="kpsave" type="submit">Save changes</button><button id="kpdel" type="button">Delete account</button></form><form id="kpnone"><input id="kplone" type="text" aria-label="Lone" placeholder="Send a message"></form><a id="kplink" href="#kp">Read more</a><div id="kpmenu" role="menuitem" tabindex="0">Delete everything</div><div id="kpbare" tabindex="0"></div><textarea id="kpchat" aria-label="Chat"></textarea><div id="kpedit" contenteditable="true" role="textbox" aria-label="Composer"></div><iframe id="kpframe" style="width:50px;height:30px" srcdoc="<input id=inner>"></iframe><form id="kpweird"><input id="kpw" type="text" aria-label="Weird"><button type="foo">Weird default</button></form><form id="kpcb"><label><input id="kpcheck" type="checkbox"> Remember me</label><button type="submit">Pay now</button></form><input id="kpout" type="text" aria-label="Outside" form="kpafar"><form id="kpafar"></form><button id="kpfar" type="submit" form="kpafar">Far away button</button><form id="kpmany"><input id="kpm" type="text" aria-label="Many"><button type="button">Not submit</button><button type="reset">Reset</button><button id="kpsecond" type="submit">Real default</button></form></div>'); true`);
const probe = async (focus, opts = {}) => { await evaluate(focus ? `document.getElementById(${JSON.stringify(focus)}).focus(); true` : `document.activeElement?.blur(); true`); return run({ cmd: "key_probe", ...opts }); };
r = await probe("kpemail");
check("a text field says what it is and names the form's default button as what Enter would press", r.ok?.focused === true && r.ok.target === "AXTextField Email" && r.ok.secret === false && r.ok.submit === "Save changes" && r.ok.kind === "field" && r.ok.field_name === "Email", JSON.stringify(r));
r = await probe("kppass");
check("a password field is secret, its label is not given, and Enter would still press the form's button", r.ok?.secret === true && r.ok.target === "AXTextField" && r.ok.submit === "Save changes" && r.ok.field_name === "", JSON.stringify(r));
r = await probe("kpdel");
check("a focused button is what Enter presses, whatever the form's default button is", r.ok?.submit === "Delete account" && r.ok.kind === "button", JSON.stringify(r));
r = await probe("kplink");
check("a focused link is what Enter follows", r.ok?.submit === "Read more" && r.ok.kind === "button", JSON.stringify(r));
r = await probe("kpmenu");
check("a widget made of a div (menu item, tab, option) is named by its own label", r.ok?.submit === "Delete everything" && r.ok.kind === "button", JSON.stringify(r));
r = await probe("kpbare");
check("a focusable thing with no name has nothing to judge: kind button, no label", r.ok?.kind === "button" && r.ok.submit === "", JSON.stringify(r));
r = await probe("kptext");
check("a text area is multi-line: it names the form's button, which is what sends it", r.ok?.kind === "multiline" && r.ok.submit === "Save changes", JSON.stringify(r));
r = await probe("kpchat");
check("a text area outside any form is multi-line with no button to name", r.ok?.kind === "multiline" && r.ok.submit === "", JSON.stringify(r));
r = await probe("kpedit");
check("a rich editor is multi-line too", r.ok?.kind === "multiline" && r.ok.submit === "", JSON.stringify(r));
r = await probe("kplone");
check("a lone field in a form with no button: no label for the button, the field's own label for the judge", r.ok?.kind === "field" && r.ok.submit === "" && r.ok.field_name === "Lone", JSON.stringify(r));
await evaluate(`document.getElementById("kpframe").focus(); true`);
r = await run({ cmd: "key_probe" });
check("focus inside a frame is a frame: not entered, nothing in it is named", r.ok?.kind === "frame" && r.ok.submit === "", JSON.stringify(r));
r = await probe("kpcheck");
check("a checkbox in a form submits it on Enter: it names the form's default button, and its own label is judged as the field's", r.ok?.kind === "field" && r.ok.submit === "Pay now" && r.ok.field_name === "Remember me", JSON.stringify(r));
r = await probe("kpw");
check("an invalid button type is a submit button, as the browser treats it", r.ok?.submit === "Weird default", JSON.stringify(r));
r = await probe("kpout");
check("a button tied to the form from outside with form= is its default button", r.ok?.submit === "Far away button", JSON.stringify(r));
r = await probe("kpm");
check("the default button is the first submit button, not the first button", r.ok?.submit === "Real default", JSON.stringify(r));
r = await probe(null);
check("with nothing focused it says so", r.ok?.focused === false && r.ok.target === "" && r.ok.kind === "none", JSON.stringify(r));
await probe("kpemail", { mark: true });
check("after marking, focus that has not moved says so", (await run({ cmd: "key_probe", moved: true })).ok?.moved === false);
await evaluate(`document.getElementById("kppass").focus(); true`);
r = await run({ cmd: "key_probe", moved: true });
check("and focus that has moved says where it is, without a secret's label", r.ok?.moved === true && r.ok.target === "AXTextField", JSON.stringify(r));
check("a page that has moved is not probed", (await run({ cmd: "key_probe", expect_url: "https://elsewhere.test/" })).err === "not_found");
await evaluate(`document.getElementById("kpbox").remove(); document.activeElement?.blur(); true`);

// ---- file inputs (browser_upload_file) ----
{
  const dir = mkdtempSync(join(tmpdir(), "dh-files-"));
  const { writeFileSync } = await import("node:fs");
  writeFileSync(join(dir, "cv.pdf"), "pdf bytes");
  writeFileSync(join(dir, "pic.png"), "png");
  await evaluate(`document.body.insertAdjacentHTML("beforeend", '<div id="up"><input id="up1" type="file" aria-label="Single upload"><input id="up2" type="file" multiple aria-label="Multi upload"><input id="up3" type="file" disabled aria-label="Off upload"><input id="up4" type="file" webkitdirectory aria-label="Folder upload"><input id="up5" type="file" aria-label="Clearing upload"><input id="up6" type="file" style="display:none" aria-label="Hidden upload"></div>'); globalThis.__ev = []; for (const id of ["up1", "up2", "up5"]) for (const t of ["change", "input"]) document.getElementById(id).addEventListener(t, () => __ev.push(id + ":" + t)); document.getElementById("up5").addEventListener("change", (e) => { e.target.value = ""; }); true`);
  const s2 = (await run({ cmd: "snapshot" })).ok;
  const up = (title) => findNode(s2, "AXFileInput", title);
  check("a file input is its own role, named by its label, with no value yet", up("Single upload")?.value === "" && up("Multi upload") && up("Off upload"), JSON.stringify(all(s2).filter((x) => /upload/i.test(x.title ?? ""))));
  check("a file input that is not displayed is not listed", !up("Hidden upload"));
  const token = "0123456789abcdef-0123456789abcdef";
  // what the extension's debugger does: ask the page agent's world for the element it was told to use, then set its files
  const target = async (tok = token) => (await cdp("Runtime.evaluate", { expression: `globalThis.__deskhand.fileTarget(${JSON.stringify(tok)}) ?? null`, returnByValue: false }, sessionId)).result?.result?.objectId;
  const setFiles = async (files) => {
    const objectId = await target();
    if (!objectId) return false;
    return !(await cdp("DOM.setFileInputFiles", { files, objectId }, sessionId)).error;
  };
  const marked = (title, count = 1) => run({ cmd: "file_mark", el: up(title).id, count, token });
  check("only an enabled file input takes a mark", (await run({ cmd: "file_mark", el: all(s2).find((x) => x.role === "AXButton").id, count: 1, token })).err === "unsupported"
    && (await marked("Off upload")).err === "unsupported" && (await marked("Folder upload")).err === "unsupported");
  check("a folder picker and a disabled input are not remembered", (await target()) === undefined);
  check("two files for an input that takes one is refused", (await marked("Single upload", 2)).err === "invalid_input" && (await target()) === undefined);
  check("a bad token or count is refused", (await run({ cmd: "file_mark", el: up("Single upload").id, count: 1, token: "x\"] , body" })).err === "invalid_input" && (await run({ cmd: "file_mark", el: up("Single upload").id, count: 0, token })).err === "invalid_input");
  check("a page that has moved is not marked", (await run({ cmd: "file_mark", el: up("Single upload").id, count: 1, token, expect_url: "https://elsewhere.test/" })).err === "not_found");
  check("an unknown element is not found", (await run({ cmd: "file_mark", el: "9.9.9", count: 1, token })).err === "not_found");
  check("a single input is remembered, and nothing about it is written into the page", (await marked("Single upload")).ok?.multiple === false && (await evaluate(`!!document.querySelector("#up1") && ![...document.querySelectorAll("#up *")].some((e) => [...e.attributes].some((a) => /deskhand/.test(a.name + a.value)))`)) === true);
  check("only the token it was given gets the element", (await target("ffffffffffffffffffff")) === undefined && !!(await target()));
  check("a page that copies every attribute it sees to another input gains nothing", (await evaluate(`(() => { const seen = []; for (const e of document.querySelectorAll("#up input")) for (const a of e.attributes) seen.push(a.name + "=" + a.value); return !seen.some((s) => /deskhand|0123456789abcdef/.test(s)); })()`)) === true);
  check("the debugger finds the marked input and sets the file", await setFiles([join(dir, "cv.pdf")]));
  await new Promise((r) => setTimeout(r, 100));
  let d = await run({ cmd: "file_done" });
  check("the page agent reads back names and sizes, and the page got change and input", JSON.stringify(d.ok?.files) === JSON.stringify([{ name: "cv.pdf", size: 9 }]) && d.ok.change === 1 && d.ok.input === 1 && d.ok.cleared === false, JSON.stringify(d));
  check("the input is forgotten after reading back", (await target()) === undefined && (await run({ cmd: "file_done" })).err === "not_found");
  const s3 = (await run({ cmd: "snapshot" })).ok;
  check("a snapshot shows the names the input holds, never a path", findNode(s3, "AXFileInput", "Single upload")?.value === "cv.pdf" && !JSON.stringify(s3).includes(dir) && !JSON.stringify(s3).includes("fakepath"), JSON.stringify(findNode(s3, "AXFileInput", "Single upload")));
  check("a multiple input takes several, in order", (await marked("Multi upload", 2)).ok?.multiple === true && await setFiles([join(dir, "pic.png"), join(dir, "cv.pdf")]));
  d = await run({ cmd: "file_done" });
  check("both are read back", JSON.stringify(d.ok?.files.map((f) => f.name)) === JSON.stringify(["pic.png", "cv.pdf"]), JSON.stringify(d));
  await marked("Clearing upload");
  await setFiles([join(dir, "cv.pdf")]);
  await new Promise((r) => setTimeout(r, 100));
  d = await run({ cmd: "file_done" });
  check("a page that empties the input again is seen", d.ok?.cleared === true && d.ok.files.length === 0 && d.ok.change >= 1, JSON.stringify(d));
  await marked("Single upload");
  await marked("Multi upload");
  check("a second mark replaces the first one", !!(await target()) && (await evaluate(`__deskhand.fileTarget(${JSON.stringify(token)}) === document.getElementById("up2")`)) === true);
  await run({ cmd: "file_done" });
  check("a click on a file input is refused: it would open the system's picker, which uploads do not govern", (await run({ cmd: "click", el: up("Single upload").id })).err === "unsupported");
  await evaluate(`document.getElementById("up1").focus(); true`);
  check("and Enter on one is a kind of its own, never pressed", (await run({ cmd: "key_probe" })).ok?.kind === "file");
  check("the form snapshot still lists a file input as not filled", (await run({ cmd: "form" })).ok.fields.some((f) => f.kind === "file" && f.name === "Single upload" && !!f.unsupported));
  await evaluate(`document.getElementById("up").remove(); true`);
  rmSync(dir, { recursive: true, force: true });
}

// ---- frames ----
{
  const frameHtml = (inner) => inner.replace(/"/g, "&quot;");
  const inner = `<form id=ff><input id=fi aria-label="Frame name" value="orig"><input id=fc type=checkbox aria-label="Frame agree"><select id=fs aria-label="Frame plan"><option>A</option><option>B</option></select><input id=fp type=password aria-label="Frame password" value="frame-hunter2"><button id=fb type=button onclick="parent.__fbclicks=(parent.__fbclicks||0)+1;window.__own=(window.__own||0)+1">Delete everything</button></form><iframe id=nest srcdoc="<button>deep button</button>"></iframe>`;
  await evaluate(`document.body.insertAdjacentHTML('beforeend', '<div id="frbox"><iframe id="fr1" title="Payment details" srcdoc="${frameHtml(inner)}"></iframe><iframe id="fr2" title="Sandboxed" sandbox srcdoc="&lt;button&gt;sandboxed button&lt;/button&gt;"></iframe><iframe id="fr3" title="Same origin but sandboxed" sandbox="allow-same-origin" srcdoc="&lt;button&gt;allow-same-origin button&lt;/button&gt;"></iframe><iframe id="fr4" title="Elsewhere" src="http://127.0.0.1:1/pay?token=SECRET#frag"></iframe><iframe id="fr5" title="Opaque" src="data:text/html,&lt;button&gt;data button&lt;/button&gt;"></iframe><iframe id="fr6" title="Hidden" style="display:none" srcdoc="&lt;button&gt;hidden frame button&lt;/button&gt;"></iframe></div>'); true`);
  await new Promise((r) => setTimeout(r, 600)); // let the frames load
  const fsnap = (await run({ cmd: "snapshot" })).ok;
  const ftitles = all(fsnap).map((x) => x.title).filter(Boolean);
  const fnode = all(fsnap).find((x) => x.role === "AXGroup" && x.title === "frame Payment details");
  check("a same-origin frame is a node under the page, named by the frame's own title", !!fnode);
  {
    // a click inside a frame can retitle the document there: the node, and so the id, must not change with it
    await evaluate(`document.getElementById("fr1").contentDocument.title = "retitled by the page"; true`);
    const again = all((await run({ cmd: "snapshot" })).ok).find((x) => x.role === "AXGroup" && x.title === "frame Payment details");
    check("a frame's node is named by the frame, so a document that retitles itself does not move its id", !!again && again.id === fnode?.id);
    await evaluate(`document.getElementById("fr1").contentDocument.title = ""; true`);
  }
  check("its fields and button are in the page's outline, under it", !!fnode && !!findNode(fnode, "AXTextField", "Frame name") && !!findNode(fnode, "AXCheckBox", "Frame agree") && !!findNode(fnode, "AXPopUpButton", "Frame plan") && !!findNode(fnode, "AXButton", "Delete everything"));
  check("a password in a frame is listed and its value never read", !!fnode && findNode(fnode, "AXTextField", "Frame password")?.value === undefined && !JSON.stringify(fsnap).includes("frame-hunter2"));
  check("a frame inside a frame is not entered", !ftitles.includes("deep button"));
  check("a sandboxed frame is not entered, even one that keeps the page's origin", !ftitles.includes("sandboxed button") && !ftitles.includes("allow-same-origin button"));
  check("a frame of another origin, or an opaque one, is not entered", !ftitles.includes("data button"));
  check("a hidden frame is not entered", !ftitles.includes("hidden frame button"));

  const fl = (await run({ cmd: "frames" })).ok;
  const by = (t) => fl.frames.find((f) => f.title === t);
  check("frames lists every frame of the page, and the one inside a frame, but never what is in them", fl.frames.length === 6 + 1 + 1 && !fl.frames.some((f) => f.title === "deep button"), JSON.stringify(fl.frames.map((f) => f.title)));
  check("an entered frame says so, has the id its node has, its own title, the page's origin and its path", by("Payment details")?.supported === true && by("Payment details").id === fnode?.id && by("Payment details").path === "(srcdoc)" && by("Payment details").origin === (await evaluate("location.origin")), JSON.stringify(by("Payment details")));
  check("a frame that is not entered says why and has no id", by("Sandboxed")?.supported === false && /sandbox/.test(by("Sandboxed").reason) && by("Sandboxed").id === undefined && /sandbox/.test(by("Same origin but sandboxed").reason) && /hidden/.test(by("Hidden").reason) && /origin/.test(by("Opaque").reason));
  check("a frame of another site is listed by origin and path, never its query or fragment", by("Elsewhere")?.origin === "http://127.0.0.1:1" && by("Elsewhere").path === "/pay" && !JSON.stringify(fl).includes("SECRET") && !JSON.stringify(fl).includes("frag"), JSON.stringify(by("Elsewhere")));
  check("an opaque frame has no address to list", by("Opaque")?.origin === undefined);
  check("the form counts what it did not enter", (await run({ cmd: "form" })).ok.frames === 5);
  check("a frames list for another address is refused", (await run({ cmd: "frames", expect_url: "https://other.test/" })).err === "not_found");

  const ff = (await run({ cmd: "form" })).ok.fields;
  const fld = (n) => ff.find((f) => f.name === n);
  check("the form lists a frame's fields, ids below the frame's node", !!fld("Frame name") && fld("Frame name").id.startsWith(fnode.id + ".") && fld("Frame agree")?.kind === "checkbox" && fld("Frame plan")?.kind === "select", JSON.stringify(ff.map((f) => [f.id, f.name])));
  check("a frame's password is a secret with no value", fld("Frame password")?.secret === true && fld("Frame password").value === undefined);
  const inFrame = (js) => evaluate(`(() => { const d = document.getElementById("fr1").contentDocument; return ${js}; })()`);
  const nameId = fld("Frame name").id;
  const w = await run({ cmd: "set", el: nameId, value: "Ada" });
  check("a field of a frame is replaced and read back", w.ok?.verified === true && w.ok.before === "orig" && w.ok.after === "Ada" && (await inFrame(`d.getElementById("fi").value`)) === "Ada", JSON.stringify(w));
  const c = await run({ cmd: "set", el: fld("Frame agree").id, value: "true" });
  check("a checkbox of a frame is ticked", c.ok?.verified === true && (await inFrame(`d.getElementById("fc").checked`)) === true, JSON.stringify(c));
  const o = await run({ cmd: "set", el: fld("Frame plan").id, value: "B" });
  check("a select of a frame takes an option", o.ok?.verified === true && (await inFrame(`d.getElementById("fs").value`)) === "B", JSON.stringify(o));
  check("a password in a frame is never written", (await run({ cmd: "set", el: fld("Frame password").id, value: "x" })).err === "unsupported" && (await inFrame(`d.getElementById("fp").value`)) === "frame-hunter2");
  const f1 = await run({ cmd: "focus", el: nameId });
  check("focus goes to the field in its own document, and is read back there", f1.ok?.verified === true && (await inFrame(`d.activeElement.id`)) === "fi", JSON.stringify(f1));
  const pressed = await run({ cmd: "click", el: findNode(fnode, "AXButton", "Delete everything").id });
  check("a button of a frame is pressed, in the frame", pressed.ok !== undefined && (await inFrame(`d.defaultView.__own`)) === 1, JSON.stringify(pressed));
    check("an id from before the frame changed is gone", await (async () => {
    await evaluate(`document.getElementById("fr1").srcdoc = "<input aria-label='Other'>"; true`);
    await new Promise((r) => setTimeout(r, 400));
    return (await run({ cmd: "set", el: nameId, value: "Late" })).err === "not_found";
  })());
  await evaluate(`document.getElementById("frbox").remove(); true`);

  // review fixes: files do not go into a frame, one frame cannot use up the page, at most 100 frames are entered, nested frames are listed
  await evaluate(`document.body.insertAdjacentHTML('beforeend', '<div id="frbox2"><iframe id="fu" title="Uploads" srcdoc="&lt;input id=up type=file aria-label=&quot;Frame upload&quot;&gt;"></iframe><iframe id="fnm" name="Named frame" title="" sandbox srcdoc="x"></iframe></div>'); true`);
  await new Promise((r) => setTimeout(r, 400));
  const s2 = (await run({ cmd: "snapshot" })).ok;
  const fileNode = findNode(s2, "AXFileInput", "Frame upload");
  check("a file input of a frame is listed under the frame", !!fileNode);
  check("but it is not marked for an upload: files do not go into a frame", fileNode && (await run({ cmd: "file_mark", el: fileNode.id, count: 1, token: "0123456789abcdef0123456789abcdef" })).err === "unsupported");
  const l2 = (await run({ cmd: "frames" })).ok;
  check("an unentered frame with an empty title is called by its name", l2.frames.some((f) => f.title === "Named frame" && f.supported === false), JSON.stringify(l2.frames.map((f) => f.title)));
  check("the answer carries the page's address, for the daemon to judge", l2.url === (await evaluate("location.href")));
  await evaluate(`document.getElementById("frbox2").remove(); true`);

  await evaluate(`document.body.insertAdjacentHTML('beforeend', '<div id="frbox3"><iframe id="outer" title="Outer" srcdoc="&lt;button&gt;outer button&lt;/button&gt;&lt;iframe title=&quot;Inner&quot; srcdoc=&quot;&lt;button&gt;inner button&lt;/button&gt;&quot;&gt;&lt;/iframe&gt;"></iframe></div>'); true`);
  await new Promise((r) => setTimeout(r, 500));
  const l3 = (await run({ cmd: "frames" })).ok;
  const innerFrame = l3.frames.find((f) => f.title === "Inner");
  check("a frame inside an entered frame is listed, with the reason it is not entered", !!innerFrame && innerFrame.supported === false && /inside a frame/.test(innerFrame.reason) && innerFrame.id === undefined, JSON.stringify(l3.frames));
  check("and its content is not in the page's outline", !all((await run({ cmd: "snapshot" })).ok).some((x) => x.title === "inner button"));
  await evaluate(`document.getElementById("frbox3").remove(); true`);

  // a big frame has a share of the page and no more
  await evaluate(`document.body.insertAdjacentHTML('beforeend', '<div id="frbox4"><iframe id="big" title="Big" srcdoc="${"".padEnd(0)}"></iframe><button id="after">After the big frame</button></div>'); true`);
  await evaluate(`document.getElementById("big").srcdoc = Array.from({length: 1500}, (_, i) => "<button>b" + i + "</button>").join(""); true`);
  await new Promise((r) => setTimeout(r, 600));
  const s4 = (await run({ cmd: "snapshot" })).ok;
  const bigNode = all(s4).find((x) => x.role === "AXGroup" && x.title === "frame Big");
  const inBig = bigNode ? all(bigNode).filter((x) => x.role === "AXButton").length : 0;
  check("a large frame is cut at its own share of the page", !!bigNode && inBig > 0 && inBig <= 500, String(inBig));
  check("so the controls after it are still there", !!findNode(s4, "AXButton", "After the big frame"));
  check("and the form says the page has more than it lists", (await run({ cmd: "form" })).ok.truncated === true);
  await evaluate(`document.getElementById("frbox4").remove(); true`);

  await evaluate(`document.body.insertAdjacentHTML('beforeend', '<div id="frbox5">' + Array.from({length: 104}, (_, i) => '<iframe title="F' + i + '" srcdoc="&lt;input aria-label=&quot;field ' + i + '&quot;&gt;"></iframe>').join("") + '</div>'); true`);
  await new Promise((r) => setTimeout(r, 1500));
  const f5 = (await run({ cmd: "form" })).ok;
  check("at most 100 frames are entered, and the form says it is cut", f5.entered.length === 100 && f5.truncated === true, String(f5.entered.length));
  check("every field listed is below a frame that was entered", f5.fields.filter((f) => /^field /.test(f.name)).every((f) => f5.entered.some((id) => f.id.startsWith(id + "."))) && f5.fields.filter((f) => /^field /.test(f.name)).length === 99, "the page has a frame of its own, which takes the first of the hundred");
  const l5 = (await run({ cmd: "frames" })).ok;
  check("the list stops at 100 frames and says there are more", l5.frames.length === 100 && l5.more === true, `${l5.frames.length} ${l5.more}`);
  await evaluate(`document.getElementById("frbox5").remove(); true`);
}

// ---- credentials: fields the person fills in themselves ----
{
  await evaluate(`document.body.insertAdjacentHTML('beforeend', '<div id="crbox"><label>Sign-in name <input id="cru" type="text"></label><label>Sign-in password <input id="crp" type="password"></label><input id="crcode" type="text" autocomplete="one-time-code" aria-label="Sign-in code"><input id="crro" type="text" readonly aria-label="Sign-in locked"><input id="crhid" type="text" style="display:none" aria-label="Hidden field"><input id="crcb" type="checkbox" aria-label="Remember me"><input id="crclear" type="text" aria-label="Cleared by the page"><textarea id="crta" aria-label="Notes box"></textarea><iframe id="crframe" title="Sign-in frame" srcdoc="&lt;input aria-label=&quot;Sign-in in a frame&quot;&gt;"></iframe></div>'); window.__cr = []; for (const n of ["cru", "crp"]) { const e = document.getElementById(n); e.addEventListener("input", () => window.__cr.push(n + ":input")); e.addEventListener("change", () => window.__cr.push(n + ":change")); } document.getElementById("crclear").addEventListener("input", (e) => { e.target.value = ""; }); true`);
  await new Promise((r) => setTimeout(r, 500));
  const cs = (await run({ cmd: "snapshot" })).ok;
  const idOf = (role, name) => findNode(cs, role, name)?.id;
  const [u, p, code, ro, cb, clr, ta] = [idOf("AXTextField", "Sign-in name"), idOf("AXTextField", "Sign-in password"), idOf("AXTextField", "Sign-in code"), idOf("AXTextField", "Sign-in locked"), idOf("AXCheckBox", "Remember me"), idOf("AXTextField", "Cleared by the page"), idOf("AXTextArea", "Notes box")];
  const inner = idOf("AXTextField", "Sign-in in a frame");
  check("the fields of the sign-in fixture have ids", [u, p, code, ro, cb, clr, ta, inner].every((x) => typeof x === "string"), JSON.stringify([u, p, code, ro, cb, clr, ta, inner]));

  const d = await run({ cmd: "cred_describe", els: [u, p, code, ta] });
  check("a text field, a password, a one-time code and a textarea are described by kind and label", JSON.stringify(d.ok?.fields?.map((f) => [f.type, f.label])) === JSON.stringify([["text", "Sign-in name"], ["password", "Sign-in password"], ["text", "Sign-in code"], ["textarea", "Notes box"]]), JSON.stringify(d));
  check("a read-only field, a checkbox and a field of a frame are not fields to be asked for", (await run({ cmd: "cred_describe", els: [ro] })).err === "unsupported" && (await run({ cmd: "cred_describe", els: [cb] })).err === "unsupported" && (await run({ cmd: "cred_describe", els: [inner] })).err === "unsupported");
  check("an id that is not there is not found, and none or too many are invalid", (await run({ cmd: "cred_describe", els: ["999.9"] })).err === "not_found" && (await run({ cmd: "cred_describe", els: [] })).err === "invalid_input" && (await run({ cmd: "cred_describe", els: [u, u, u, u, u, u, u] })).err === "invalid_input");
  check("the page it was asked about must be the one the daemon looked at", (await run({ cmd: "cred_describe", els: [u], expect_url: "http://elsewhere.test/" })).err === "not_found");

  // asked about, then filled: the page agent pins what it described under a token, and the fill speaks only in tokens
  const ask = async (els) => (await run({ cmd: "cred_describe", els })).ok.fields;
  const entry = (f, value) => ({ token: f.token, value });
  const [fu, fp] = await ask([u, p]);
  check("each field described gets its own token, which is not its id", fu.token !== fp.token && /^[0-9a-f]{32}$/.test(fu.token) && fu.token !== u);
  const w = await run({ cmd: "cred_fill", entries: [entry(fu, "ada"), entry(fp, "hunter2-s3cret")] });
  check("what the person typed goes into the fields, a password included", w.ok?.filled?.length === 2 && (await evaluate(`document.getElementById("cru").value`)) === "ada" && (await evaluate(`document.getElementById("crp").value`)) === "hunter2-s3cret", JSON.stringify(w));
  check("the answer speaks in tokens, filled in the order given", w.ok.filled.join() === [fu.token, fp.token].join());
  check("the page was told as it would be by typing: input, then change", (await evaluate(`window.__cr.join()`)) === "cru:input,cru:change,crp:input,crp:change");
  // the tokens are random hex, so "ada" can turn up inside one (about 1 run in 70): look at the answer without them
  const untokened = JSON.stringify(w).replaceAll(fu.token, "").replaceAll(fp.token, "");
  check("no answer ever carries a value", !untokened.includes("hunter2") && !untokened.includes("ada"));

  // what was typed is a secret from then on, a plain text field included: nothing the agent can read says it
  const after = JSON.stringify((await run({ cmd: "snapshot" })).ok) + JSON.stringify((await run({ cmd: "form" })).ok);
  check("a typed value is in no snapshot or form afterwards, a plain text field's included", !after.includes("ada\"") && !after.includes("hunter2"), after.match(/.{30}ada.{10}/)?.[0]);
  check("and neither set nor append will touch a field that holds one", (await run({ cmd: "set", el: u, value: "x" })).err === "unsupported" && (await run({ cmd: "append", el: u, text: "x" })).err === "unsupported");

  // a page that rewrites what was typed (trims, lowercases, regroups) has not made it any less secret
  await evaluate(`document.getElementById("cru").value = "ADA-Reformatted"; document.getElementById("crp").value = "h-u-n-t-e-r"; true`);
  const reformatted = JSON.stringify((await run({ cmd: "snapshot" })).ok) + JSON.stringify((await run({ cmd: "form" })).ok);
  check("a typed field stays secret when the page rewrites its value", !reformatted.includes("Reformatted") && !reformatted.includes("h-u-n-t-e-r"), reformatted.match(/.{20}Reformatted.{10}/)?.[0]);
  await evaluate(`document.getElementById("cru").value = "keep"; true`);
  const [gu, gcode] = await ask([u, code]);
  const e1 = await run({ cmd: "cred_fill", entries: [entry(gu, ""), entry(gcode, "123456")] });
  check("a field left empty is left as it is, and says so", e1.ok?.empty?.join() === gu.token && e1.ok.filled.join() === gcode.token && (await evaluate(`document.getElementById("cru").value`)) === "keep", JSON.stringify(e1));
  check("a token is good once: a second fill with it finds nothing", (await run({ cmd: "cred_fill", entries: [entry(gcode, "again")] })).ok?.gone?.join() === gcode.token);
  check("a token nobody was given fills nothing", (await run({ cmd: "cred_fill", entries: [{ token: "f".repeat(32), value: "x" }] })).ok?.gone?.length === 1);

  // the element the person was shown is the one filled: a look-alike that takes the id's place is not
  const [lu] = await ask([u]);
  await evaluate(`(() => { const o = document.getElementById("cru"); const n = o.cloneNode(); n.id = "cru2"; o.replaceWith(n); })(); true`);
  const e2 = await run({ cmd: "cred_fill", entries: [entry(lu, "to-the-lookalike")] });
  check("a field replaced by a look-alike while the person typed is not filled", e2.ok?.gone?.join() === lu.token && (await evaluate(`document.getElementById("cru2").value`)) !== "to-the-lookalike", JSON.stringify(e2));
  const cs2 = (await run({ cmd: "snapshot" })).ok; // the page changed: the ids are the new snapshot's
  const reid = (role, name) => findNode(cs2, role, name)?.id;
  const [u2, p2, code2, clr2, ta2] = [reid("AXTextField", "Sign-in name"), reid("AXTextField", "Sign-in password"), reid("AXTextField", "Sign-in code"), reid("AXTextField", "Cleared by the page"), reid("AXTextArea", "Notes box")];
  const [pl] = await ask([p2]);
  await evaluate(`document.getElementById("crp").setAttribute("aria-label", "Another label"); true`);
  const e2b = await run({ cmd: "cred_fill", entries: [entry(pl, "y")] });
  check("a field that no longer carries the label the person was shown is not filled", e2b.ok?.gone?.join() === pl.token, JSON.stringify(e2b));
  await evaluate(`document.getElementById("crp").setAttribute("aria-label", "Sign-in password"); true`);
  const [cl] = await ask([clr2]);
  const e3 = await run({ cmd: "cred_fill", entries: [entry(cl, "typed")] });
  check("a page that wipes what was typed is told apart from one that kept it", e3.ok?.rejected?.join() === cl.token && e3.ok.filled.length === 0, JSON.stringify(e3));

  // one bad entry fills nothing
  const [bu, bcode] = await ask([u2, code2]);
  const e5 = await run({ cmd: "cred_fill", entries: [entry(bcode, "654321"), { token: bu.token, value: 5 }] });
  const codeNow = await evaluate(`document.getElementById("crcode").value`);
  check("an invalid entry among the rest fills none of them", e5.err === "invalid_input" && codeNow === "123456", JSON.stringify([e5, codeNow]));
  check("a value that is not text, or far too long, is invalid", (await run({ cmd: "cred_fill", entries: [{ token: bu.token, value: "x".repeat(1001) }] })).err === "invalid_input");
  check("the page it fills must be the one the daemon looked at", (await run({ cmd: "cred_fill", entries: [entry(bu, "x")], expect_url: "http://elsewhere.test/" })).err === "not_found");

  // a label with bidi or zero-width characters is shown without them
  await evaluate(`document.getElementById("crta").setAttribute("aria-label", "No\u202etes\u200b box"); true`);
  const [tl] = await ask([ta2]);
  check("format and control characters are taken out of a label", tl.label === "Notes box", JSON.stringify(tl.label));
  check("set and append still never write a secret", (await run({ cmd: "set", el: p, value: "x" })).err === "unsupported" && (await run({ cmd: "append", el: p, text: "x" })).err === "unsupported");
  await evaluate(`document.getElementById("crbox").remove(); true`);
}

// ---- R6.12: accessible name search cases (child spans, hidden child text, shadow DOM, frames) ----
{
  await evaluate(`document.body.insertAdjacentHTML("beforeend", '<div id="r612">' +
    '<button id="r612-span"><span>Next</span> <span>Step</span></button>' +
    '<button id="r612-hid">Continue <span style="display:none">HiddenSpanDisp</span><span style="visibility:hidden">HiddenSpanVis</span><span hidden>HiddenSpanAttr</span><span aria-hidden="true">HiddenSpanAria</span></button>' +
    '<button id="r612-icon" title="Close dialog"><span aria-hidden="true">x</span></button>' +
    '<input id="r612-ph" type="text" placeholder="Postal code">' +
    '<input id="r612-ti" type="text" title="Apartment suite">' +
    '<div id="r612-open"></div><div id="r612-closed"></div>' +
    '<iframe id="r612-sb" sandbox srcdoc="<button>Sandboxed Only</button>"></iframe>' +
    '</div>');
    document.getElementById("r612-open").attachShadow({ mode: "open" }).innerHTML = "<button>Open Shadow Only</button>";
    document.getElementById("r612-closed").attachShadow({ mode: "closed" }).innerHTML = "<button>Closed Shadow Only</button>";
    true`);
  const rs = (await run({ cmd: "snapshot" })).ok;
  const rnodes = all(rs);
  const rtitles = rnodes.map((x) => x.title).filter(Boolean);
  check("button whose text is in child spans keeps the combined name", !!findNode(rs, "AXButton", "Next Step"));
  check("hidden child spans inside a button are excluded from its name", findNode(rs, "AXButton", "Continue") && !rtitles.some((t) => /HiddenSpan/.test(t)), JSON.stringify(rtitles.filter((t) => /Continue|HiddenSpan/.test(t))));
  check("aria-hidden icon-only button falls through to its title", !!findNode(rs, "AXButton", "Close dialog"));
  check("placeholder and title name inputs when no higher-precedence label is set", !!findNode(rs, "AXTextField", "Postal code") && !!findNode(rs, "AXTextField", "Apartment suite"));
  check("an open shadow root is entered, a closed one and a sandboxed iframe are not", rtitles.includes("Open Shadow Only") && !rtitles.some((t) => /Closed Shadow Only|Sandboxed Only/.test(t)));
  await evaluate(`document.getElementById("r612").remove(); true`);
}

// ---- accessible names from <label> and aria-labelledby carry visible words only ----
{
  await evaluate(`document.body.insertAdjacentHTML("beforeend", '<div id="lbl">' +
    '<label for="lbl-card">Card holder <span style="display:none">LabelHiddenLeak</span><span aria-hidden="true">LabelAriaLeak</span></label><input id="lbl-card" type="text">' +
    '<span id="lbl-by1">Billing</span><span id="lbl-by2">street <span aria-hidden="true">ByAriaLeak</span><span hidden>ByHiddenLeak</span></span><input id="lbl-by" type="text" aria-labelledby="lbl-by1 lbl-by2">' +
    '<span id="lbl-hid" hidden>Hidden label names its field</span><input id="lbl-h" type="text" aria-labelledby="lbl-hid">' +
    '<label for="lbl-pw">Account pass <span style="display:none">PwLabelLeak</span></label><input id="lbl-pw" type="password" placeholder="Your password" title="Enter password" value="PWVALUELEAK">' +
    '</div>'); true`);
  const ls = (await run({ cmd: "snapshot" })).ok;
  const lj = JSON.stringify(ls);
  check("a <label>'s hidden child text is not part of the field's name", !!findNode(ls, "AXTextField", "Card holder") && !/LabelHiddenLeak|LabelAriaLeak/.test(lj), JSON.stringify(all(ls).filter((x) => /Card/.test(x.title ?? "")).map((x) => x.title)));
  check("an aria-labelledby target's hidden child text is not part of the field's name", !!findNode(ls, "AXTextField", "Billing street") && !/ByAriaLeak|ByHiddenLeak/.test(lj), JSON.stringify(all(ls).filter((x) => /Billing/.test(x.title ?? "")).map((x) => x.title)));
  check("a hidden label element still names its field", !!findNode(ls, "AXTextField", "Hidden label names its field"));
  const pwf = findNode(ls, "AXTextField", "Account pass");
  check("a password field's label, placeholder and title never expose its value", !!pwf && pwf.value === undefined && !lj.includes("PWVALUELEAK") && !lj.includes("PwLabelLeak"), JSON.stringify(pwf));
  const lt = (await run({ cmd: "text" })).ok.text;
  check("page text carries neither the hidden label words nor the password", !/LabelHiddenLeak|LabelAriaLeak|ByAriaLeak|ByHiddenLeak|PwLabelLeak|PWVALUELEAK/.test(lt), lt.slice(-300));
  await evaluate(`document.getElementById("lbl").remove(); true`);
}

// ---- labels are looked up once per command, not once per control: the names must be what `el.labels` would give ----
{
  await evaluate(`document.body.insertAdjacentHTML("beforeend", '<div id="lmemo">' +
    '<label for="lm-two">First</label><input id="lm-two" type="text"><label for="lm-two">Second</label>' +
    '<label>Wrapped name <input id="lm-wrap" type="text"></label>' +
    '<label for="lm-nowhere">Points nowhere</label><input id="lm-none" type="text">' +
    '<label for="lm-sec">Security</label><label for="lm-sec">code</label><input id="lm-sec" type="text" value="123">' +
    '</div>'); true`);
  const ms = (await run({ cmd: "snapshot" })).ok;
  const mt = (n) => JSON.stringify(all(ms).filter((x) => x.role === "AXTextField" && new RegExp(n).test(x.title ?? "")).map((x) => x.title));
  check("two labels on one control name it together, in page order", !!findNode(ms, "AXTextField", "First Second"), mt("First|Second"));
  check("a label around a control names it", !!findNode(ms, "AXTextField", "Wrapped name"), mt("Wrapped"));
  check("a label that points at no control names nothing", !all(ms).some((x) => /Points nowhere/.test(x.title ?? "")), mt("nowhere"));
  const mf = (await run({ cmd: "form" })).ok.fields;
  const sec = mf.find((x) => /Security code/.test(x.name ?? ""));
  check("the words of two labels together make a secret (Security + code): its value is never listed", !!sec && sec.secret === true && sec.value === undefined, JSON.stringify(sec));
  await evaluate(`document.getElementById("lmemo").remove(); true`);
}

// ---- dates and real typing, on the masked-date fixture ----
{
  const { result: { targetId: mt } } = await cdp("Target.createTarget", { url: pathToFileURL(join(here, "masked.html")).href });
  const { result: { sessionId: ms } } = await cdp("Target.attachToTarget", { targetId: mt, flatten: true });
  await cdp("Runtime.enable", {}, ms);
  await new Promise((r) => setTimeout(r, 300));
  // the page agent runs in a world of its own, as the extension's content script does: the page's globals (the masks) are
  // read in the page's world, the agent's in its own
  const { result: { frameTree } } = await cdp("Page.getFrameTree", {}, ms);
  const { result: { executionContextId: agentWorld } } = await cdp("Page.createIsolatedWorld", { frameId: frameTree.frame.id, worldName: "deskhand-test" }, ms);
  const evIn = async (contextId, expression, byValue = true) => {
    const r = await cdp("Runtime.evaluate", { expression, returnByValue: byValue, awaitPromise: true, ...(contextId ? { contextId } : {}) }, ms);
    if (r.result?.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails.exception?.description ?? r.result.exceptionDetails));
    return byValue ? r.result.result.value : r.result.result;
  };
  const ev = (expression, byValue = true) => evIn(undefined, expression, byValue);
  await evIn(agentWorld, `(globalThis.chrome ??= {}).runtime = { sendMessage: () => {} }; true`);
  await evIn(agentWorld, readFileSync(resolve(here, "../content.js"), "utf8"));
  const mrun = (cmd) => evIn(agentWorld, `Promise.resolve(__deskhand.run(${JSON.stringify(cmd)})).then(JSON.stringify)`).then(JSON.parse);
  const msnap = (await mrun({ cmd: "snapshot" })).ok;
  const mid = (title) => findNode(msnap, "AXTextField", title).id;
  const val = (id) => ev(`document.getElementById(${JSON.stringify(id)}).value`);
  const focusOn = (id) => ev(`document.getElementById(${JSON.stringify(id)}).focus(); true`);

  // the browser's own date inputs take an ISO value, as their picker sets it
  await ev(`window.log.length = 0; true`);
  let d = await mrun({ cmd: "set", el: mid("Date of birth"), value: "1990-04-07" });
  check("a date input is set from an ISO date and read back", d.ok?.verified === true && d.ok.after === "1990-04-07" && d.ok.kind === "date" && (await val("born")) === "1990-04-07", JSON.stringify(d));
  check("its page hears input then change, as from the picker", JSON.stringify(await ev(`window.log`)) === JSON.stringify(["born input 1990-04-07 trusted=false", "born change 1990-04-07 trusted=false"]), JSON.stringify(await ev(`window.log`)));
  for (const [title, value, kind, held] of [["Interview time", "09:30", "time", "09:30"], ["Meeting", "2026-03-02 14:05", "datetime-local", "2026-03-02T14:05"], ["Start month", "2026-03", "month", "2026-03"], ["Week", "2026-W10", "week", "2026-W10"]]) {
    d = await mrun({ cmd: "set", el: mid(title), value });
    check(`a ${kind} input is set from ${value} and holds ${held}`, d.ok?.verified === true && d.ok.after === held && d.ok.kind === kind, JSON.stringify(d));
  }
  for (const [title, value] of [["Date of birth", "04/07/1990"], ["Date of birth", "1990-02-30"], ["Interview time", "9:30"], ["Week", "2026-10"], ["Date of birth", "tomorrow"]]) {
    check(`${title} refuses ${value}: it is not a value the browser would hold, and the field is untouched`, (await mrun({ cmd: "set", el: mid(title), value })).err === "invalid_input");
  }
  check("and none of those changed it", (await val("born")) === "1990-04-07");
  d = await mrun({ cmd: "set", el: mid("Date of birth"), value: "" });
  check("an empty value clears a date", d.ok?.verified === true && (await val("born")) === "", JSON.stringify(d));
  check("a card's expiry (a month input the page marks cc-exp) is a secret: never written", (await mrun({ cmd: "set", el: mid("Card expiry"), value: "2030-01" })).err === "unsupported");
  const fields = (await mrun({ cmd: "form" })).ok.fields;
  const fb = fields.find((f) => f.name === "Date of birth");
  check("the form list offers the date inputs to fill now", fb?.kind === "date" && fb.unsupported === undefined && fields.find((f) => f.name === "Week")?.value === "2026-W10", JSON.stringify(fb));

  // the masked fields: what the synthetic insert does to them (the failure this is about)
  await focusOn("start");
  let r = await mrun({ cmd: "type", text: "01152024" });
  check("the quiet mask: a synthetic insert looks filled and is reported verified...", r.ok?.verified === true && r.ok.after === "01152024", JSON.stringify(r));
  await ev(`document.getElementById("note").focus(); true`);
  check("...but the mask holds nothing, and the field empties when it loses focus", (await ev(`window.startMask()`)) === "" && (await val("start")) === "" && (await val("start_iso")) === "");
  await focusOn("end");
  r = await mrun({ cmd: "type", text: "01152024" });
  check("the strict mask: a synthetic insert is put back at once, and is not verified", r.ok?.verified === false && r.ok.after === "" && r.ok.before === "", JSON.stringify(r));

  // real typing, the way the extension does it through the debugger: probe and mark, check before each key, read back
  const ownWorldSees = [];
  const realType = async (text) => {
    const token = "tok-" + Math.random();
    const p = await mrun({ cmd: "real_probe", text, token });
    if (p.err || !p.ok.real) return { probe: p };
    // as the extension does: the agent's world hands over the element; its listeners are read where the page's live
    const obj = await evIn(agentWorld, `__deskhand.typeElement(${JSON.stringify(token)})`, false);
    const own = await cdp("DOMDebugger.getEventListeners", { objectId: obj.objectId, depth: 0 }, ms);
    const { result: { node } } = await cdp("DOM.describeNode", { objectId: obj.objectId }, ms);
    const { result: { object } } = await cdp("DOM.resolveNode", { backendNodeId: node.backendNodeId }, ms);
    const l = await cdp("DOMDebugger.getEventListeners", { objectId: object.objectId, depth: 0 }, ms);
    const keyDriven = (l.result?.listeners ?? []).some((x) => ["keydown", "keypress", "keyup"].includes(x.type));
    ownWorldSees.push((own.result?.listeners ?? []).length);
    let typed = 0;
    for (const ch of text) {
      const c = await mrun({ cmd: "real_check" });
      if (!c.ok?.same) return { probe: p, keyDriven, typed, stopped: c.ok?.why };
      const k = /^[0-9]$/.test(ch) ? { key: ch, code: `Digit${ch}`, windowsVirtualKeyCode: ch.charCodeAt(0) } : { key: ch, code: "", windowsVirtualKeyCode: 0 };
      await cdp("Input.dispatchKeyEvent", { type: "keyDown", ...k, text: ch, unmodifiedText: ch }, ms);
      await cdp("Input.dispatchKeyEvent", { type: "keyUp", ...k }, ms);
      typed++;
    }
    return { probe: p, keyDriven, typed, read: (await mrun({ cmd: "real_read" })).ok };
  };
  await ev(`document.getElementById("start").value = ""; document.getElementById("end").value = ""; true`);
  for (const id of ["start", "end"]) {
    await focusOn(id);
    r = await realType("01152024");
    check(`real keys fill the ${id === "start" ? "quiet" : "strict"} mask: the field lays them out, and the mask holds them`, r.keyDriven === true && r.typed === 8 && r.read?.after === "01/15/2024" && r.read.want === "01152024" && r.read.before === "" && (await ev(`window.${id}Mask()`)) === "01152024", JSON.stringify(r));
    await ev(`document.getElementById("note").focus(); true`);
    check(`and it stays filled after focus leaves: the form sends 2024-01-15`, (await val(id)) === "01/15/2024" && (await val(id + "_iso")) === "2024-01-15");
  }
  check("the agent's own world sees none of the page's listeners (why they are read in the page's world)", ownWorldSees.length === 2 && ownWorldSees.every((x) => x === 0), JSON.stringify(ownWorldSees));
  await focusOn("note");
  await ev(`document.getElementById("note").setSelectionRange(5, 5); true`);
  r = await realType("x");
  check("a plain text field has no key listener of its own: not key-driven, and real keys still type into it at the caret", r.keyDriven === false && r.read?.after === "hellox" && r.read.want === "hellox", JSON.stringify(r));
  await focusOn("pin");
  check("a field whose label says PIN is refused for real typing as for any typing", (await mrun({ cmd: "real_probe", text: "1234" })).err === "unsupported");
  await focusOn("born");
  check("a date input is not typed into: it is set with browser_fill", (await mrun({ cmd: "real_probe", text: "1990" })).err === "unsupported");
  // focus that moves mid-way stops the typing
  await ev(`document.getElementById("end").value = ""; true`);
  await focusOn("note");
  await mrun({ cmd: "real_probe", text: "ab" });
  await ev(`document.getElementById("pin").focus(); true`);
  check("when focus has moved since the probe, the check says so and nothing goes to the new field", JSON.stringify((await mrun({ cmd: "real_check" })).ok) === JSON.stringify({ same: false, why: "moved" }));
  await ev(`document.getElementById("note").setAttribute("aria-label", "Your password"); document.getElementById("note").focus(); true`);
  check("a field that turned into a secret since the probe is refused, and never read back", (await mrun({ cmd: "real_check" })).ok?.why === "refused" && (await mrun({ cmd: "real_read" })).ok?.secret === true);
  await ev(`document.getElementById("note").remove(); true`);
  check("a marked field that went away says so", (await mrun({ cmd: "real_check" })).ok?.why === "gone" && (await mrun({ cmd: "real_read" })).ok?.gone === true);
  // the caret, for the keys that move it
  await ev(`const n = document.getElementById("pin"); n.removeAttribute("inputmode"); document.querySelector('label[for=pin]').textContent = "Code name"; true`);
  await focusOn("end");
  await ev(`document.getElementById("end").value = "01/15/2024"; document.getElementById("end").setSelectionRange(1, 4); true`);
  r = await mrun({ cmd: "key_probe" });
  check("the key probe says focus is in a text field, not a select, and where the caret is", r.ok?.editable === true && r.ok.select === false && JSON.stringify(r.ok.caret) === "[1,4]", JSON.stringify(r));

  // ---- the security review's cases ----
  const snap2 = (await mrun({ cmd: "snapshot" })).ok;
  const nodeOf = (title) => { const stack = [snap2]; while (stack.length) { const n = stack.pop(); if (n.title === title) return n; stack.push(...(n.children ?? [])); } return null; };
  // a card's expiry, in each form it comes in, is a secret: never typed into, written or read
  for (const [id, what] of [["ccexp", "an expiry text box (MM / YY) by its label"], ["ccmm", "a month box (MM) next to a card number"], ["mmyy", "a box whose words are MM/YY and good thru"]]) {
    await focusOn(id);
    check(`${what} is refused for real typing and for typing`, (await mrun({ cmd: "real_probe", text: "0430" })).err === "unsupported" && (await mrun({ cmd: "type", text: "0430" })).err === "unsupported");
  }
  check("a month input next to a card number is a secret even unlabelled as one: never written", (await mrun({ cmd: "set", el: nodeOf("Billing month")?.id, value: "2031-02" })).err === "unsupported" && (await val("ccmon2")) === "2030-01");
  check("and its value, and a masked month's, are never read", nodeOf("Billing month")?.value === undefined && nodeOf("Month")?.value === undefined, JSON.stringify([nodeOf("Billing month"), nodeOf("Month")]));
  const payFields = (await mrun({ cmd: "form" })).ok.fields;
  const pf = (name) => payFields.find((f) => f.name === name);
  check("the form list marks the expiry fields secret and shows no value", ["Expiry", "Month", "Billing month", "Good thru"].every((n) => pf(n)?.secret === true && pf(n).value === undefined), JSON.stringify(["Expiry", "Month", "Billing month", "Good thru"].map(pf)));
  check("a start date and a ZIP next to a card are not card details", pf("Start date")?.secret === undefined && pf("Start date")?.value === "2026-01-02" && pf("ZIP")?.secret === undefined, JSON.stringify([pf("Start date"), pf("ZIP")]));
  // a date field the page turns into a password field while it is written: the answer holds nothing of its value
  d = await mrun({ cmd: "set", el: nodeOf("Flip date")?.id, value: "2024-05-06" });
  check("a date field that became a password field from its input handler is not verified and tells no value", d.ok?.verified === false && d.ok.secret === true && d.ok.before === undefined && d.ok.after === undefined, JSON.stringify(d));
  d = await mrun({ cmd: "set", el: nodeOf("Later flip date")?.id, value: "2024-05-06" });
  check("and one that became one a moment later neither", d.ok?.verified === false && d.ok.secret === true && d.ok.after === undefined, JSON.stringify(d));
  // a type attribute that names an Object property is not a date form
  for (const t of ["Odd type", "Odder type"]) {
    let e;
    try { e = await mrun({ cmd: "set", el: nodeOf(t)?.id, value: "x" }); } catch (x) { e = { threw: String(x) }; }
    check(`${t} (type=${t === "Odd type" ? "constructor" : "__proto__"}) is not taken for a date input: refused as any unknown type is, without throwing`, e.err === "unsupported" && e.threw === undefined, JSON.stringify(e));
  }
  // the key probe names a control whose value the arrows change
  for (const [id, control] of [["qty", "number"], ["r1", "radio"], ["sl", "slider"], ["born", "date"], ["other", ""]]) {
    await focusOn(id);
    r = await mrun({ cmd: "key_probe" });
    check(`the key probe says focus on #${id} is ${control ? `a ${control}` : "no value control"}`, r.ok?.control === control, JSON.stringify(r));
  }
  // focus inside a closed shadow root cannot be told from a password field
  for (const [host, inner] of [["x-secret", "xsInner"], ["a plain element", "closedInner"]]) {
    await ev(`window.${inner}.focus(); true`);
    r = await mrun({ cmd: "key_probe" });
    check(`focus in a closed shadow root of ${host} is opaque and a secret, its name untold`, r.ok?.kind === "opaque" && r.ok.secret === true && r.ok.field_name === "", JSON.stringify(r));
    check(`and nothing is typed there, synthetic or real`, (await mrun({ cmd: "type", text: "x" })).err === "unsupported" && (await mrun({ cmd: "real_probe", text: "x" })).err === "unsupported");
  }
  // only a field that looks like a mask is typed with real keys before a synthetic insert is tried
  await focusOn("start");
  check("a date mask (numeric, MM/DD/YYYY) looks like a mask", (await mrun({ cmd: "real_probe", text: "1", token: "t1" })).ok?.masked === true);
  await focusOn("other");
  check("a plain text field does not", (await mrun({ cmd: "real_probe", text: "1", token: "t2" })).ok?.masked === false);
  // real typing is bound to the field the probe judged
  check("a bound probe on the same field, still focused, goes", (await mrun({ cmd: "real_probe", text: "1", bind: "t2" })).ok?.real === true);
  check("one with a token the page agent does not hold is a conflict", (await mrun({ cmd: "real_probe", text: "1", bind: "nope" })).err === "conflict");
  await mrun({ cmd: "real_probe", text: "1", token: "t3" });
  await focusOn("qty");
  check("one where focus has moved since is a conflict", (await mrun({ cmd: "real_probe", text: "1", bind: "t3" })).err === "conflict");
  // the guard: focus moves between the check and the key; the key is held back and the next check says so
  await ev(`document.getElementById("other").value = "ab"; document.getElementById("ccnum").value = ""; true`);
  await focusOn("other");
  await mrun({ cmd: "real_probe", text: "7", token: "t4" });
  check("the check before the key passes", (await mrun({ cmd: "real_check" })).ok?.same === true);
  await focusOn("ccnum"); // the page moves focus to the card number before the key arrives
  await cdp("Input.dispatchKeyEvent", { type: "keyDown", key: "7", code: "Digit7", windowsVirtualKeyCode: 55, text: "7", unmodifiedText: "7" }, ms);
  await cdp("Input.dispatchKeyEvent", { type: "keyUp", key: "7", code: "Digit7", windowsVirtualKeyCode: 55 }, ms);
  await cdp("Input.insertText", { text: "8" }, ms);
  check("the key that arrived after focus moved went nowhere: not into the card number, not into the field", (await val("ccnum")) === "" && (await val("other")) === "ab", JSON.stringify([await val("ccnum"), await val("other")]));
  check("and the next check says it was held back", JSON.stringify((await mrun({ cmd: "real_check" })).ok) === JSON.stringify({ same: false, why: "moved", held: true }));
  check("the guard is down after that: a person's key goes where they type", await (async () => { await cdp("Input.dispatchKeyEvent", { type: "keyDown", key: "9", code: "Digit9", windowsVirtualKeyCode: 57, text: "9", unmodifiedText: "9" }, ms); await cdp("Input.dispatchKeyEvent", { type: "keyUp", key: "9", code: "Digit9", windowsVirtualKeyCode: 57 }, ms); return (await val("ccnum")) === "9"; })());
  // a Delete is guarded the same way
  await ev(`document.getElementById("other").value = "ab"; true`);
  await focusOn("other");
  await mrun({ cmd: "key_probe", mark: true, guard: true });
  await focusOn("ccnum");
  await cdp("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 }, ms);
  await cdp("Input.dispatchKeyEvent", { type: "keyUp", key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 }, ms);
  check("a Backspace that arrives after focus moved is held back", (await val("ccnum")) === "9" && (await mrun({ cmd: "key_probe", moved: true })).ok?.held === true);

  // ---- the second review's cases ----
  const key = async (ch) => {
    const k = { key: ch, code: /^[0-9]$/.test(ch) ? `Digit${ch}` : `Key${ch.toUpperCase()}`, windowsVirtualKeyCode: ch.toUpperCase().charCodeAt(0) };
    await cdp("Input.dispatchKeyEvent", { type: "keyDown", ...k, text: ch, unmodifiedText: ch }, ms);
    await cdp("Input.dispatchKeyEvent", { type: "keyUp", ...k }, ms);
  };
  // a page listener registered before the agent hides the keys from the guard: the agent cannot stop that key, but it
  // knows it never saw it, and typing stops there (at most that one key of the agent's own text, never the person's)
  await ev(`document.getElementById("other").value = "ab"; document.getElementById("pw").value = "hunter2"; true`);
  await focusOn("other");
  await mrun({ cmd: "real_probe", text: "bc", token: "t5" });
  check("blinded: the check before the first key passes", (await mrun({ cmd: "real_check" })).ok?.same === true);
  await ev(`window.blind = true; document.getElementById("pw").focus(); true`); // the page strobes focus to its password field
  await key("b");
  const leaked = await ev(`document.getElementById("pw").value.length - 7`);
  check("blinded: the next check says the key was never seen by the guard, and typing stops", JSON.stringify((await mrun({ cmd: "real_check" })).ok) === JSON.stringify({ same: false, why: "unguarded", unguarded: true }), String(leaked));
  check("blinded: the one key that got past is the agent's own text (residual, documented)", leaked <= 1 && (await val("other")) === "ab");
  await focusOn("other");
  await mrun({ cmd: "real_probe", text: "c", token: "t6" });
  await mrun({ cmd: "real_check" });
  await key("c");
  check("blinded, with focus left where it was: the read-back still says the key was unguarded (fail safe)", (await mrun({ cmd: "real_read" })).ok?.unguarded === true);
  await ev(`window.blind = false; true`);
  // a guard that saw its key says nothing more than before
  await mrun({ cmd: "real_probe", text: "d", token: "t7" });
  await mrun({ cmd: "real_check" });
  await key("d");
  const seenRead = (await mrun({ cmd: "real_read" })).ok;
  check("a key the guard saw go into its field is neither held nor unguarded", seenRead?.held === undefined && seenRead?.unguarded === undefined && seenRead?.after?.endsWith("d"), JSON.stringify(seenRead));
  // the field turns into a password field from its own keydown handler: the key's text is held back
  await ev(`document.getElementById("flipkey").type = "text"; document.getElementById("flipkey").value = "jo"; window.flipOnKey = true; true`);
  await focusOn("flipkey");
  await mrun({ cmd: "real_probe", text: "e", token: "t8" });
  check("flip: the check before the key passes", (await mrun({ cmd: "real_check" })).ok?.same === true);
  await key("e");
  check("flip: the field that became a secret on the key's own keydown did not get the character", (await val("flipkey")) === "jo", await val("flipkey"));
  check("flip: and the next check says the key was held back because the field is now a secret", JSON.stringify((await mrun({ cmd: "real_check" })).ok) === JSON.stringify({ same: false, why: "refused", held: true }));
  await ev(`window.flipOnKey = false; document.getElementById("flipkey").type = "text"; true`);
  // the "gone" check reports a held key once: the read-back after it does not count it again
  await ev(`document.getElementById("other").value = "ab"; true`);
  await focusOn("other");
  await mrun({ cmd: "real_probe", text: "f", token: "t9" });
  await mrun({ cmd: "real_check" });
  await focusOn("qty");
  await key("4");
  await ev(`document.getElementById("other").remove(); true`);
  const gone = (await mrun({ cmd: "real_check" })).ok;
  const goneRead = (await mrun({ cmd: "real_read" })).ok;
  check("a held key with the field gone is said once (by the check), not again by the read-back", gone?.why === "gone" && gone.held === true && goneRead?.gone === true && goneRead.held === undefined, JSON.stringify([gone, goneRead]));
  // a refused key stands the guard down
  await focusOn("flipkey");
  await mrun({ cmd: "key_probe", mark: true, guard: true });
  await mrun({ cmd: "guard_off" });
  await focusOn("qty");
  await ev(`document.getElementById("qty").value = ""; true`);
  await key("5");
  check("after guard_off a key goes where focus is (the person's keys are not held back)", (await val("qty")) === "5" && (await mrun({ cmd: "key_probe", moved: true })).ok?.held === undefined);
  // ---- the third review's cases: the guard blinded in part, a guard that runs out of time, guards stood down by name ----
  const sleep = (ms) => new Promise((res) => setTimeout(res, ms));
  let seq = 1000;
  // as the extension types: a check before every key, and the read-back after the last
  const typeAll = async (text) => {
    const checks = [];
    for (const ch of text) {
      const c = (await mrun({ cmd: "real_check", n: ++seq })).ok;
      checks.push(c);
      if (!c.same) return { checks, stop: c };
      await key(ch);
    }
    await sleep(30);
    return { checks, read: (await mrun({ cmd: "real_read" })).ok };
  };
  const pwVal = () => ev(`document.getElementById("pw").value`);
  // #other was taken out by the test above: put a fresh one back, and the page's tricks off
  const reset = async () => {
    await ev(`(() => { window.onOtherKey = ""; window.blindEdit = false; window.blind = false; window.stall = 0; document.getElementById("other")?.remove();
      const o = document.createElement("input"); o.id = "other"; o.setAttribute("aria-label", "Other"); o.value = "ab"; document.getElementById("odd").append(o);
      document.getElementById("pw").value = "SECRET"; return true; })()`);
    await focusOn("other");
  };
  // bounce: the key down handler puts focus on the password field and back a moment later; the key press and the edit are
  // hidden from the guard. Before, all of "xyz" went into the password field while every check said all was well.
  await reset();
  await mrun({ cmd: "real_probe", text: "xyz", token: "u1" });
  await ev(`window.blindEdit = true; window.onOtherKey = "bounce"; true`);
  let tr = await typeAll("xyz");
  await sleep(30);
  check("bounce: a key whose edit the guard never saw stops typing as unguarded, after the first key", tr.stop?.why === "unguarded" && tr.stop.unguarded === true && tr.checks.length === 2, JSON.stringify(tr));
  check("bounce: at most that one key of the agent's own text reached the password field (the residual), never the rest", (await pwVal()).length <= "SECRET".length + 1 && !(await pwVal()).includes("y"), await pwVal());
  // move: the key down handler puts focus on the password field
  await reset();
  await mrun({ cmd: "real_probe", text: "a", token: "u2" });
  await ev(`window.blindEdit = true; window.onOtherKey = "move"; true`);
  tr = await typeAll("a");
  check("move: the read-back says the key was unguarded (not that focus merely moved, nor that it was held back)", tr.read?.unguarded === true && tr.read.held === undefined, JSON.stringify(tr));
  await reset();
  await mrun({ cmd: "real_probe", text: "ab", token: "u3" });
  await ev(`window.blindEdit = true; window.onOtherKey = "move"; true`);
  tr = await typeAll("ab");
  check("move: and the check after it says unguarded, not moved", tr.stop?.why === "unguarded" && tr.stop.held === undefined, JSON.stringify(tr));
  // flip: the key down handler turns the field itself into a password field
  await reset();
  await mrun({ cmd: "real_probe", text: "ef", token: "u4" });
  await ev(`window.blindEdit = true; window.onOtherKey = "flip"; true`);
  tr = await typeAll("ef");
  check("flip, with the edit hidden: the check after the key says unguarded, and typing stops", tr.stop?.why === "unguarded" && tr.checks.length === 2, JSON.stringify(tr));
  // the same three with nothing hidden are held back, as before
  for (const how of ["move", "bounce", "flip"]) {
    await reset();
    await mrun({ cmd: "real_probe", text: "gh", token: "u5" + how });
    await ev(`window.onOtherKey = ${JSON.stringify(how)}; true`);
    tr = await typeAll("gh");
    check(`${how}, nothing hidden: the key is held back and the check says so`, tr.stop?.held === true && tr.stop.why === (how === "flip" ? "refused" : "moved") && (await pwVal()) === "SECRET", JSON.stringify([tr, await pwVal()]));
  }
  // a page listener that stalls the key past the guard's time, and moves focus: the guard ran out, and says unguarded
  await reset();
  await mrun({ cmd: "real_probe", text: "s", token: "u6" });
  await ev(`window.stall = 2100; window.onOtherKey = "move"; true`);
  tr = await typeAll("s");
  check("stalled past the guard's time: the read-back says unguarded (before, it said nothing)", tr.read?.unguarded === true, JSON.stringify(tr));
  await ev(`window.stall = 0; window.onOtherKey = ""; true`);
  await focusOn("other");
  await ev(`document.getElementById("other").value = "ab"; true`);
  await key("q");
  check("and a guard past its time holds nothing back: the person's key goes in", (await val("other")) === "abq");
  // a mask that cancels the key down is not unguarded: nothing was typed anywhere (the strict mask, typed key by key)
  await ev(`document.getElementById("end").value = ""; true`);
  await focusOn("end");
  await mrun({ cmd: "real_probe", text: "0115", token: "u7" });
  tr = await typeAll("0115");
  check("a mask that builds its value from key downs (cancelling them) is typed in full, never unguarded", tr.read?.unguarded === undefined && tr.read?.held === undefined && tr.checks.length === 4 && tr.checks.every((c) => c.same === true), JSON.stringify(tr));
  // Backspace with the edit hidden and focus moved by its key down: unguarded
  await reset();
  await mrun({ cmd: "key_probe", mark: true, guard: true });
  await ev(`window.blindEdit = true; window.onOtherKey = "move"; true`);
  await cdp("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 }, ms);
  await cdp("Input.dispatchKeyEvent", { type: "keyUp", key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 }, ms);
  r = (await mrun({ cmd: "key_probe", moved: true })).ok;
  check("a Backspace whose edit the guard never saw, with focus moved, is unguarded", r?.unguarded === true && r.held === undefined, JSON.stringify(r));
  // a Backspace with nothing to delete makes no edit: its key down alone is enough, while focus stays
  await reset();
  await ev(`document.getElementById("other").setSelectionRange(0, 0); true`);
  await mrun({ cmd: "key_probe", mark: true, guard: true });
  await cdp("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 }, ms);
  await cdp("Input.dispatchKeyEvent", { type: "keyUp", key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 }, ms);
  r = (await mrun({ cmd: "key_probe", moved: true })).ok;
  check("a Backspace at the start of a field (nothing to delete) is neither held nor unguarded", r?.unguarded === undefined && r?.held === undefined && (await val("other")) === "ab", JSON.stringify(r));
  await ev(`document.getElementById("other").setSelectionRange(2, 2); true`);
  await mrun({ cmd: "key_probe", mark: true, guard: true });
  await cdp("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 }, ms);
  await cdp("Input.dispatchKeyEvent", { type: "keyUp", key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 }, ms);
  r = (await mrun({ cmd: "key_probe", moved: true })).ok;
  check("a Backspace that deletes, seen to its edit, is neither", r?.unguarded === undefined && r?.held === undefined && (await val("other")) === "a", JSON.stringify(r));
  // a Backspace held back because the field became a secret says why
  await reset();
  await mrun({ cmd: "key_probe", mark: true, guard: true });
  await ev(`window.onOtherKey = "flip"; true`);
  await cdp("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 }, ms);
  await cdp("Input.dispatchKeyEvent", { type: "keyUp", key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 }, ms);
  r = (await mrun({ cmd: "key_probe", moved: true })).ok;
  check("a Backspace held back because its field became a secret says refused", r?.held === true && r.why === "refused" && (await val("other")) === "ab", JSON.stringify(r));
  // a held or unguarded key is still said when the field is gone
  await reset();
  await mrun({ cmd: "real_probe", text: "k", token: "u8" });
  await mrun({ cmd: "real_check", n: ++seq });
  await ev(`window.blind = true; true`);
  await key("k");
  await ev(`window.blind = false; document.getElementById("other").remove(); true`);
  r = (await mrun({ cmd: "real_check", n: ++seq })).ok;
  check("an unguarded key with the field gone is still said", r?.why === "gone" && r.unguarded === true, JSON.stringify(r));
  // the read-back after a check with no key after it says nothing of the guard; after a lost check, what that check found
  await reset();
  await mrun({ cmd: "real_probe", text: "m", token: "u9" });
  await mrun({ cmd: "real_check", n: ++seq });
  check("a read-back after a check that no key followed says nothing of the guard", (await mrun({ cmd: "real_read", last: "check" })).ok?.unguarded === undefined);
  await mrun({ cmd: "real_probe", text: "m", token: "u10" });
  await mrun({ cmd: "real_check", n: ++seq });
  check("without saying so, a guard with no key seen fails safe as unguarded", (await mrun({ cmd: "real_read" })).ok?.unguarded === true);
  await mrun({ cmd: "real_probe", text: "mn", token: "u11" });
  await mrun({ cmd: "real_check", n: ++seq });
  await ev(`window.blind = true; true`);
  await key("m");
  await ev(`window.blind = false; true`);
  const lostN = ++seq;
  await mrun({ cmd: "real_check", n: lostN }); // its answer is lost: it found the key unguarded
  check("a read-back after a lost check says what that check found", (await mrun({ cmd: "real_read", last: "lost", n: lostN })).ok?.unguarded === true);
  await mrun({ cmd: "real_probe", text: "mn", token: "u12" });
  await mrun({ cmd: "real_check", n: ++seq });
  await ev(`window.blind = true; true`);
  await key("m");
  await ev(`window.blind = false; true`);
  check("and after a check that never ran, what the guard found", (await mrun({ cmd: "real_read", last: "lost", n: ++seq })).ok?.unguarded === true);
  // a field already full (maxlength): the key makes no edit
  await reset();
  await ev(`document.getElementById("other").maxLength = 2; true`);
  await mrun({ cmd: "real_probe", text: "z", token: "u13" });
  tr = await typeAll("z");
  check("a key into a full field (maxlength) still reaches the guard as an edit: not unguarded, and nothing goes in", tr.read?.unguarded === undefined && tr.read?.after === "ab", JSON.stringify(tr));
  // text put in as an input method would (a character with no key, a line break) is followed by its edit alone
  await reset();
  await mrun({ cmd: "real_probe", text: "é", token: "u14" });
  await mrun({ cmd: "real_check", n: ++seq });
  await cdp("Input.insertText", { text: "é" }, ms);
  r = (await mrun({ cmd: "real_read" })).ok;
  check("a character put in with no key is seen by its edit: neither held nor unguarded", r?.unguarded === undefined && r?.held === undefined && r?.after === "abé", JSON.stringify(r));
  // a check the extension gave up on (its read-back said it was lost) and that reaches the page after that read-back arms nothing
  await reset();
  await mrun({ cmd: "real_probe", text: "q", token: "u15" });
  const lateN = ++seq;
  await mrun({ cmd: "real_read", last: "lost", n: lateN });
  r = (await mrun({ cmd: "real_check", n: lateN })).ok;
  check("a check that arrives after the read-back that called it lost answers without arming a guard", r?.same === false && r.guard === undefined, JSON.stringify(r));
  await focusOn("qty");
  await ev(`document.getElementById("qty").value = ""; true`);
  await key("8");
  check("so the person's key goes where they type, and nothing is held back or unguarded", (await val("qty")) === "8" && (await mrun({ cmd: "key_probe", moved: true })).ok?.held === undefined);
  r = (await mrun({ cmd: "real_check", n: lateN + 1 })).ok;
  check("a later check is armed as usual", r?.same !== undefined && (r.same === false || typeof r.guard === "number"), JSON.stringify(r));
  // a stand-down that names a check (one whose answer never came) takes down the guard that check armed, and keeps it from arming one later
  await reset();
  await mrun({ cmd: "real_probe", text: "q", token: "u16" });
  const chk = ++seq;
  const armedBy = (await mrun({ cmd: "real_check", n: chk })).ok;
  await mrun({ cmd: "guard_off", check: chk });
  await focusOn("qty");
  await ev(`document.getElementById("qty").value = ""; true`);
  await key("9");
  check("a stand-down naming a check takes down the guard that check armed", armedBy?.same === true && (await val("qty")) === "9" && (await mrun({ cmd: "key_probe", moved: true })).ok?.held === undefined);
  await reset();
  await mrun({ cmd: "real_probe", text: "q", token: "u17" });
  await mrun({ cmd: "guard_off", check: ++seq });
  r = (await mrun({ cmd: "real_check", n: seq })).ok;
  check("and it keeps that check from arming one if it arrives after", r?.same === false && r.guard === undefined, JSON.stringify(r));
  // a stand-down names its guard: one that waited (behind a dialog) does not take down a guard armed since
  await reset();
  const g1 = (await mrun({ cmd: "key_probe", mark: true, guard: true })).ok?.guard;
  await mrun({ cmd: "guard_off", guard: g1 });
  const g2 = (await mrun({ cmd: "key_probe", mark: true, guard: true })).ok?.guard;
  await mrun({ cmd: "guard_off", guard: g1 }); // a late one, for the first guard
  await focusOn("qty");
  await ev(`document.getElementById("qty").value = ""; true`);
  await key("6");
  check("a stand-down for an older guard leaves the newer one armed (the key that went elsewhere is held back)", typeof g1 === "number" && g2 === g1 + 1 && (await val("qty")) === "" && (await mrun({ cmd: "key_probe", moved: true })).ok?.held === true);
  await mrun({ cmd: "key_probe", mark: true, guard: true });
  await mrun({ cmd: "guard_off" });
  await key("7");
  check("a stand-down naming no guard takes down whichever is armed", (await val("qty")) === "7");

  // Up and Down in a one-line text box: the probe says it is one; a text area is not
  for (const [id, line] of [["flipkey", true], ["ta", false], ["qty", true]]) {
    await focusOn(id);
    r = await mrun({ cmd: "key_probe" });
    check(`the key probe says #${id} is ${line ? "" : "not "}a one-line box`, r.ok?.single_line === line, JSON.stringify(r));
  }
  await cdp("Target.closeTarget", { targetId: mt });
}

// ---- a card's expiry with no form around it, and the names pages give a card number ----
{
  const { result: { targetId: ct } } = await cdp("Target.createTarget", { url: "about:blank" });
  const { result: { sessionId: cs } } = await cdp("Target.attachToTarget", { targetId: ct, flatten: true });
  await cdp("Runtime.enable", {}, cs);
  const cev = async (expression) => {
    const r = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, cs);
    if (r.result?.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails.exception?.description ?? r.result.exceptionDetails));
    return r.result.result.value;
  };
  const deep = (n, inner) => "<div>".repeat(n) + inner + "</div>".repeat(n);
  const html = [
    `<div class="pay"><div><input id="cn" name="cardnumber"></div><div class="row"><input id="mm" placeholder="Month"><input id="yy" placeholder="Year"><input id="mi" type="month" aria-label="Valid"></div></div>`,
    `<div><input id="es" aria-label="Fecha de vencimiento"></div>`,
    `<div><input id="de" aria-label="Gültig bis"></div>`,
    `<div><input id="jp" aria-label="有効期限"></div>`,
    `<div><input id="pp" aria-label="Passport expiry date"></div>`,
    `<div><input id="c2" name="ccnum"><input id="c3" id2="x" name="card-num"><input id="c4" name="card_number"><input id="c5" name="CardNumber"></div>`,
    `<div><input id="discard" aria-label="Discard numbers"></div>`,
    `<section id="far">${deep(7, `<input id="bm" type="month" aria-label="Birth month">`)}</section>`,
  ].join("");
  await cev(`document.body.innerHTML = ${JSON.stringify(html)}; (globalThis.chrome ??= {}).runtime = { sendMessage: () => {} }; true`);
  await cev(readFileSync(resolve(here, "../content.js"), "utf8"));
  const crun = (cmd) => cev(`Promise.resolve(__deskhand.run(${JSON.stringify(cmd)})).then(JSON.stringify)`).then(JSON.parse);
  const refused = async (id) => { await cev(`document.getElementById(${JSON.stringify(id)}).focus(); true`); return (await crun({ cmd: "type", text: "04" })).err === "unsupported" && (await crun({ cmd: "real_probe", text: "04" })).err === "unsupported"; };
  for (const [id, what] of [["cn", "a card number named only cardnumber"], ["c2", "one named ccnum"], ["c3", "one named card-num"], ["c4", "one named card_number"], ["c5", "one named CardNumber"]]) check(`${what} is a secret`, await refused(id));
  for (const [id, what] of [["mm", "a Month text box"], ["yy", "a Year text box"]]) check(`${what} next to a card number with no form around them is a card expiry`, await refused(id));
  const fields = (await crun({ cmd: "form" })).ok.fields;
  const byName = (n) => fields.find((f) => f.name === n);
  check("so is a month input next to it, by its type alone", byName("Valid")?.secret === true && byName("Valid").value === undefined, JSON.stringify(byName("Valid")));
  for (const [id, what] of [["es", "Fecha de vencimiento"], ["de", "Gültig bis"], ["jp", "有効期限"]]) check(`an expiry in other words (${what}) is a secret, card or not`, await refused(id));
  check("a passport's expiry is refused too: it cannot safely be told from a card's (fails safe)", await refused("pp"));
  check("a field whose words merely contain 'card num' inside another word is not a card number", !(await refused("discard")));
  check("a birth month far from any card (beyond the few elements around it) is not a card detail", byName("Birth month")?.secret === undefined && byName("Birth month")?.kind === "month", JSON.stringify(byName("Birth month")));
  // more names for a card number; words for a card in other languages, as whole words only
  await cev(`document.body.innerHTML = ${JSON.stringify(`<div><input id="n1" name="cardnumbers"><input id="n2" name="ccnum1"><input id="n3" name="mycardnumber"></div>`)}; true`);
  for (const [id, what] of [["n1", "cardnumbers"], ["n2", "ccnum1"], ["n3", "mycardnumber"]]) check(`a card number named ${what} is a secret`, await refused(id));
  for (const [word, card] of [["Landkarte", false], ["Descartar", false], ["Menu à la carte", false], ["Kreditkarte", true], ["Número de tarjeta", true], ["Numéro de carte", true]]) {
    await cev(`document.body.innerHTML = ${JSON.stringify(`<section><div><input aria-label="${word}"></div><div><input id="mo" aria-label="Month"></div></section>`)}; true`);
    check(`a Month box next to "${word}" is ${card ? "" : "not "}a card expiry${card ? "" : " (no card word: only one inside another word, or à la carte)"}`, (await refused("mo")) === card);
  }
  // a big page: the card fields are found once per command, not once per field and ancestor
  const filler = `<div id="fill">${"<span></span>".repeat(50000)}</div>`;
  const months = Array.from({ length: 200 }, (_, i) => `<div><div><div><input id="m${i}" placeholder="Month"></div></div></div>`).join("");
  // timed in the page, after the page has been laid out once (as a page the agent reads has been)
  const timed = async (cmd) => JSON.parse(await cev(`(() => { const t0 = performance.now(); const r = __deskhand.run(${JSON.stringify(cmd)}); return JSON.stringify({ took: Math.round(performance.now() - t0), r }); })()`));
  await cev(`document.body.innerHTML = ${JSON.stringify(`<div id="big">${months}<div><input id="cardn" name="cardnumber"></div></div>${filler}`)}; document.body.offsetHeight; true`);
  let { took, r: { ok: { fields: f } } } = await timed({ cmd: "form" });
  check(`200 Month boxes on a 50,000-element page: the form list takes well under 200 ms (${took} ms)`, took < 200, String(took));
  check("and a card number after 200 other fields under the same element is still found: every Month box there is a card expiry", f.filter((x) => x.name === "Month").length > 0 && f.filter((x) => x.name === "Month").every((x) => x.secret === true && x.value === undefined), JSON.stringify(f.slice(0, 2)));
  const monthsTyped = Array.from({ length: 300 }, (_, i) => `<div><div><div><div><div><input id="t${i}" type="month" aria-label="Birth month ${i}"></div></div></div></div></div>`).join("");
  await cev(`document.body.innerHTML = ${JSON.stringify(`<div id="big">${monthsTyped}</div>${filler}`)}; document.body.offsetHeight; true`);
  ({ took, r: { ok: { fields: f } } } = await timed({ cmd: "form" }));
  check(`300 month inputs at depth 5 with no card: the form list takes well under 200 ms (${took} ms), and none is a secret`, took < 200 && f.length > 0 && f.every((x) => x.secret === undefined), String(took));
  ({ took } = await timed({ cmd: "snapshot" }));
  check(`and so does the snapshot (${took} ms)`, took < 200, String(took));
  await cdp("Target.closeTarget", { targetId: ct });
}

// ---- stable names for containers (R6.10): the daemon finds an element again by what is above it ----
{
  await evaluate(`document.body.innerHTML = ${JSON.stringify(`
    <div role="region" id="wiz"><label>Email <input id="em"></label><p id="msg"></p><button>Next</button></div>
    <div role="dialog" aria-label="Upload"><button>Choose file</button></div>
    <div role="group" aria-labelledby="hd"><h2 id="hd">Billing</h2><input aria-label="Street"></div>
    <div role="region" title="Notes"><button>Save</button></div>
    <form><input aria-label="Plain"></form>`)}; true`);
  const s1 = (await run({ cmd: "snapshot" })).ok;
  const region = all(s1).find((x) => x.role === "AXGroup" && /^Email/.test(x.title ?? ""));
  check("a role=region with no label is titled by its words and says it was given no name (anchor \"\")", !!region && region.anchor === "", JSON.stringify(region && { t: region.title, a: region.anchor }));
  check("a container named on purpose needs no anchor: its title is its name", all(s1).filter((x) => ["Upload", "Billing", "Notes"].includes(x.title)).every((x) => x.anchor === undefined) && findNode(s1, "AXGroup", "Upload"));
  check("a plain <form> and the controls carry no anchor", all(s1).filter((x) => x.role !== "AXGroup" || x.title === "").every((x) => x.anchor === undefined));
  await evaluate(`document.getElementById("msg").textContent = "resume.pdf attached"; true`);
  const s2 = (await run({ cmd: "snapshot" })).ok;
  const region2 = all(s2).find((x) => x.role === "AXGroup" && /^Email/.test(x.title ?? ""));
  check("the words inside change the container's title and not its anchor", region2.title !== region.title && /resume\.pdf/.test(region2.title) && region2.anchor === "", JSON.stringify(region2 && { t: region2.title, a: region2.anchor }));
  check("an element inside it is still named the same, wherever it now sits", findNode(region2, "AXTextField", "Email")?.title === "Email" && findNode(region2, "AXButton", "Next"));
  // the anchor is sent, never shown to the model by this file: only the daemon reads it
  check("the page's own words in a long container title are cut as before", all(s2).every((x) => (x.title ?? "").length <= 120));
}

// ---- size guard ----
await evaluate(`document.body.insertAdjacentHTML('beforeend', '<ul id="big">' + Array.from({length: 5000}, (_, i) => '<li><a href="/p' + i + '">link number ' + i + ' with some words</a></li>').join('') + '</ul>'); true`);
const big = (await run({ cmd: "snapshot" })).ok;
const size = JSON.stringify(big).length;
check(`a 5000-link page still fits the 1 MiB native-message limit (${size} bytes)`, size < 1_000_000, String(size));
check("a truncated page says so", all(big).some((x) => /truncated/.test(x.value ?? "")));

console.log(failed === 0 ? "\nall checks passed" : `\n${failed} check(s) failed`);
process.exit(failed === 0 ? 0 : 1);
