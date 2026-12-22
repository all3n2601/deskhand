// The small window the extension opens when it needs the person, not the model: to type what must go into a page's fields without
// the agent ever seeing it. It reads its request from the service worker by id, shows the origin the browser reports for the tab, and
// answers once; closing the window counts as saying no. Everything shown is put in with textContent, never as markup.
const api = globalThis.browser ?? globalThis.chrome;
const id = location.hash.slice(1);
const $ = (name) => document.getElementById(name);
let answered = false;

function answer(approved, values) {
  if (answered) return;
  answered = true;
  Promise.resolve(api.runtime.sendMessage({ type: "deskhand-prompt-answer", id, approved, values })).finally(() => window.close());
}

const INPUT_TYPES = { password: "password", email: "email", code: "text", username: "text", text: "text" };
const AUTOCOMPLETE = { password: "current-password", email: "email", code: "one-time-code", username: "username", text: "off" };
const KIND_LABEL = { password: "Password", email: "Email", code: "Verification code", username: "Username", text: "Text" };

// grow the window to its content, so the buttons are never below the fold
async function fitWindow() {
  try {
    await new Promise((resolve) => requestAnimationFrame(resolve));
    const missing = document.documentElement.scrollHeight - window.innerHeight;
    if (missing <= 0) return;
    const here = await api.windows.getCurrent();
    await api.windows.update(here.id, { height: here.height + missing });
  } catch (_) { /* window resize may be unsupported or constrained */ }
}

const expired = () => {
  const title = $("title");
  title.setAttribute("role", "status");
  title.textContent = "This request has expired.";
  $("origin-box").hidden = true;
  $("form").hidden = true;
  setTimeout(() => window.close(), 3000);
};
Promise.resolve(api.runtime.sendMessage({ type: "deskhand-prompt-init", id })).catch(() => null).then((spec) => {
  if (!spec) return expired();
  let host = spec.origin;
  try { host = new URL(spec.origin).host; } catch (_) { /* shown whole */ }
  $("host").textContent = host;
  $("origin").textContent = spec.origin;
  document.title = `Sign in to ${host}`;
  $("title").textContent = `Sign in to ${host}`;
  $("lock").textContent = spec.secure ? "🔒" : "⚠️";
  $("insecure").hidden = spec.secure;
  if (spec.reason) {
    $("reason").textContent = spec.reason;
    $("reason-line").hidden = false;
  }
  for (const field of spec.fields) {
    const label = document.createElement("label");
    const input = document.createElement("input");
    input.id = `f${field.el.replace(/\./g, "_")}`;
    input.type = INPUT_TYPES[field.kind] ?? "text";
    input.autocomplete = AUTOCOMPLETE[field.kind] ?? "off";
    input.maxLength = 1000;
    if (field.kind === "code") input.inputMode = "numeric";
    input.dataset.el = field.el;
    label.htmlFor = input.id;
    // the page's own label says which field this is (its words, not ours); the kind is the fallback
    label.textContent = field.label || KIND_LABEL[field.kind] || "Text";
    $("fields").append(label, input);
  }
  // Nothing here takes the keyboard by itself and the answer cannot be sent in the first moments: a keystroke the person was making
  // in the page when this window opened must not land in a field, nor press "Fill in".
  const opened = Date.now();
  $("ok").disabled = true;
  setTimeout(() => { $("ok").disabled = false; }, 600);
  void fitWindow();

  $("form").addEventListener("submit", (event) => {
    event.preventDefault();
    if (Date.now() - opened < 600) return;
    const values = {};
    for (const input of $("fields").querySelectorAll("input")) values[input.dataset.el] = input.value;
    answer(true, values);
  });
  $("cancel").addEventListener("click", () => answer(false));
  document.addEventListener("keydown", (event) => { if (event.key === "Escape") answer(false); });
});
