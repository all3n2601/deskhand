export const title = "wait_for_selector (document and open shadow roots) and open shadow DOM read, fill and secrets";
export const rows = "R6.2, R6.3";
export async function run(c) {
  const { assert, check, tool } = c;

  // ---- wait_for_selector on a page that is not ready when it has loaded ----
  const wait = c.url("/e2e/wait.html");
  let r = await tool("browser_open_tab", { url: c.url("/e2e/blank.html") });
  assert(!r.error, r.text);
  await check("browser_navigate with wait_for_selector waits in the page for a visible match (an element that is hidden, then shown, is not 'there' until it shows)", async () => {
    const n = await tool("browser_navigate", { url: wait, wait_for_selector: "#hidden-then-shown", wait_timeout_ms: 6000 });
    assert(!n.error && /readiness: met: "#hidden-then-shown" matches 1 visible element/.test(n.text), n.text);
    const after = Number(/after (\d+) ms/.exec(n.text)?.[1]);
    assert(after >= 600, `it said met after ${after} ms, before the page showed the element (1300 ms after load)`);
    assert((await c.inPage(wait, `getComputedStyle(document.getElementById("hidden-then-shown")).display`)) === "block", "the element was not shown");
    return `met after ${after} ms`;
  });
  await check("read_tree with wait_for_selector returns once a late field exists, and the read has it", async () => {
    await c.navigate("/e2e/wait.html"); // fresh load: the field comes 900 ms in
    const t = await tool("read_tree", { wait_for_selector: "#late-name", wait_timeout_ms: 5000 });
    assert(!t.error && /readiness: met/.test(t.text) && /TextField "Late name"/.test(t.text), t.text);
  });
  await check("a press with wait_for_selector acts, then waits for what the press makes (700 ms later) to be visible", async () => {
    const t = (await tool("read_tree")).text;
    const id = c.refOf(t, "Button", "Load more");
    assert(id, t);
    const p = await tool("press", { id, wait_for_selector: "#after-click", wait_timeout_ms: 4000 });
    assert(!p.error && /readiness: met: "#after-click" matches 1 visible element/.test(p.text), p.text);
    assert((await c.inPage(wait, "window.log.length")) === 1, "the press did not happen exactly once");
    const after = await tool("read_tree");
    assert(/Button "Open row"/.test(after.text), after.text);
  });
  await check("a selector that never matches times out as a report, not an error, and the action before it stands", async () => {
    const t = (await tool("read_tree")).text;
    const id = c.refOf(t, "Button", "Load more");
    const p = await tool("press", { id, wait_for_selector: "#never-there", wait_timeout_ms: 600 });
    assert(!p.error, `a timeout is an error: ${p.text}`);
    assert(/readiness: TIMEOUT after \d+ ms: "#never-there" matches 0 visible elements/.test(p.text) && /The action was done and is not undone/.test(p.text), p.text);
    assert((await c.inPage(wait, "window.log.length")) === 2, "the press did not stand");
    assert(p.ms < 3000, `${p.ms} ms for a 600 ms wait`);
  });
  await check("a selector that is not CSS is reported as not checked, and the call says so", async () => {
    const t = await tool("browser_form_snapshot", { wait_for_selector: "late-card >>> #holder" });
    assert(/readiness: not checked: that is not a valid CSS selector/.test(t.text), t.text);
  });
  await check("the wait reaches into an open shadow root that fills in late (1100 ms after load), and the form list then has its field", async () => {
    await c.navigate("/e2e/wait.html");
    const f = await tool("browser_form_snapshot", { wait_for_selector: "#holder", wait_timeout_ms: 5000 });
    assert(!f.error && /readiness: met: "#holder" matches 1 visible element/.test(f.text), f.text);
    assert(/text "Card holder"/.test(f.text), f.text);
    const id = f.text.split("\n").find((l) => l.includes('"Card holder"'))?.split(" ")[0];
    const fill = await tool("browser_fill", { id, text: "Ada Lovelace" });
    assert(!fill.error && /verified/.test(fill.text), fill.text);
    assert((await c.inPage(wait, `document.getElementById("card").shadowRoot.getElementById("holder").value`)) === "Ada Lovelace", "the field in the shadow root does not hold it");
  });
  await check("browser_fill with wait_for_selector waits first, then fills (a field that did not exist at the call)", async () => {
    await c.navigate("/e2e/wait.html");
    const t = (await tool("read_tree")).text; // read at once: the late field is not there yet
    assert(!/Late name/.test(t), "the field was already there; the fixture did not delay it");
    const f = await tool("browser_form_snapshot", { wait_for_selector: "#late-name", wait_timeout_ms: 5000 });
    const id = f.text.split("\n").find((l) => l.includes('"Late name"'))?.split(" ")[0];
    assert(id, f.text);
    const w = await tool("browser_fill", { id, text: "Grace", wait_for_selector: "#status:not(:empty)", wait_timeout_ms: 2000 });
    assert(!w.error && /readiness: met/.test(w.text) && (await c.inPage(wait, `document.getElementById("late-name").value`)) === "Grace", w.text);
  });
  await check("run_steps waits after its steps when given wait_for_selector at the top level", async () => {
    await c.navigate("/e2e/wait.html");
    const t = (await tool("read_tree")).text;
    const id = c.refOf(t, "Button", "Load more");
    const r = await tool("run_steps", { steps: [{ tool: "press", id }], wait_for_selector: "#after-click", wait_timeout_ms: 4000 });
    assert(!r.error && /readiness: met: "#after-click"/.test(r.text), r.text);
  });

  // ---- open shadow DOM, read and fill ----
  const sh = await c.open("/shadow");
  const tree = (await tool("read_tree")).text;
  const form = (await tool("browser_form_snapshot")).text;
  const formId = (label) => form.split("\n").find((l) => l.includes(`"${label}"`))?.split(" ")[0];
  await check("read_tree enters open shadow roots (nested, slotted), skips hidden content, and names the closed root and the frame it does not enter", async () => {
    for (const want of [/Heading "Sign in"/, /TextField "User name"/, /Button "Slotted help"/, /StaticText = "Slotted note"/, /TextField "City" = "Oslo"/, /Words only in the shadow/, /Button "In a frame in a shadow root"/]) assert(want.test(tree), `${want} not in:\n${tree}`);
    assert(/closed shadow root: its contents are not inspected/.test(tree), tree);
    assert(!/Hidden in shadow|Closed Shado|Slot nobody has/.test(tree), `hidden or closed content in the tree:\n${tree}`);
  });
  await check("a field in an open shadow root is filled and read back; the page's input listener on the host saw the event", async () => {
    const r = await tool("browser_fill", { id: formId("User name"), text: "ada" });
    assert(!r.error && /verified/.test(r.text), r.text);
    assert((await c.inPage(sh, `document.getElementById("signin").shadowRoot.getElementById("who").value`)) === "ada", "the shadow field does not hold it");
    const heard = JSON.parse(await c.inPage(sh, "JSON.stringify(window.__heard)"));
    assert(heard.some((h) => h.startsWith("input:who")), JSON.stringify(heard));
    const city = await tool("browser_fill", { id: formId("City"), text: "Bergen" });
    assert(!city.error && (await c.inPage(sh, `document.getElementById("ship").shadowRoot.querySelector("addr-line").shadowRoot.getElementById("city").value`)) === "Bergen", city.text);
  });
  await check("secrets inside shadow roots are secrets: a password, a card number (one component per field) and a code have no value shown and are refused", async () => {
    for (const label of ["Account password", "Card number", "Security code", "Code"]) {
      const line = form.split("\n").find((l) => l.includes(`"${label}"`));
      assert(line && /\[secret: value not shown\]/.test(line), `${label}: ${line}`);
      const r = await tool("browser_fill", { id: c.found(formId(label), label), text: "1234" });
      c.refused(r, "unsupported", `${label} was filled?`);
    }
    assert((await c.inPage(sh, `document.getElementById("pay").shadowRoot.querySelector("card-number").shadowRoot.querySelector("input").value`)) === "", "the card number took a value");
  });
  await check("a closed shadow root is named and refused, never read or filled", async () => {
    const line = form.split("\n").find((l) => l.includes("closed-box"));
    assert(line && /closed shadow root: its fields are not listed or filled/.test(line), form);
    const r = await tool("browser_fill", { id: c.found(formId("<closed-box>"), "<closed-box>"), text: "x" });
    c.refused(r, "unsupported");
    const rd = await tool("browser_read");
    assert(/closed shadow root in <closed-box>: its words are not read/.test(rd.text), rd.text);
  });
  await check("find reaches a control in an open shadow root without a whole read", async () => {
    const r = await tool("find", { text: "Sign in now" });
    assert(/Button "Sign in now"/.test(r.text), r.text);
  });
}
