export const title = "fill with read-back, batch fill returning only the failures, a page that resets fields";
export const rows = "R6.3, R6.9";
const WANT = { first: "Ada", last: "Lovelace", email: "ada@example.test", phone: "+44 20 7946 0000", street: "12 Analytical Row", city: "London",
  postcode: "N1 9GU", country: "United Kingdom", langs: ["English", "Rust"], letter: "Dear team,\nI write programs for engines.", bio: "Mathematician.",
  news: false, terms: true, part: true, promo: "SPRING", ship: "Express" };
const PLAN = [
  ["First name", "first"], ["Last name", "last"], ["Email", "email"], ["Phone", "phone"], ["Street", "street"], ["City", "city"], ["Postcode", "postcode"],
  ["Country", "country"], ["Languages", "langs"], ["Cover letter", "letter"], ["Short bio", "bio"], ["Send me news", "news"],
  ["I accept the terms", "terms"], ["Part time", "part"], ["Promo code", "promo"], ["Shipping", "ship"],
];
export async function run(c) {
  const { assert, check, tool, refused, found } = c;

  // ---- single fills on page.html ----
  const url = await c.open("/page");
  const tree = (await tool("read_tree")).text;
  const id = (label, role = "TextField") => c.refOf(tree, role, label);
  await check("browser_fill writes a text field and reads it back; the page's own input handler saw a real input event", async () => {
    const r = await tool("browser_fill", { id: id("Full name"), text: "Ada Lovelace" });
    assert(!r.error && /verified/.test(r.text) && /after:\s+"Ada Lovelace"/.test(r.text), r.text);
    const log = JSON.parse(await c.inPage(url, "JSON.stringify(window.log)"));
    assert(log.includes("name:Ada Lovelace"), `no input event: ${JSON.stringify(log)}`);
    assert((await c.inPage(url, `document.getElementById("name").value`)) === "Ada Lovelace", "the field does not hold it");
    return r.text.split("\n")[0];
  });
  await check("a field the page resets as it is written is reported as not kept, and the page holds the old value", async () => {
    const r = await tool("browser_fill", { id: found(id("Reverting field"), "Reverting field"), text: "changed" });
    refused(r, "verify_failed");
    assert((await c.inPage(url, `document.getElementById("revert").value`)) === "orig", "the page held the change");
    return r.text.split("\n")[0].slice(0, 160);
  });
  await check("a password field is refused and its value is never shown or changed", async () => {
    const r = await tool("browser_fill", { id: found(id("Password"), "Password"), text: "x" });
    refused(r, "unsupported");
    assert((await c.inPage(url, `document.getElementById("pw").value`)) === "hunter2-secret", "the password changed");
    assert(!r.text.includes("hunter2-secret"), "the secret is in the answer");
  });
  await check("a checkbox takes true; a native select takes its label; an unknown label is refused", async () => {
    const cb = await tool("browser_fill", { id: c.refOf(tree, "CheckBox", "I agree"), text: "true" });
    assert(!cb.error && (await c.inPage(url, `document.getElementById("agree").checked`)) === true, cb.text);
    const sel = await tool("browser_select_option", { id: c.refOf(tree, "PopUpButton", "Plan"), option: "Free" });
    assert(!sel.error && (await c.inPage(url, `document.getElementById("plan").value`)) === "Free", sel.text);
    const bad = await tool("browser_select_option", { id: found(c.refOf(tree, "PopUpButton", "Plan"), "Plan"), option: "Platinum" });
    refused(bad, "invalid_input");
  });
  await check("a read-only field is refused", async () => {
    const r = await tool("browser_fill", { id: found(id("Locked field"), "Locked field"), text: "y" });
    refused(r, "unsupported");
    assert((await c.inPage(url, `document.getElementById("locked").value`)) === "x", "the read-only field changed");
  });
  await check("with the debugger switch off, press_key is a synthetic key (isTrusted false) and says so; the page saw it", async () => {
    const d = await tool("browser_dialog");
    assert(/debugger switch is off/.test(d.text), d.text);
    const r = await tool("browser_press_key", { id: id("Key sink"), key: "Enter" });
    assert(!r.error && /synthetic/.test(r.text), r.text);
    const log = JSON.parse(await c.inPage(url, "JSON.stringify(window.log)"));
    assert(log.some((l) => l.startsWith("keydown:Enter:") && l.endsWith(":false")), `no synthetic keydown: ${JSON.stringify(log)}`);
  });
  await check("type_text inserts at the caret of the focused field and reads it back", async () => {
    const p = await tool("press", { id: id("Mail field") });
    assert(!p.error && (await c.inPage(url, "document.activeElement.id")) === "mail", `the field has no focus: ${p.text}`);
    const r = await tool("type_text", { text: "ada@example.test" });
    assert(!r.error && /verified/.test(r.text), r.text);
    assert((await c.inPage(url, `document.getElementById("mail").value`)) === "ada@example.test", "not typed");
  });

  // ---- one batch of 16 on batch-fill.html ----
  const form = await c.navigate("/batch-fill");
  const state = async () => JSON.parse(await c.inPage(form, `JSON.stringify((() => { const v = (id) => document.getElementById(id);
    return { first: v("first").value, last: v("last").value, email: v("email").value, phone: v("phone").value, street: v("street").value,
      city: v("city").value, postcode: v("postcode").value, country: v("country").value, langs: [...v("langs").selectedOptions].map((o) => o.text),
      letter: v("letter").value, bio: v("bio").textContent, news: v("news").checked, terms: v("terms").checked, part: v("part").checked,
      full: v("full").checked, promo: v("promo").value, ship: v("ship").value, submitted: window.submitted }; })())`));
  const list = (await tool("browser_form_snapshot")).text;
  const idOf = (label) => list.split("\n").find((l) => l.includes(`"${label}"`))?.split(" ")[0];
  await check("one browser_fill with 16 entries answers '14 of 16 committed' and lists only the two fields the page resets", async () => {
    const entries = PLAN.map(([label, key]) => ({ id: idOf(label), value: WANT[key] }));
    assert(entries.every((e) => /^e\d+$/.test(e.id ?? "")), `a field of the plan is not in the form list:\n${list}`);
    const r = await tool("browser_fill", { entries });
    const lines = r.text.split("\n");
    assert(lines[0].startsWith("14 of 16 committed"), r.text);
    assert(lines.length === 3, r.text);
    assert(lines.some((l) => l.includes('"Promo code"') && l.includes('wanted "SPRING"') && l.includes('found ""')), r.text);
    assert(lines.some((l) => l.includes('"Shipping"') && l.includes('wanted "Express"') && l.includes('found "Standard"')), r.text);
    const s = await state();
    const keep = ["first", "last", "email", "phone", "street", "city", "postcode", "country", "letter", "bio", "news", "terms", "part"];
    const bad = keep.filter((k) => s[k] !== WANT[k]);
    assert(bad.length === 0 && JSON.stringify(s.langs) === JSON.stringify(WANT.langs) && s.full === false, `the page does not hold the fourteen: ${JSON.stringify(s)}`);
    assert(s.promo === "" && s.ship === "Standard" && s.submitted === false, `the two the page resets, or a submit: ${JSON.stringify(s)}`);
    return lines[0];
  });

  // ---- the review's cases on the second page: two radio groups, a secret by its masking, a field one answer clears ----
  const extra = await c.navigate("/batch-fill-extra");
  const xlist = (await tool("browser_form_snapshot")).text;
  const xid = (label) => xlist.split("\n").find((l) => l.includes(`"${label}"`))?.split(" ")[0];
  await check("a field only its masking says is a secret is listed as one; a value meant for it is set aside and never echoed", async () => {
    assert((xlist.split("\n").find((l) => l.includes('"Access"')) ?? "").includes("[secret: value not shown]"), xlist);
    const r = await tool("browser_fill", { entries: [
      { id: xid("Nickname"), value: "Ada" }, { id: xid("Access"), value: "hunter2-live" }, { id: xid("Postcode"), value: "75001" },
      { id: xid("Country"), value: "France" }, { id: xid("Free"), value: "Pro" }, { id: xid("Basic"), value: "Premium" } ] });
    assert(/^4 of 6 committed/.test(r.text) && /"Access"[^\n]*not attempted: a secret/.test(r.text), r.text);
    assert(!r.text.includes("hunter2"), "a value meant for a secret was echoed");
    const s = JSON.parse(await c.inPage(extra, `JSON.stringify({ nick: nick.value, access: access.value, pc: pc.value, ctry: ctry.value, aPro: document.getElementById("a-pro").checked, bPremium: document.getElementById("b-premium").checked, submitted: window.submitted })`));
    assert(s.nick === "Ada" && s.access === "" && s.pc === "" && s.ctry === "France" && s.aPro && s.bPremium && !s.submitted, JSON.stringify(s));
    return r.text.split("\n")[0];
  });
}
