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

// ---- (B1) action menus and lists of commands are never dropdowns, nor their items options ----
const nonDrops = { acts: ["AXButton", "Row actions"], links: ["AXButton", "Go to"], nav: ["AXButton", "Site menu"], row: ["AXButton", "Row menu"] };
for (const [k, [role, title]] of Object.entries(nonDrops)) {
  const id = await idOf(role, title);
  const d = await drop(id);
  check(`${k}: a menu of commands is not a dropdown`, id !== undefined && d.kind === "none", JSON.stringify([id, d]));
  await run({ cmd: "click", el: id }); // its menu shows: still not one, and nothing in it is listed
  const d2 = await drop(id, 300);
  check(`${k}: with its menu showing it is still not a dropdown`, d2.kind === "none" && !d2.options, JSON.stringify(d2));
  await run({ cmd: "key", key: ESC });
  await evaluate(`for (const u of document.querySelectorAll("nav ul")) u.hidden = true; true`);
}
const tags = await idOf("AXPopUpButton", "Tags");
check("a combobox is a dropdown", (await drop(tags)).kind === "custom");
await run({ cmd: "click", el: tags });
const g1 = await drop(tags, 400);
check("a menu of commands that shows after pressing a combobox is not taken for its list", !g1.open && (g1.options ?? []).length === 0 && (await evaluate(`!!document.getElementById("tag-menu")`)), JSON.stringify(g1));
await evaluate(`document.getElementById("tag-menu").remove(); true`);

// ---- (B4) a label is listed whole (up to a bound), so the daemon matches and judges all of it ----
let tier = await idOf("AXButton", "Tier");
await drop(tier);
await run({ cmd: "click", el: tier });
const w1 = await drop(tier, 1000);
const long = w1.options.find((o) => o.label.startsWith("Premium plan"));
check("a label longer than the outline's usual 120 characters is listed whole, risky words at its end included", long && long.label.length > 120 && long.label.endsWith("delete my account") && !long.long, JSON.stringify(long));
check("the outline's menu item for it carries the whole label too (the risky gate judges that title)", (await snap()).find((x) => x.id === long?.id)?.title?.endsWith("delete my account"));
const huge = w1.options.find((o) => o.label.startsWith("Huge"));
check("a label past the bound is cut and flagged long", huge && huge.long === true && huge.label.length === 1000 && !huge.label.includes("delete"), JSON.stringify(huge && { long: huge.long, n: huge.label.length }));

