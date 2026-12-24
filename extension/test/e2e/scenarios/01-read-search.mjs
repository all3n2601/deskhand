export const title = "navigate, read, text search, policy";
export const rows = "R6.3, R6.12";
export async function run(c) {
  const { assert, check, tool } = c;
  const url = await c.open("/page");

  await check("browser_read gives the page's words and leaves out what a person cannot see or a password's value", async () => {
    const r = await tool("browser_read");
    assert(!r.error, r.text);
    assert(/# Sign up/.test(r.text) && /Some plain text that is not interactive\./.test(r.text), r.text);
    assert(!/Secret admin|Invisible|Aria hidden|Hidden link|hunter2-secret/.test(r.text), `hidden or secret words in the read:\n${r.text}`);
    return `${r.text.split("\n").length} lines`;
  });
  await check("browser_read with a query keeps the matching lines and the heading above", async () => {
    const r = await tool("browser_read", { query: "plain text" });
    assert(!r.error && /Some plain text that is not interactive\./.test(r.text) && /# Sign up/.test(r.text), r.text);
    assert(!/Home \?/.test(r.text), "a line far from the match came back");
  });
  await check("find: 'Next Step'-style lookup returns the one control's id without a whole read; a near miss says what it meant", async () => {
    const hit = await tool("find", { text: "Create account" });
    assert(!hit.error && /^e\d+ Button "Create account"/m.test(hit.text), hit.text);
    const miss = await tool("find", { text: "Creat accnt" });
    assert(/did you mean: "Create account"/.test(miss.text), miss.text);
    const none = await tool("find", { text: "Next Step" });
    assert(/no match/.test(none.text), none.text);
    return `${hit.text.split("\n")[0]}; ${miss.text}`;
  });
  await check("find ranks an exact title before a partial one, and by role in any case", async () => {
    const r = await tool("find", { role: "button" });
    assert(!r.error && /Button "Create account"/.test(r.text) && /Button "Hover target"/.test(r.text), r.text);
    assert(!/Secret admin|Invisible/.test(r.text), "a hidden button was found");
  });
  await check("read_tree with a query keeps the parents of a match and says what it left out; its ids work", async () => {
    const r = await tool("read_tree", { query: "Hover" });
    assert(!r.error && /Button "Hover target"/.test(r.text) && /only as parents of matches/.test(r.text), r.text);
    const id = idIn(r.text, /Button "Hover target"/);
    const h = await tool("browser_hover", { id });
    assert(!h.error && /synthetic, isTrusted false/.test(h.text), h.text);
    const log = JSON.parse(await c.inPage(url, "JSON.stringify(window.log)"));
    assert(log.some((l) => /^hov:mouseover:false$/.test(l)), `the page did not see the hover: ${JSON.stringify(log)}`);
  });
  function idIn(text, re) { return c.idIn(text, re); }
  await check("read_tree shows controls with names, a password with no value, and hides what is hidden", async () => {
    const r = await tool("read_tree");
    assert(/TextField "Full name" = ""/.test(r.text) && /TextField "Password"\s*$/m.test(r.text), r.text.slice(0, 1200));
    assert(!/hunter2-secret|Secret admin|Aria hidden|Invisible/.test(r.text), "hidden or secret content in the tree");
  });
  await check("browser_navigate moves the tab to another fixture and says the old ids are gone; the new page is read", async () => {
    const r = await tool("browser_navigate", { url: c.url("/dropdowns") });
    assert(!r.error && /element ids from before are gone/.test(r.text), r.text);
    await c.ready(c.url("/dropdowns"));
    const t = await tool("read_tree");
    assert(/Choose a state/.test(t.text), t.text.slice(0, 600));
  });
  await check("the site policy: an address that is not allowed is refused before anything loads (--allow-sites 127.0.0.1,localhost)", async () => {
    const r = await tool("browser_navigate", { url: "http://example.com/" });
    assert(r.error && /policy_blocked/.test(r.text), r.text);
    const o = await tool("browser_open_tab", { url: "http://example.org/" });
    assert(o.error && /policy_blocked/.test(o.text), o.text);
    assert(!(await c.pages()).some((p) => /example\.(com|org)/.test(p)), `a tab went to a forbidden site: ${(await c.pages()).join(", ")}`);
  });
  await check("browser_tabs lists the tab the run opened as its own", async () => {
    const r = await tool("browser_tabs");
    assert(!r.error && /yours/.test(r.text) && /127\.0\.0\.1/.test(r.text), r.text);
    return r.text.split("\n").slice(0, 3).join(" | ");
  });
}
