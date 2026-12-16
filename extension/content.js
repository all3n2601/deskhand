// deskhand page agent. Injected into a tab on demand by background.js (never declared as an
// always-on content script). Builds an accessibility-style tree of the page, and performs
// click / append on elements by id. Ids are child-index paths in the most recent snapshot.
//
// Rules this file enforces on purpose:
//  - password fields are never read and never written
//  - hidden elements (display:none, visibility:hidden, hidden, aria-hidden) are invisible to the agent
//  - every write is read back; `verified` says whether the page actually took it
(() => {
  if (globalThis.__deskhand) return;

  const api = globalThis.browser ?? globalThis.chrome;
  const MAX_TEXT = 120;
  const MAX_DEPTH = 40;
  const SKIP = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "HEAD", "META", "LINK", "TITLE", "IFRAME", "OBJECT", "EMBED"]);
  const LEAF_ROLES = new Set(["AXButton", "AXLink", "AXHeading", "AXCheckBox", "AXRadioButton", "AXTextField", "AXTextArea", "AXPopUpButton", "AXSlider", "AXImage"]);

  const ARIA_ROLES = {
    button: "AXButton", link: "AXLink", textbox: "AXTextField", searchbox: "AXTextField", checkbox: "AXCheckBox",
    switch: "AXCheckBox", radio: "AXRadioButton", combobox: "AXPopUpButton", listbox: "AXList", slider: "AXSlider",
    heading: "AXHeading", img: "AXImage", list: "AXList", table: "AXTable", tab: "AXRadioButton", menuitem: "AXMenuItem",
    navigation: "AXGroup", main: "AXGroup", dialog: "AXGroup", alert: "AXGroup", form: "AXGroup", region: "AXGroup",
  };
  const TAG_ROLES = {
    A: (el) => (el.hasAttribute("href") ? "AXLink" : null), BUTTON: () => "AXButton", TEXTAREA: () => "AXTextArea",
    SELECT: () => "AXPopUpButton", H1: () => "AXHeading", H2: () => "AXHeading", H3: () => "AXHeading", H4: () => "AXHeading",
    H5: () => "AXHeading", H6: () => "AXHeading", IMG: () => "AXImage", UL: () => "AXList", OL: () => "AXList",
    TABLE: () => "AXTable", NAV: () => "AXGroup", MAIN: () => "AXGroup", HEADER: () => "AXGroup", FOOTER: () => "AXGroup",
    ASIDE: () => "AXGroup", FORM: () => "AXGroup", DIALOG: () => "AXGroup", ARTICLE: () => "AXGroup", SECTION: (el) => (el.hasAttribute("aria-label") || el.hasAttribute("aria-labelledby") ? "AXGroup" : null),
    INPUT: (el) => {
      const t = (el.getAttribute("type") || "text").toLowerCase();
      if (t === "hidden") return null;
      if (["button", "submit", "reset", "image"].includes(t)) return "AXButton";
      if (t === "checkbox") return "AXCheckBox";
      if (t === "radio") return "AXRadioButton";
      if (t === "range") return "AXSlider";
      return "AXTextField"; // text, email, search, url, tel, password, number, ...
    },
  };

  const clean = (s) => (s ?? "").replace(/\s+/g, " ").trim();
  const cut = (s) => (s.length > MAX_TEXT ? s.slice(0, MAX_TEXT - 1) + "…" : s);

  function isHidden(el) {
    if (el.hidden || el.getAttribute("aria-hidden") === "true") return true;
    const cs = getComputedStyle(el);
    return cs.display === "none" || cs.visibility === "hidden";
  }
  const isPassword = (el) => el.tagName === "INPUT" && (el.getAttribute("type") || "").toLowerCase() === "password";
  const isEditable = (el) => el.isContentEditable && el.getAttribute("contenteditable") !== null;

  function roleOf(el) {
    const explicit = clean(el.getAttribute("role")).split(" ")[0];
    if (explicit && ARIA_ROLES[explicit]) return ARIA_ROLES[explicit];
    if (isEditable(el)) return "AXTextArea";
    const f = TAG_ROLES[el.tagName];
    return f ? f(el) : null;
  }

  function nameOf(el) {
    const label = el.getAttribute("aria-label");
    if (clean(label)) return cut(clean(label));
    const by = el.getAttribute("aria-labelledby");
    if (by) {
      const t = by.split(/\s+/).map((id) => document.getElementById(id)?.textContent ?? "").join(" ");
      if (clean(t)) return cut(clean(t));
    }
    if (el.labels && el.labels.length) {
      const t = [...el.labels].map((l) => l.textContent).join(" ");
      if (clean(t)) return cut(clean(t));
    }
    const alt = el.getAttribute("alt");
    if (clean(alt)) return cut(clean(alt));
    if (el.tagName === "INPUT" && ["button", "submit", "reset"].includes((el.getAttribute("type") || "").toLowerCase()) && clean(el.value)) {
      return cut(clean(el.value));
    }
    const isTextRole = ["BUTTON", "A", "H1", "H2", "H3", "H4", "H5", "H6", "LABEL"].includes(el.tagName) || el.hasAttribute("role");
    if (isTextRole && clean(el.textContent)) return cut(clean(el.textContent));
    const title = el.getAttribute("title");
    if (clean(title)) return cut(clean(title));
    const ph = el.getAttribute("placeholder");
    if (clean(ph)) return cut(clean(ph));
    return "";
  }

  function valueOf(el, role) {
    if (isPassword(el)) return undefined; // secrets never leave the page
    if (el.tagName === "INPUT") {
      const t = (el.getAttribute("type") || "text").toLowerCase();
      if (t === "checkbox" || t === "radio") return String(el.checked);
      if (["button", "submit", "reset", "image"].includes(t)) return undefined;
      return el.value;
    }
    if (el.tagName === "TEXTAREA") return el.value;
    if (el.tagName === "SELECT") return clean(el.selectedOptions?.[0]?.textContent);
    if (role === "AXSlider") return el.value;
    if (isEditable(el)) return el.textContent ?? "";
    if (el.getAttribute("role") === "checkbox" || el.getAttribute("role") === "switch") return String(el.getAttribute("aria-checked") === "true");
    return undefined;
  }

  // Build nodes; a node remembers its element in `el` until ids are assigned.
  function build(el, depth, budget) {
    if (budget.left <= 0 || depth > MAX_DEPTH) return [];
    if (el.nodeType === Node.TEXT_NODE) {
      const t = clean(el.nodeValue);
      if (!t) return [];
      budget.left--;
      return [{ role: "AXStaticText", title: "", value: cut(t), children: [] }];
    }
    if (el.nodeType !== Node.ELEMENT_NODE || SKIP.has(el.tagName) || isHidden(el)) return [];
    const role = roleOf(el);
    if (role && LEAF_ROLES.has(role)) {
      budget.left--;
      return [{ role, title: nameOf(el), value: valueOf(el, role), children: [], el }];
    }
    const kids = [];
    for (const c of el.childNodes) kids.push(...build(c, depth + 1, budget));
    if (!role) return kids; // a plain wrapper: show what is inside, not the wrapper
    budget.left--;
    return [{ role, title: nameOf(el), value: valueOf(el, role), children: kids, el }];
  }

  let elements = new Map(); // id -> element, from the last snapshot
  let ids = new WeakMap(); //  element -> id

  function finalize(node, id) {
    if (node.el) { elements.set(id, node.el); ids.set(node.el, id); }
    const out = { id, role: node.role, children: node.children.map((c, i) => finalize(c, id === "" ? String(i) : `${id}.${i}`)) };
    if (node.title) out.title = node.title;
    if (node.value !== undefined) out.value = node.value;
    return out;
  }

  function snapshot() {
    // Messages to the browser are limited to 1 MiB: shrink the tree until it fits.
    let max = 2000, out;
    for (let i = 0; i < 5; i++) {
      elements = new Map(); ids = new WeakMap();
      const budget = { left: max };
      const kids = build(document.body ?? document.documentElement, 0, budget);
      const root = { role: "AXWebArea", title: document.title, value: location.href, children: kids };
      out = finalize(root, "");
      if (budget.left <= 0) out.children.push({ id: String(out.children.length), role: "AXStaticText", value: "[page truncated: too many elements]", children: [] });
      if (JSON.stringify(out).length < 900000) return out;
      max = Math.floor(max / 2);
    }
    return out;
  }

  const live = (id) => {
    const el = elements.get(id);
    return el && el.isConnected ? el : null;
  };

  function click(id) {
    const el = live(id);
    if (!el) return { err: "not_found" };
    el.click();
    return { ok: {} };
  }

  function append(id, text) {
    const el = live(id);
    if (!el) return { err: "not_found" };
    if (isPassword(el)) return { err: "unsupported" }; // secrets go through human-in-the-loop, not the model
    const tag = el.tagName;
    if ((tag === "INPUT" && !["text", "email", "search", "url", "tel", "number", ""].includes((el.getAttribute("type") || "").toLowerCase())) || (tag !== "INPUT" && tag !== "TEXTAREA" && !isEditable(el))) {
      return { err: "unsupported" };
    }
    if (el.disabled || el.readOnly) return { err: "unsupported" };
    const read = () => (tag === "INPUT" || tag === "TEXTAREA" ? el.value : el.textContent ?? "");
    const before = read();
    const want = before + text;
    if (tag === "INPUT" || tag === "TEXTAREA") {
      // go through the prototype's setter so frameworks that track the value notice the change
      const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), "value")?.set;
      if (setter) setter.call(el, want); else el.value = want;
    } else {
      el.textContent = want;
    }
    el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertText", data: text }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    const after = read();
    return { ok: { before, after, verified: after === want } };
  }

  // ---- events -------------------------------------------------------------
  let watching = false;
  const send = (event) => { try { api.runtime.sendMessage({ type: "deskhand-event", event, url: location.href }); } catch (_) { /* extension reloaded */ } };
  const describe = (el) => {
    const role = roleOf(el);
    const e = { role: role ?? undefined, title: nameOf(el) || undefined };
    const id = ids.get(el);
    if (id !== undefined) e.id = id;
    return e;
  };
  const onInput = (ev) => {
    const el = ev.target;
    if (!(el instanceof Element) || isPassword(el)) return;
    const v = valueOf(el, roleOf(el));
    send({ kind: "value_changed", ...describe(el), value: v === undefined ? undefined : cut(v.slice(-80)) });
  };
  const onFocus = (ev) => {
    if (ev.target instanceof Element && !isPassword(ev.target)) send({ kind: "focus_changed", ...describe(ev.target) });
  };
  let titleObserver = null;
  function watch(on) {
    if (on && !watching) {
      document.addEventListener("input", onInput, true);
      document.addEventListener("focusin", onFocus, true);
      const t = document.querySelector("title");
      if (t) {
        titleObserver = new MutationObserver(() => send({ kind: "title_changed", role: "AXWebArea", title: document.title }));
        titleObserver.observe(t, { childList: true, characterData: true, subtree: true });
      }
    } else if (!on && watching) {
      document.removeEventListener("input", onInput, true);
      document.removeEventListener("focusin", onFocus, true);
      titleObserver?.disconnect();
      titleObserver = null;
    }
    watching = on;
    return { ok: {} };
  }

  globalThis.__deskhand = {
    run(cmd) {
      // Act only on the page the daemon checked: if the address moved since, refuse.
      if (typeof cmd.expect_url === "string" && cmd.expect_url !== location.href) return { err: "not_found" };
      switch (cmd.cmd) {
        case "snapshot": return { ok: snapshot() };
        case "click": return click(String(cmd.el));
        case "append": return append(String(cmd.el), String(cmd.text ?? ""));
        case "watch": return watch(cmd.on === true);
        default: return { err: "unsupported" };
      }
    },
  };
})();
