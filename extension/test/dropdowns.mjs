// R6.7: the page agent's part of `browser_select_option` on a dropdown the page built, in a real headless Chromium (DevTools
// protocol, no npm packages). The fixture (dropdowns.html) has a react-select-like combobox whose menu is a portal at the end of
// <body>, a ul/li list behind a button, a typeahead, two options with one label, a disabled option, and things that are not dropdowns
// or must not be pressed. The daemon's steps are played here with the page agent's own commands (click, set, key), as the engine
// sends them; `dropdown` only reads.
//   node extension/test/dropdowns.mjs   -> exit 0 pass, 1 fail, 77 skipped (no Chromium/Node support)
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

const { result: { targetId } } = await cdp("Target.createTarget", { url: pathToFileURL(join(here, "dropdowns.html")).href });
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
const snap = async () => all((await run({ cmd: "snapshot" })).ok);
const idOf = async (role, title) => (await snap()).find((x) => x.role === role && x.title === title)?.id;
const drop = async (el, wait_ms = 0, done = false) => (await run({ cmd: "dropdown", el, wait_ms, done })).ok;
const labels = (s) => (s?.options ?? []).map((o) => o.label).join("|");
const pick = (s, label) => s.options.find((o) => o.label === label)?.id;
const DOWN = { key: "ArrowDown", code: "ArrowDown", key_code: 40 };
const ESC = { key: "Escape", code: "Escape", key_code: 27 };

