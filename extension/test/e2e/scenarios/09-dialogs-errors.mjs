export const title = "JavaScript dialogs (alert, confirm, prompt) and the page's own errors, with the debugger switch on";
export const rows = "R6.3";
export async function run(c) {
  const { assert, check, tool } = c;
  assert((await c.setDebugger(true)) === "on", "the switch is not on");
  const url = await c.open("/e2e/events.html");
  const tree = (await tool("read_tree")).text;
  const button = (label) => { const id = c.refOf(tree, "Button", label); assert(id, `no button ${label}`); return id; };
  const answers = async () => JSON.parse(await c.inPage(url, "JSON.stringify(window.answers)"));
  const openDialog = async () => {
    const d = await tool("browser_dialog");
    const m = /dialog (d\d+) is open: (\w+) "([^"]*)"/.exec(d.text);
    assert(m, `no dialog is open: ${d.text}`);
    return { id: m[1], kind: m[2], message: m[3] };
  };

  await check("browser_page_errors starts with what the page said while it loaded (the missing favicon) and no exception", async () => {
    const r = await tool("browser_page_errors");
    assert(!r.error && !/exception:/.test(r.text), r.text);
  });
  await check("a button whose handler calls alert(): the press says the page opened a dialog (not a refusal), browser_dialog shows its words, other calls say a dialog holds the page", async () => {
    const p = await tool("press", { id: button("Show notice") }, 20_000);
    assert(!p.error && /clicked/.test(p.text) && /the page opened a dialog/.test(p.text) && /browser_dialog/.test(p.text), p.text);
    const d = await openDialog();
    assert(d.kind === "alert" && d.message === "Your draft was saved", JSON.stringify(d));
    const blocked = await tool("read_tree", {}, 15_000);
    assert(blocked.error && /conflict/.test(blocked.text) && /JavaScript dialog/.test(blocked.text) && /browser_handle_dialog/.test(blocked.text), blocked.text);
    assert(blocked.ms < 5000, `a read behind a dialog hung for ${blocked.ms} ms`);
    const h = await tool("browser_handle_dialog", { dialog: d.id, accept: true });
    assert(!h.error && /accepted the alert dialog/.test(h.text), h.text);
    assert((await answers()).join() === "alert-done", JSON.stringify(await answers()));
    const again = await tool("browser_dialog");
    assert(/no dialog is open/.test(again.text), again.text);
  });
  await check("a confirm is dismissed and the page's code gets false", async () => {
    await tool("press", { id: button("Keep draft") }, 20_000);
    const d = await openDialog();
    assert(d.kind === "confirm" && d.message === "Keep the draft?", JSON.stringify(d));
    const h = await tool("browser_handle_dialog", { dialog: d.id, accept: false });
    assert(!h.error && /dismissed the confirm dialog/.test(h.text), h.text);
    assert((await answers()).includes("confirm:false"), JSON.stringify(await answers()));
  });
  await check("accepting a confirm that asks to delete an account is refused (the person's decision); dismissing it works; the page got false and nothing was deleted", async () => {
    await tool("press", { id: button("Remove account") }, 20_000);
    const d = await openDialog();
    const a = await tool("browser_handle_dialog", { dialog: d.id, accept: true });
    assert(a.error && /risky_blocked/.test(a.text), a.text);
    const still = await tool("browser_dialog");
    assert(/dialog d\d+ is open/.test(still.text), "the refused accept closed the dialog");
    const n = await tool("browser_handle_dialog", { dialog: d.id, accept: false });
    assert(!n.error && (await answers()).includes("risky:false"), n.text);
  });
  await check("a prompt takes the text the agent gives and the page's code receives it", async () => {
    await tool("press", { id: button("Ask my name") }, 20_000);
    const d = await openDialog();
    assert(d.kind === "prompt" && d.message === "What is your name?", JSON.stringify(d));
    const h = await tool("browser_handle_dialog", { dialog: d.id, accept: true, prompt_text: "Ada" });
    assert(!h.error, h.text);
    assert((await answers()).includes("prompt:Ada"), JSON.stringify(await answers()));
    assert((await c.inPage(url, `document.getElementById("result").textContent`)) === "prompt Ada", "the page did not show it");
  });
  await check("a dialog is answered only by its own id (a made-up id is refused and the dialog stays open)", async () => {
    await tool("press", { id: button("Notice later") });
    let d;
    // "no dialog is open" also contains "is open": match the answer that names a dialog, or the first poll (before the
    // page's 50 ms timer has fired, as on a slow runner) is taken for the dialog
    for (let i = 0; i < 50 && !d; i++) { await c.delay(100); const s = await tool("browser_dialog"); if (/dialog d\d+ is open/.test(s.text)) d = await openDialog(); }
    assert(d && d.message === "Delayed notice", "a dialog that opens by a timer was not seen");
    const bad = await tool("browser_handle_dialog", { dialog: "d99", accept: true });
    c.refused(bad, "not_found");
    assert(/dialog d\d+ is open/.test((await tool("browser_dialog")).text), "the dialog was closed by a made-up id");
    await tool("browser_handle_dialog", { dialog: d.id, accept: true });
  });
  await check("page errors: an uncaught exception, a console error and a failed request are listed, newest last; a request's query string (a token) is cut off; a request that worked is not an error", async () => {
    const t2 = (await tool("read_tree")).text;
    for (const label of ["Break the page", "Log a problem", "Load missing data", "Load data"]) {
      const p = await tool("press", { id: c.refOf(t2, "Button", label) });
      assert(!p.error, `${label}: ${p.text}`);
    }
    let r;
    for (let i = 0; i < 20; i++) { await c.delay(150); r = await tool("browser_page_errors"); if (/deskhand-e2e-boom/.test(r.text) && /\/api\/missing/.test(r.text) && /console-problem/.test(r.text)) break; }
    assert(!r.error, r.text);
    assert(/exception: "Error: deskhand-e2e-boom"/.test(r.text), r.text);
    assert(/console: "deskhand-e2e-console-problem/.test(r.text), r.text);
    assert(/request: "Not Found" \[404\] at "http:\/\/127\.0\.0\.1:\d+\/api\/missing"/.test(r.text), r.text);
    assert(!/SECRET-IN-QUERY|token=/.test(r.text), `a query string is in the errors:\n${r.text}`);
    assert(!/\/api\/ok/.test(r.text), "a request that worked is listed");
    const order = ["deskhand-e2e-boom", "console-problem", "/api/missing"].map((w) => r.text.indexOf(w));
    assert(order.every((x, i) => i === 0 || x > order[i - 1]), `not newest last: ${r.text}`);
    return r.text.split("\n")[0];
  });
  await check("errors belong to the page they came from: after a navigation the old page's errors are not kept", async () => {
    await c.navigate("/page");
    const r = await tool("browser_page_errors");
    assert(!/deskhand-e2e-boom|api\/missing/.test(r.text), r.text);
  });

  // last: these open dialogs of their own, and the checks above name dialogs by number
  let evUrl;
  const answerDialog = async (accept = true) => { const d = await openDialog(); const h = await tool("browser_handle_dialog", { dialog: d.id, accept }); assert(!h.error, h.text); return d; };
  await check("a key whose handler opens a dialog: the press says the page opened one (not a refusal that claims nothing happened), and the key did arrive", async () => {
    evUrl = await c.navigate("/e2e/events.html"); // an earlier check left the tab on another page
    const t = (await tool("read_tree")).text;
    const field = c.found(c.refOf(t, "TextField", "Alert on key"), `Alert on key in:\n${t.slice(0, 1500)}`);
    const f = await tool("press", { id: field });
    assert(!f.error, f.text);
    const k = await tool("browser_press_key", { id: field, key: "x" }, 20_000);
    assert(!k.error && /dialog/.test(k.text) && /browser_handle_dialog/.test(k.text), k.text);
    assert((await openDialog()).message === "A key was pressed", "the dialog is not the key handler's");
    await answerDialog();
    assert(JSON.parse(await c.inPage(evUrl, "JSON.stringify(window.answers)")).includes("key-alert-done"), "the key handler did not run");
    return k.text.split("\n")[0].slice(0, 160);
  });
  await check("text typed into, a value filled into, and an append to a field whose handler opens a dialog: each says the page opened one and that nothing was read back", async () => {
    const t = (await tool("read_tree")).text;
    const field = c.found(c.refOf(t, "TextField", "Alert on input"), `Alert on input in:\n${t.slice(0, 1500)}`);
    const f = await tool("press", { id: field });
    assert(!f.error, f.text);
    const said = [];
    for (const [name, call] of [
      ["type_text", () => tool("type_text", { text: "ab" }, 20_000)],
      ["browser_fill", () => tool("browser_fill", { id: field, text: "cd" }, 20_000)],
      ["append_text", () => tool("append_text", { id: field, text: "ef" }, 20_000)],
    ]) {
      const r = await call();
      assert(!r.error && /dialog/.test(r.text) && /browser_handle_dialog/.test(r.text) && !/verified;/.test(r.text.split("\n")[0]), `${name}: ${r.text}`);
      assert((await openDialog()).message === "The field changed", `${name}: the dialog is not the input handler's`);
      await answerDialog();
      said.push(name);
    }
    assert(JSON.parse(await c.inPage(evUrl, "JSON.stringify(window.answers)")).filter((a) => a === "input-alert-done").length === 3, "a handler did not run");
    return said.join(", ");
  });
}
