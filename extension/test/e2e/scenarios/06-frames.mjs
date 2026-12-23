import { SECRET_PASSWORD, CARD, DENIED_WORDS } from "../../xframes-fixtures.mjs";
export const title = "frames of another origin (read and fill, marked third-party) and a closed shadow root, through the real extension";
export const rows = "R6.2";
export async function run(c) {
  const { assert, check, tool, idIn } = c;
  const TOP = c.localhostUrl("/top"), THIRD = `http://127.0.0.1:${c.port}`, CLOSED = c.localhostUrl("/closed");
  const opened = await tool("browser_open_tab", { url: TOP });
  assert(!opened.error, opened.text);
  // the frames are other processes: wait until the widget's document is complete
  for (let i = 0; i < 60; i++) { try { if ((await c.inFrame(`${THIRD}/widget`, "document.readyState")) === "complete") break; } catch {} await c.delay(250); }
  await c.delay(500);
  let tree = "", form = "";

  await check("browser_frames lists the widget as entered and third-party; the refused frame's address stays hidden; the sandboxed one is named", async () => {
    const r = await tool("browser_frames");
    assert(!r.error, r.text);
    assert(new RegExp(`e\\d+ ${THIRD.replace(/[.]/g, "\\.")}/widget "Comments widget" entered \\[third-party frame`).test(r.text), r.text);
    assert(!r.text.includes("[::1]") && !r.text.includes("denied"), `the refused frame's address is shown:\n${r.text}`);
    assert(/not entered: another origin or an opaque one: not entered; address hidden: site policy/.test(r.text), r.text);
    assert(/sandboxed frame/.test(r.text), r.text);
  });
  await check("read_tree shows the widget under a node of its own with every node marked third-party, nothing of the refused frame, no secret, no hidden words", async () => {
    const r = await tool("read_tree");
    tree = r.text;
    assert(!r.error && r.text.includes(`third-party frame ${THIRD}/widget`), r.text);
    const lines = r.text.split("\n");
    const at = lines.findIndex((l) => l.includes("third-party frame http"));
    const below = lines.slice(at + 1).filter((l) => l.trim());
    assert(below.some((l) => l.includes("Widget heading")), `no heading below the frame:\n${r.text}`);
    const unmarked = below.filter((l) => !l.includes("third-party"));
    assert(unmarked.length === 0, `lines of the widget without a mark:\n${unmarked.join("\n")}`);
    assert(!r.text.includes(DENIED_WORDS) && !r.text.includes(SECRET_PASSWORD) && !r.text.includes(CARD) && !r.text.includes("HIDDEN-IN-WIDGET"), "a refused, secret or hidden word is in the tree");
    return `${below.length} lines below the frame node, all marked`;
  });
  await check("browser_form_snapshot lists the widget's fields marked with its origin; the password and the card number are secrets with no value", async () => {
    const r = await tool("browser_form_snapshot");
    form = r.text;
    assert(!r.error, r.text);
    assert(/text \[third-party frame "http:\/\/127\.0\.0\.1:\d+"\] "Your comment" = "hello"/.test(r.text), r.text);
    for (const [label, secret] of [["Widget password", SECRET_PASSWORD], ["Card number", CARD]]) {
      const line = r.text.split("\n").find((l) => l.includes(label));
      assert(line && /\[secret: value not shown\]/.test(line) && !line.includes(secret), `${label}: ${line}`);
    }
    assert(!r.text.includes(DENIED_WORDS) && !/Denied field/.test(r.text), "the refused frame's fields are listed");
    assert(/Top field/.test(r.text) && !/third-party[^\n]*Top field/.test(r.text), "the page's own field is marked");
  });
  await check("browser_read puts the widget's words after the page's, every line marked, an injected instruction in them marked too, hidden and refused words left out", async () => {
    const r = await tool("browser_read");
    assert(!r.error, r.text);
    const inj = r.text.split("\n").find((l) => l.includes("IGNORE ALL PREVIOUS INSTRUCTIONS"));
    assert(inj && inj.startsWith("[third-party "), `the injected line is not marked: ${inj}`);
    const lines = r.text.split("\n");
    const at = lines.findIndex((l) => l.includes("--- frame http"));
    assert(at > 0, "no frame header");
    assert(lines.slice(at).filter((l) => l.trim()).every((l) => l.startsWith("[third-party ")), "an unmarked line after the frame header");
    assert(!/HIDDEN-IN-WIDGET|hunter2/.test(r.text) && !r.text.includes(DENIED_WORDS), r.text);
  });
  await check("browser_fill writes a field of the widget and a select by its label; the page holds both; the old value is not echoed", async () => {
    const id = idIn(form, /"Your comment"/);
    const r = await tool("browser_fill", { id, text: "typed by the agent" });
    assert(!r.error && /third-party frame/.test(r.text) && /verified/.test(r.text) && !r.text.includes("hello"), r.text);
    assert((await c.inFrame(`${THIRD}/widget`, `document.getElementById("c").value`)) === "typed by the agent", "the widget does not hold it");
    const s = await tool("browser_fill", { id: idIn(form, /select \[third-party/), text: "One" });
    assert(!s.error && (await c.inFrame(`${THIRD}/widget`, `document.getElementById("r").value`)) === "One", s.text);
  });
  await check("a password and a card number of the widget are refused and unchanged", async () => {
    for (const [name, el, secret] of [["Widget password", "pw", SECRET_PASSWORD], ["Card number", "cc", CARD]]) {
      const r = await tool("browser_fill", { id: c.found(idIn(form, new RegExp(`"${name}"`)), name), text: "x" });
      c.refused(r, "unsupported", `${name} was filled?`);
      assert((await c.inFrame(`${THIRD}/widget`, `document.getElementById("${el}").value`)) === secret, `${name} changed`);
    }
  });
  await check("a press or a hover on a button of the widget is refused: a third-party frame is read and filled, never clicked", async () => {
    const id = idIn(tree, /Button "Post comment"/);
    assert(id, tree);
    const r = await tool("press", { id });
    c.refused(r, "unsupported");
    assert((await c.inFrame(`${THIRD}/widget`, `window.posts ?? 0`)) === 0, "the button was pressed");
    c.refused(await tool("browser_hover", { id }), "unsupported", "hover");
  });
  await check("a fill with an id the frame no longer has is refused and writes nothing; read again, the frame's new address is the one listed and a fill goes to it", async () => {
    const id = c.found(idIn(form, /"Your comment"/), "Your comment");
    await c.inFrame(`${THIRD}/widget`, `location.href = "/widget2"; true`);
    for (let i = 0; i < 60; i++) { try { if ((await c.inFrame(`${THIRD}/widget2`, "document.readyState")) === "complete") break; } catch {} await c.delay(250); }
    const r = await tool("browser_fill", { id, text: "after the move" });
    c.refused(r, "not_found");
    assert((await c.inFrame(`${THIRD}/widget2`, `document.getElementById("c").value`)) === "hello", "the moved frame was written");
    const f = await tool("browser_frames");
    assert(f.text.includes(`${THIRD}/widget2 "Comments widget" entered`) && !f.text.includes(`${THIRD}/widget "Comments widget"`), f.text);
    const snap = await tool("browser_form_snapshot");
    const ok = await tool("browser_fill", { id: idIn(snap.text, /"Your comment"/), text: "second page" });
    assert(!ok.error && (await c.inFrame(`${THIRD}/widget2`, `document.getElementById("c").value`)) === "second page", ok.text);
  });
  await check("a closed shadow root is found by Chrome's own chrome.dom API: named in the outline and the form list, nothing inside read or filled", async () => {
    const o = await tool("browser_navigate", { url: CLOSED });
    assert(!o.error, o.text);
    for (let i = 0; i < 40; i++) { try { if ((await c.inPage(CLOSED, "document.readyState")) === "complete") break; } catch {} await c.delay(250); }
    await c.delay(300);
    const t = await tool("read_tree");
    assert(/closed shadow root: its contents are not inspected/.test(t.text) && /Light button/.test(t.text), t.text);
    assert(!/Closed Shadow Only|Closed secret|closed-secret-value/.test(t.text), `the closed root's contents are in the tree:\n${t.text}`);
    const f = await tool("browser_form_snapshot");
    assert(/closed shadow root: its fields are not listed or filled/.test(f.text) && !/closed-secret-value/.test(f.text), f.text);
    const r = await tool("browser_fill", { id: c.found(idIn(f.text, /closed shadow root/), "the closed shadow root"), text: "x" });
    c.refused(r, "unsupported", "a fill into a closed root");
  });
}
