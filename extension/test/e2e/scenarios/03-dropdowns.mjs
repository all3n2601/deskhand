export const title = "browser_select_option on dropdowns a page builds (ul/li, react-select-like portal, typeahead)";
export const rows = "R6.7";
export async function run(c) {
  const { assert, check, tool, idIn } = c;
  await c.open("/dropdowns");
  const url = c.url("/dropdowns");
  const acts = () => c.audit().split("\n").filter((l) => l.includes('"act"')).length;
  const choose = async (label, pattern, option, readBack) => {
    const tree = await tool("read_tree");
    const id = idIn(tree.text, pattern);
    assert(id, `no id for ${label} in the read:\n${tree.text.slice(0, 1500)}`);
    const r = await tool("browser_select_option", { id, option });
    assert(!r.error, r.text);
    return { r, v: await c.inPage(url, readBack) };
  };
  await check("ul/li list behind a button: one call, the page holds the choice", async () => {
    const { r, v } = await choose("ul/li", /Button "Choose a state"/, "Colorado", `document.getElementById("state-btn").textContent`);
    assert(v === "Colorado", `the button says ${v}`);
    return r.text.split("\n")[0];
  });
  await check("react-select-like combobox with a portal menu (opens on mousedown): one call, three audited steps, the single value shows it", async () => {
    const before = acts();
    const { r, v } = await choose("combobox", /PopUpButton "Location"/, "calif", `document.querySelector("#loc .rs__single-value")?.textContent`);
    assert(v === "California", `the control shows ${v}`);
    assert(acts() - before >= 3, `each step is in the audit log (press, type, press): ${acts() - before} act lines`);
    return `${r.text.split("\n")[0]}; ${acts() - before} act lines in the audit log`;
  });
  await check("typeahead: one call, the box holds the label and the list is closed", async () => {
    const { r, v } = await choose("typeahead", /PopUpButton "City"/, "Boulder", `document.getElementById("city").value`);
    assert(v === "Boulder", `the box holds ${v}`);
    return r.text.split("\n")[0];
  });
  await check("an ambiguous label is refused with the candidates; the page is unchanged and the list closed", async () => {
    const id = idIn((await tool("read_tree")).text, /Button "Campus"/);
    const r = await tool("browser_select_option", { id, option: "springfield" });
    assert(r.error && /fits 2 options/.test(r.text), r.text);
    assert((await c.inPage(url, `document.getElementById("campus-btn").textContent`)) === "Campus", "the campus changed");
    assert((await c.inPage(url, `document.getElementById("campus-list").hidden`)) === true, "the list was left open");
  });
  await check("a disabled option is refused and not chosen", async () => {
    const id = idIn((await tool("read_tree")).text, /PopUpButton "Location"/);
    const r = await tool("browser_select_option", { id, option: "Hawaii" });
    assert(r.error && /disabled/.test(r.text), r.text);
    assert((await c.inPage(url, `document.querySelector("#loc .rs__single-value")?.textContent`)) === "California", "the choice changed");
  });
  await check("a missing label lists what the list showed", async () => {
    const id = idIn((await tool("read_tree")).text, /Button "Colorado"/);
    const r = await tool("browser_select_option", { id, option: "Atlantis" });
    assert(r.error && /The list shows: "Alabama", "California", "Colorado", "New York", "New York City"/.test(r.text), r.text);
  });
  await check("a button that would submit its form is never pressed", async () => {
    const id = idIn((await tool("read_tree")).text, /Button "Pick and send"/);
    const r = await tool("browser_select_option", { id, option: "One" });
    assert(r.error && /submit/.test(r.text), r.text);
    assert((await c.inPage(url, "window.__submitted ?? 0")) === 0, "the form was submitted");
  });
  await check("browser_form_snapshot lists them as custom selects with what they show; nothing was submitted", async () => {
    const f = await tool("browser_form_snapshot");
    assert(!f.error, f.text);
    for (const want of [/custom select "Location" = "California"/, /custom select "Colorado" = "Colorado"/, /custom select "City" = "Boulder"/]) assert(want.test(f.text), `${want} not in:\n${f.text}`);
    assert((await c.inPage(url, "window.__submitted ?? 0")) === 0, "submitted");
  });
}
