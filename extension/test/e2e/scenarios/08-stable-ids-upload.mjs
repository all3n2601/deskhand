import { join } from "node:path";
export const title = "element ids across a multi-step form that re-renders itself, with a real file upload";
export const rows = "R6.10, R6.3";
export async function run(c) {
  const { assert, check, tool } = c;
  assert((await c.setDebugger(true)) === "on", "the switch is not on");
  const url = await c.open("/e2e/apply.html");
  const state = async () => JSON.parse(await c.inPage(url, `JSON.stringify({ step: state.step, file: state.file, renders: window.renders, uploads: window.uploads, submitted: window.submitted,
    values: Object.fromEntries([...document.querySelectorAll("#wiz input:not([type=file])")].map((i) => [i.dataset.k, i.value])), saved: state.v })`));
  let reads = 0;
  const read = async () => { reads++; return (await tool("read_tree")).text; };

  const first = await read();
  const held = Object.fromEntries([["TextField", "Full name"], ["TextField", "Email"], ["TextField", "Phone"], ["FileInput", "Résumé"], ["Button", "Next"]].map(([r, l]) => [l, c.refOf(first, r, l)]));
  assert(Object.values(held).every(Boolean), `one read of step 1 must name the five controls:\n${first.slice(0, 1500)}`);
  await check("one read of step 1 names the controls the walk uses, including the file input; Full name and Email are filled from it", async () => {
    for (const [l, v] of [["Full name", "Ada Lovelace"], ["Email", "ada@example.test"]]) {
      const r = await tool("browser_fill", { id: held[l], text: v });
      assert(!r.error && /verified/.test(r.text), `${l}: ${r.text}`);
    }
  });
  await check("browser_upload_file attaches a real file through the debugger: the page's change event fires, it re-renders around the file (every element replaced) and shows its name and size", async () => {
    const before = (await state()).renders;
    const r = await tool("browser_upload_file", { id: held["Résumé"], paths: [join(c.artifacts, "upload/resume.txt")] });
    assert(!r.error && /selected 1 file/.test(r.text) && /resume\.txt/.test(r.text), r.text);
    const s = await state();
    assert(s.renders === before + 1 && s.file === "resume.txt" && s.uploads.length === 1 && /^resume\.txt:\d+$/.test(s.uploads[0]), JSON.stringify(s));
    return r.text.split("\n")[0].slice(0, 120);
  });
  await check("Phone, by the id held from before the upload, is filled: the control it named was replaced and the id followed it (healed), nothing already typed was lost", async () => {
    const r = await tool("browser_fill", { id: held["Phone"], text: "555 0100" });
    const s = await state();
    assert(!r.error && /healed from/.test(r.text), r.text);
    assert(s.values.phone === "555 0100" && s.values.name === "Ada Lovelace" && s.values.email === "ada@example.test", JSON.stringify(s));
  });
  await check("Next, by the id held from before the upload, moves the form to step 2", async () => {
    const r = await tool("press", { id: held["Next"] });
    assert(!r.error && (await state()).step === 2, r.text);
  });
  await check("Email, by the id held from step 1, is refused as stale on step 2 (the position now holds Role): nothing is written, and the answer says to read again", async () => {
    const r = await tool("browser_fill", { id: held["Email"], text: "ada@elsewhere.test" });
    const s = await state();
    assert(r.error && /is stale/.test(r.text) && /read the page again/.test(r.text), r.text);
    assert(Object.values(s.values).every((v) => v === "") && s.saved.email === "ada@example.test", `a field of step 2 took the value: ${JSON.stringify(s)}`);
    return r.text.split("\n")[0].slice(0, 200);
  });
  const second = await read();
  const emp = c.refOf(second, "TextField", "Employer"), add = c.refOf(second, "Button", "Add another employer"), role = c.refOf(second, "TextField", "Role"), next = c.refOf(second, "Button", "Next");
  assert([emp, add, role, next].every(Boolean), `a read of step 2 names its controls:\n${second.slice(0, 1500)}`);
  await check("step 2: an added row replaces everything; Role and Next, held from before the row, still work", async () => {
    assert(!(await tool("browser_fill", { id: emp, text: "Analytical Engines Ltd" })).error, "employer");
    assert(!(await tool("press", { id: add })).error, "add");
    const r = await tool("browser_fill", { id: role, text: "Programmer" });
    const s = await state();
    assert(!r.error && s.values.role === "Programmer" && s.values.employer === "Analytical Engines Ltd" && "employer2" in s.values, `${r.text}\n${JSON.stringify(s)}`);
    const n = await tool("press", { id: next });
    assert(!n.error && (await state()).step === 3, n.text);
  });
  await check("the walk took 2 reads of the page for the controls of two steps; the review shows the uploaded file's name; nothing was submitted", async () => {
    const s = await state();
    assert(reads === 2, `${reads} reads`);
    assert(s.submitted === false, "submitted");
    assert(/Ada Lovelace \/ ada@example\.test \/ resume\.txt/.test(await c.inPage(url, `document.getElementById("summary").textContent`)), "the summary does not show the file");
    return `${reads} reads, ${c.calls} tool calls so far`;
  });
  await check("an upload outside the folders the person allowed is refused (policy_blocked) and a file is never attached", async () => {
    await c.navigate("/e2e/apply.html");
    const t = await read();
    const r = await tool("browser_upload_file", { id: c.refOf(t, "FileInput", "Résumé"), paths: [join(c.work, "audit.jsonl")] });
    assert(r.error && /policy_blocked|not_found|invalid_input/.test(r.text), r.text);
    assert((await state()).uploads.length === 0, "a file was attached");
    return r.text.split("\n")[0].slice(0, 160);
  });
}