let failed = 0;
const check = (name, ok, extra = "") => { console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : "  " + extra}`); if (!ok) failed++; };

// ---- what is a dropdown ----
let loc = await idOf("AXPopUpButton", "Location");
let state = await idOf("AXButton", "Choose a state");
let city = await idOf("AXPopUpButton", "City");
let campus = await idOf("AXButton", "Campus");
const plan = await idOf("AXPopUpButton", "Plan");
const more = await idOf("AXButton", "More actions");
const sub = await idOf("AXButton", "Pick and send");
const pin = await idOf("AXPopUpButton", "PIN");
const submit = await idOf("AXButton", "Submit application");
check("the fixture's controls are all in the outline", [loc, state, city, campus, plan, more, sub, pin, submit].every((x) => x !== undefined));
const kinds = {};
for (const [k, id] of Object.entries({ loc, state, city, campus, plan, more, sub, pin, submit })) kinds[k] = await drop(id);
check("a combobox, a button with a list beside it, a typeahead and a listbox button are dropdowns the page built",
  ["loc", "state", "city", "campus"].every((k) => kinds[k].kind === "custom"), JSON.stringify(kinds));
check("a native select is a select, to be chosen the ordinary way", kinds.plan.kind === "select" && Object.keys(kinds.plan).length === 1, JSON.stringify(kinds.plan));
check("a menu button (aria-haspopup menu) and a plain button are not dropdowns", kinds.more.kind === "none" && kinds.submit.kind === "none", JSON.stringify([kinds.more, kinds.submit]));
check("comboboxes that take typing are typeaheads; buttons are not", kinds.loc.typeahead && kinds.city.typeahead && !kinds.state.typeahead && !kinds.campus.typeahead);
check("a button that would submit its form is said to", kinds.sub.submits === true && !kinds.state.submits, JSON.stringify(kinds.sub));
check("a secret is said to be one and nothing of it is read", kinds.pin.secret === true && !JSON.stringify(kinds.pin).includes("hunter2") && kinds.pin.value === undefined, JSON.stringify(kinds.pin));
check("closed dropdowns show what they hold, and the always-visible list nearby is not taken for theirs",
  kinds.state.value === "Choose a state" && kinds.state.open === false && kinds.state.options.length === 0 && kinds.loc.value === "Select..." && kinds.loc.open === false, JSON.stringify([kinds.state, kinds.loc]));

// ---- (2) a ul/li list behind a button ----
await drop(state);
await run({ cmd: "click", el: state });
const s1 = await drop(state, 1000);
check("pressing the button shows its list, read with an id per option, and where the control is now", s1.control === state && s1.open && labels(s1) === "Alabama|California|Colorado|New York|New York City" && s1.options.every((o) => typeof o.id === "string"), JSON.stringify(s1));
const tree = await snap();
check("the listed options are menu items in the outline, titled with their labels, at the same ids",
  s1.options.every((o) => tree.find((x) => x.id === o.id)?.role === "AXMenuItem" && tree.find((x) => x.id === o.id)?.title === o.label), JSON.stringify(tree.filter((x) => x.role === "AXMenuItem")));
await run({ cmd: "click", el: pick(s1, "California") });
const s1done = await drop(state, 0, true);
check("pressing an option chooses it: the control shows it and the list is closed", s1done.value === "California" && s1done.open === false, JSON.stringify(s1done));
check("after the read-back the options are no longer menu items", !(await snap()).some((x) => x.role === "AXMenuItem"));

// ---- (1) react-select-like: opens on mousedown or typing, menu in a portal at the end of <body> ----
// ids are positions in the latest read, as the daemon's are: read again before each control is named
loc = await idOf("AXPopUpButton", "Location");
await drop(loc);
await run({ cmd: "click", el: loc });
const r0 = await drop(loc, 300);
check("a scripted click does not open a list that opens on mousedown (the daemon then types)", !r0.open && r0.options.length === 0, JSON.stringify(r0));
check("typing into it is allowed: it is not a secret", (await run({ cmd: "set", el: loc, value: "Ala" })).ok?.verified === true);
const r1 = await drop(loc, 1000);
check("the filtered list in the portal is found", r1.open && labels(r1) === "Alabama|Alaska", JSON.stringify(r1));
check("the portal's options are at the end of the page, not inside the control", await evaluate(`document.body.lastElementChild.className === "rs__menu"`));
await run({ cmd: "click", el: pick(r1, "Alaska") });
const r1done = await drop(loc, 0, true);
check("the choice shows beside the input (single value), and the menu is gone", r1done.value === "Alaska" && !r1done.open, JSON.stringify(r1done));
// (5) a disabled option
await run({ cmd: "set", el: loc, value: "Haw" });
const r2 = await drop(loc, 1000);
check("a disabled option is listed as disabled", r2.options.length === 1 && r2.options[0].label === "Hawaii" && r2.options[0].disabled === true, JSON.stringify(r2));
await run({ cmd: "key", key: ESC });
const r2done = await drop(loc, 0, true);
check("Escape closes it and the choice is unchanged", !r2done.open && r2done.value === "Alaska", JSON.stringify(r2done));
// the keyboard way in
await drop(loc);
await run({ cmd: "focus", el: loc });
await run({ cmd: "key", key: DOWN });
const r3 = await drop(loc, 1000);
check("Down opens the whole list", labels(r3) === "Alabama|Alaska|California|Colorado|Hawaii|New York", JSON.stringify(r3));
await run({ cmd: "key", key: ESC });
await drop(loc, 0, true);

// ---- (3) a typeahead that writes the choice into its box ----
city = await idOf("AXPopUpButton", "City");
await drop(city);
await run({ cmd: "click", el: city });
check("its list stays hidden until it is typed into", !(await drop(city, 200)).open);
await run({ cmd: "set", el: city, value: "Bo" });
const t1 = await drop(city, 1000);
check("typing filters its named list (aria-controls)", labels(t1) === "Boston|Boulder", JSON.stringify(t1));
await run({ cmd: "click", el: pick(t1, "Boulder") });
const t1done = await drop(city, 0, true);
check("the chosen label is what the box holds", t1done.value === "Boulder" && !t1done.open, JSON.stringify(t1done));

// ---- (4) two options with one label ----
campus = await idOf("AXButton", "Campus");
await drop(campus);
await run({ cmd: "click", el: campus });
const c1 = await drop(campus, 1000);
const springs = c1.options.filter((o) => o.label === "Springfield");
check("two options with the same label are both listed, with ids of their own", springs.length === 2 && springs[0].id !== springs[1].id, JSON.stringify(c1));
await run({ cmd: "key", key: ESC });
await drop(campus, 0, true);

// ---- a list put before its button: the button's position moves, and the listing says where it is now ----
const shift = await idOf("AXButton", "Shift");
await drop(shift);
await run({ cmd: "click", el: shift });
const h1 = await drop(shift, 1000);
check("a list shown before its control is found, and the control's new position given", labels(h1) === "Morning|Evening" && h1.control !== undefined && h1.control !== shift, JSON.stringify([shift, h1]));
await run({ cmd: "click", el: pick(h1, "Evening") });
const h1done = await drop(h1.control, 0, true);
check("the read-back by the new position reads the control", h1done.value === "Evening" && !h1done.open, JSON.stringify(h1done));

// ---- the form snapshot ----
const form = (await run({ cmd: "form" })).ok;
[loc, state, city, campus] = [await idOf("AXPopUpButton", "Location"), await idOf("AXButton", "California"), await idOf("AXPopUpButton", "City"), await idOf("AXButton", "Campus")];
const fieldOf = (id) => form.fields.find((f) => f.id === id);
check("dropdowns the page built are custom selects with what they show, not unsupported",
  ["loc", "state", "city", "campus"].every((k) => fieldOf({ loc, state, city, campus }[k])?.kind === "custom select" && !fieldOf({ loc, state, city, campus }[k])?.unsupported), JSON.stringify(form.fields));
check("their values are what they show", fieldOf(state)?.value === "California" && fieldOf(loc)?.value === "Alaska" && fieldOf(city)?.value === "Boulder", JSON.stringify([fieldOf(state), fieldOf(loc), fieldOf(city)]));
check("a native select is still a select with its options", fieldOf(plan)?.kind === "select" && fieldOf(plan)?.options?.length === 2);
check("a secret combobox is a secret, not a custom select", fieldOf(pin)?.secret === true && fieldOf(pin)?.kind === "password" && !JSON.stringify(form).includes("hunter2"));
check("a submit button with a list is listed but marked not to be pressed", /submit/.test(fieldOf(sub)?.unsupported ?? ""), JSON.stringify(fieldOf(sub)));
check("a menu button is not a field", fieldOf(more) === undefined);

check("nothing was submitted", (await evaluate("window.__submitted ?? 0")) === 0);
check("a stale id is not found", (await run({ cmd: "dropdown", el: "99.99" })).err === "not_found");

console.log(failed === 0 ? "\nall checks passed" : `\n${failed} check(s) failed`);
process.exit(failed === 0 ? 0 : 1);