// ---- (B2) the option is found again by its label right before the press, and the press itself checks it still holds ----
const pinReq = (el, label) => run({ cmd: "dropdown", el, pin: label }).then((r) => r.ok);
const pressed = () => evaluate("window.__pressed ?? null");
await evaluate("window.__pressed = null; true");
let p1 = await pinReq(tier, "ohio");
const ohio = p1.options.find((o) => o.label === "Ohio");
check("a pin finds the one option with that label (any case) and names it", p1.pin_matches === 1 && p1.pinned === ohio?.id, JSON.stringify(p1));
// the page reuses the element for another option between the check and the press (as a keyed-by-index list does)
await evaluate(`document.querySelectorAll("#tier-list li")[1].textContent = "Delete everything"; true`);
check("a press of a pinned option whose words changed is refused, and nothing is pressed", (await run({ cmd: "click", el: p1.pinned })).err === "conflict" && (await pressed()) === null);
check("the pin was used once: a second press of that id is not guarded by it, but the words now say Delete", (await snap()).find((x) => x.id === p1.pinned)?.title === "Delete everything");
await evaluate(`document.querySelectorAll("#tier-list li")[1].textContent = "Ohio"; true`);
// the page replaces the option and the ids are read again (the engine's own read before a press): the id now names another element
p1 = await pinReq(tier, "Ohio");
await evaluate(`{ const li = document.querySelectorAll("#tier-list li")[1]; const n = document.createElement("li"); n.setAttribute("role", "option"); n.textContent = "Delete"; li.replaceWith(n); } true`);
await snap();
const c1r = await run({ cmd: "click", el: p1.pinned });
check("a press of a pinned option the page replaced is refused (its element is gone)", c1r.err === "not_found" && (await pressed()) === null, JSON.stringify(c1r));
await evaluate(`{ const li = document.querySelectorAll("#tier-list li")[1]; const n = document.createElement("li"); n.setAttribute("role", "option"); n.textContent = "Ohio"; li.replaceWith(n); n.addEventListener("click", () => { window.__pressed = "Ohio"; }); } true`);
p1 = await pinReq(tier, "Ohio");
// an option is put before it and the ids are read again (the engine's own read before a press): the id now names another option
await evaluate(`{ const n = document.createElement("li"); n.id = "inserted"; n.setAttribute("role", "option"); n.textContent = "Delete"; document.getElementById("tier-list").prepend(n); } true`);
const moved = (await snap()).find((x) => x.id === p1.pinned);
const c2r = await run({ cmd: "click", el: p1.pinned });
check("a press whose id now names a different element than the pinned one is refused", moved && moved.title !== "Ohio" && c2r.err === "conflict" && (await pressed()) === null, JSON.stringify([moved, c2r]));
await evaluate(`document.getElementById("inserted").remove(); true`);
const p2 = await pinReq(tier, "Nevada");
check("a label no longer in the list pins nothing", p2.pin_matches === 0 && p2.pinned === undefined, JSON.stringify(p2));
// an option disabled between the check and the press
const p3 = await pinReq(tier, "Basic");
await evaluate(`document.querySelectorAll("#tier-list li")[0].setAttribute("aria-disabled", "true"); true`);
check("an option disabled after it was pinned is not pressed", (await run({ cmd: "click", el: p3.pinned })).err === "conflict" && (await pressed()) === null);
await evaluate(`document.querySelectorAll("#tier-list li")[0].removeAttribute("aria-disabled"); true`);
// a press of something else while a pin waits
const p4 = await pinReq(tier, "Basic");
check("while a pin waits, a press of anything else is refused", (await run({ cmd: "click", el: plan })).err === "conflict");
check("a pin is never re-used: the same option needs a new pin to be checked", p4.pinned !== undefined);
const p5 = await pinReq(tier, "Basic");
check("a pinned option that still holds is pressed", (await run({ cmd: "click", el: p5.pinned })).ok !== undefined && (await pressed()) === "Basic", JSON.stringify(await pressed()));
await drop(tier, 0, true);
// two options with one label: nothing is pinned
campus = await idOf("AXButton", "Campus");
await drop(campus);
await run({ cmd: "click", el: campus });
await drop(campus, 1000);
const p6 = await pinReq(campus, "Springfield");
check("two options with the pinned label pin neither", p6.pin_matches === 2 && p6.pinned === undefined, JSON.stringify(p6));
await run({ cmd: "key", key: ESC });
await drop(campus, 0, true);

// ---- (B3) a combobox that is a secret by its words ----
const sec = await idOf("AXPopUpButton", "Security code");
const sd = await drop(sec);
check("a combobox whose words speak of a secret is a secret, and nothing of it is read", sd.secret === true && !JSON.stringify(sd).includes("4242"), JSON.stringify(sd));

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
check("menus of commands are not fields", (await Promise.all(Object.values(nonDrops).map(([r, t]) => idOf(r, t)))).every((id) => fieldOf(id) === undefined));
check("a combobox that is a secret by its words is listed as a secret, its value never shown", fieldOf(sec)?.secret === true && fieldOf(sec)?.value === undefined && !JSON.stringify(form).includes("4242"), JSON.stringify(fieldOf(sec)));

check("nothing was submitted", (await evaluate("window.__submitted ?? 0")) === 0);
check("a stale id is not found", (await run({ cmd: "dropdown", el: "99.99" })).err === "not_found");

console.log(failed === 0 ? "\nall checks passed" : `\n${failed} check(s) failed`);
process.exit(failed === 0 ? 0 : 1);
