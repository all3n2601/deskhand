export const title = "real keys and real typing with the debugger switch on: masked inputs, caret keys, date inputs, secrets refused";
export const rows = "R6.8";
export async function run(c) {
  const { assert, check, tool } = c;
  await check("the person turns the switch on in the extension's options page; browser_dialog then says so", async () => {
    assert((await c.setDebugger(true)) === "on", "the options page does not say on");
    const url = await c.open("/masked");
    const d = await tool("browser_dialog");
    assert(/no dialog is open; the debugger switch is on/.test(d.text), d.text);
  });
  const url = c.url("/masked");
  await c.navigate("/masked");
  const tree = (await tool("read_tree")).text;
  const ref = (label) => c.refOf(tree, "TextField", label);
  const sends = () => c.inPage(url, `document.getElementById("sends").textContent`);
  const focus = async (label) => { const p = await tool("press", { id: ref(label) }); assert(!p.error, p.text); };

  await check("type_text into a quiet key-driven mask is typed as real keys (trusted), laid out by the page, read back, and the form sends the ISO value", async () => {
    await focus("Start date (MM/DD/YYYY)");
    const r = await tool("type_text", { text: "01152024" });
    assert(!r.error && /typed 8 characters as real keys \(the field listens for keys itself; trusted input\)/.test(r.text) && /after:\s+"01\/15\/2024"/.test(r.text), r.text);
    assert(/via real keys/.test(r.text) && /verified/.test(r.text), r.text);
    assert((await sends()).includes("start=2024-01-15"), await sends());
    const log = JSON.parse(await c.inPage(url, "JSON.stringify(window.log)"));
    assert(log.some((l) => l === "start key 1 trusted=true"), `no trusted key in the page's log: ${JSON.stringify(log)}`);
    return r.text.split("\n")[0].slice(0, 160);
  });
  await check("the strict mask, which puts back any edit that is not a key, takes the same text", async () => {
    await focus("End date (MM/DD/YYYY)");
    const r = await tool("type_text", { text: "12312030" });
    assert(!r.error && /as real keys/.test(r.text) && /after:\s+"12\/31\/2030"/.test(r.text), r.text);
    assert((await sends()).includes("end=2030-12-31"), await sends());
    const log = JSON.parse(await c.inPage(url, "JSON.stringify(window.log)"));
    assert(!log.some((l) => /non-key edit put back/.test(l)), `the strict mask saw a non-key edit: ${JSON.stringify(log)}`);
  });
  await check("42 characters into a mask that stops at 8 digits: reported as not matching, the field holds what the mask kept", async () => {
    await focus("Start date (MM/DD/YYYY)");
    // clear it first: Backspace, real keys
    for (let i = 0; i < 12; i++) await tool("browser_press_key", { key: "Backspace" });
    const r = await tool("type_text", { text: "12312021".repeat(5) + "12" });
    assert(/^verify_failed: typed 42 characters as real keys/.test(r.text), r.text);
    assert((await c.inPage(url, `document.getElementById("start").value`)) === "12/31/2021", "the mask did not hold 12/31/2021");
    return r.text.split("\n").slice(0, 2).join(" | ").slice(0, 200);
  });
  await check("type_text into a native date input is refused and writes nothing (a date input is set by browser_fill from its ISO value, below)", async () => {
    await focus("Date of birth");
    const r = await tool("type_text", { text: "04051990" });
    c.refused(r, "unsupported");
    assert((await c.inPage(url, `document.getElementById("born").value`)) === "", "the date input took characters");
  });
  await check("browser_fill sets date, time, datetime-local, month and week inputs from their ISO values; the page's input and change events fired", async () => {
    for (const [label, value] of [["Date of birth", "1990-04-05"], ["Interview time", "09:30"], ["Meeting", "2024-01-15T09:30"], ["Start month", "2024-01"], ["Week", "2024-W03"]]) {
      const r = await tool("browser_fill", { id: ref(label), text: value });
      assert(!r.error && /verified/.test(r.text) && r.text.includes(`after:  "${value}"`), `${label}: ${r.text}`);
    }
    const log = JSON.parse(await c.inPage(url, "JSON.stringify(window.log)"));
    for (const e of ["born input 1990-04-05", "at change 09:30", "when input 2024-01-15T09:30", "mon change 2024-01", "wk input 2024-W03"]) assert(log.some((l) => l.startsWith(e)), `${e} not in ${JSON.stringify(log)}`);
  });
  await check("card expiry (cc-exp) and the PIN field are refused: not filled, not typed into", async () => {
    const e = await tool("browser_fill", { id: c.found(ref("Card expiry"), "Card expiry"), text: "2030-01" });
    c.refused(e, "unsupported");
    const form = (await tool("browser_form_snapshot")).text;
    for (const label of ["Card expiry", "PIN", "Card number"]) assert(new RegExp(`password "${label}" \\[secret: value not shown\\]`).test(form), `${label} is not a secret in:\n${form}`);
    const pin = await tool("press", { id: c.found(c.refOf(tree, "TextField", "PIN"), "PIN") });
    assert(!pin.error, `the PIN field could not even be focused: ${pin.text}`);
    const t = await tool("type_text", { text: "1234" });
    c.refused(t, "unsupported", "typing into the PIN");
    assert((await c.inPage(url, `document.getElementById("pin").value`)) === "", "the PIN took characters");
    assert((await c.inPage(url, `document.getElementById("exp").value`)) === "", "the expiry took a value");
  });
  await check("caret keys are real keys: End, shift+Left twice, Delete, Home, ArrowRight move and edit the field the way a person's keyboard does", async () => {
    await focus("Note");
    const seq = [["End", "caret at 5", "hello", 5, 5], ["shift+Left", "selected 4 to 5", "hello", 4, 5], ["shift+Left", "selected 3 to 5", "hello", 3, 5], ["Delete", "caret at 3", "hel", 3, 3], ["Home", "caret at 0", "hel", 0, 0], ["ArrowRight", "caret at 1", "hel", 1, 1]];
    for (const [key, say, value, from, to] of seq) {
      const r = await tool("browser_press_key", { key });
      assert(!r.error && /as a real key/.test(r.text) && r.text.includes(say), `${key}: ${r.text}`);
      const now = await c.inPage(url, `(() => { const n = document.getElementById("note"); return n.value + "|" + n.selectionStart + "|" + n.selectionEnd; })()`);
      assert(now === `${value}|${from}|${to}`, `${key}: the field is ${now}, wanted ${value}|${from}|${to}`);
    }
  });
  await check("a trusted Enter reaches the page as a real key (isTrusted true); with the switch off it is synthetic and says so", async () => {
    const page = await c.navigate("/page");
    const t = (await tool("read_tree")).text;
    const id = c.refOf(t, "TextField", "Key sink");
    const r = await tool("browser_press_key", { id, key: "Enter" });
    assert(!r.error && /as a real key/.test(r.text), r.text);
    let log = JSON.parse(await c.inPage(page, "JSON.stringify(window.log)"));
    assert(log.some((l) => l.startsWith("keydown:Enter:") && l.endsWith(":true")), `no trusted Enter: ${JSON.stringify(log)}`);
    assert((await c.setDebugger(false)) === "off", "the switch did not go off");
    const s = await tool("browser_press_key", { id, key: "Enter" });
    assert(!s.error && /synthetic/.test(s.text), s.text);
    log = JSON.parse(await c.inPage(page, "JSON.stringify(window.log)"));
    assert(log.filter((l) => l.startsWith("keydown:Enter:")).some((l) => l.endsWith(":false")), `no synthetic Enter after the switch went off: ${JSON.stringify(log)}`);
    const d = await tool("browser_dialog");
    assert(/debugger switch is off/.test(d.text), d.text);
    assert((await c.setDebugger(true)) === "on", "the switch did not come back on");
  });
  await check("a password field takes no characters from type_text or press_key, with the switch on or off", async () => {
    const page = await c.navigate("/page");
    const t = (await tool("read_tree")).text;
    const pw = c.found(c.refOf(t, "TextField", "Second password"), "Second password");
    await tool("press", { id: pw });
    const a = await tool("type_text", { text: "abc" });
    c.refused(a, "unsupported", "typing into a password");
    const k = await tool("browser_press_key", { id: pw, key: "a" });
    c.refused(k, "unsupported", "a character key to a password");
    assert((await c.inPage(page, `document.getElementById("pw2").value`)) === "", "the password field took characters");
  });
}
