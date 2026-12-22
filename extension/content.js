// deskhand page agent. Injected into a tab on demand by background.js (never declared as an
// always-on content script). Builds an accessibility-style tree of the page, and performs
// click / append on elements by id. Ids are child-index paths in the most recent snapshot.
//
// Rules this file enforces on purpose:
//  - secret fields (passwords, one-time codes, card details) are never read and never written (fill, select and key presses all refuse them)
//  - hidden elements (display:none, visibility:hidden, hidden, aria-hidden) are invisible to the agent
//  - every write is read back; `verified` says whether the page actually took it
(() => {
  if (globalThis.__deskhand) return;

  const api = globalThis.browser ?? globalThis.chrome;
  const MAX_TEXT = 120;
  const MAX_DEPTH = 40;
  const SKIP = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "HEAD", "META", "LINK", "TITLE", "IFRAME", "OBJECT", "EMBED"]);
  const LEAF_ROLES = new Set(["AXButton", "AXLink", "AXHeading", "AXCheckBox", "AXRadioButton", "AXTextField", "AXTextArea", "AXPopUpButton", "AXSlider", "AXImage", "AXFileInput"]);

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
      if (t === "file") return "AXFileInput"; // browser_upload_file puts files in it; its value is the names it holds
      return "AXTextField"; // text, email, search, url, tel, password, number, ...
    },
  };

  const clean = (s) => (s ?? "").replace(/\s+/g, " ").trim();
  const cut = (s) => (s.length > MAX_TEXT ? s.slice(0, MAX_TEXT - 1) + "…" : s);

  // `getComputedStyle` of the window the element lives in: an element of a same-origin frame is styled there, not here
  const styleOf = (el) => (el.ownerDocument?.defaultView ?? window).getComputedStyle(el);
  function isHidden(el) {
    if (el.hidden || el.getAttribute("aria-hidden") === "true") return true;
    const cs = styleOf(el);
    return cs.display === "none" || cs.visibility === "hidden";
  }
  // A field whose value is a secret: a password, or one the page says is a one-time code, a card detail or a password
  // for a manager (`autocomplete`). Its value is never read and nothing is ever written to it.
  const SECRET_AUTOCOMPLETE = /(^|\s)(one-time-code|current-password|new-password|cc-[a-z-]+)(\s|$)/;
  // a field the person typed into through `browser_request_credentials`: while it holds anything, it is a secret like a password
  // (never read, listed, sent in an event, or written over), whatever kind of field it is. Not only while it holds exactly what was
  // typed: a page that trims, lowercases, groups or masks the value has not made it any less theirs.
  const typed = new WeakSet();
  const holdsTyped = (el) => typed.has(el) && el.value !== "";
  const isSecret = (el) => holdsTyped(el) || (el.tagName === "INPUT" && (el.getAttribute("type") || "").toLowerCase() === "password")
    || ((el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.tagName === "SELECT") && SECRET_AUTOCOMPLETE.test((el.getAttribute("autocomplete") || "").toLowerCase()));
  // disabled by itself or by a disabled fieldset around it (`el.disabled` is false for a control inside one), or read-only
  const locked = (el) => el.readOnly === true || (typeof el.matches === "function" && el.matches(":disabled"));
  const isEditable = (el) => el.isContentEditable && el.getAttribute("contenteditable") !== null;

  // What markup does not always say: a field that shows dots (CSS masking) or whose label, name, id, placeholder, title or
  // description speaks of a password, a code or a card. Judged on everything a person or a password manager would read, never
  // on a rich editor's own words. Used before anything is written; a miss here is still caught by `isSecret` for the
  // markup that says so, and by the daemon's own label check for what it lists.
  const SECRET_WORDS = /password|passcode|passphrase|one ?time|verification code|security code|auth(entication)? code|sms code|recovery code|backup code|2fa|mfa|two ?factor|card number|card no\b|credit card|cvv|cvc|social security|ssn|secret|\b(pin|otp)\b/i;
  const labelWords = (el) => {
    const root = el.getRootNode?.() ?? document;
    const parts = ["aria-label", "placeholder", "title", "name", "id", "autocomplete"].map((a) => el.getAttribute(a));
    for (const attr of ["aria-labelledby", "aria-describedby"]) {
      for (const i of (el.getAttribute(attr) || "").split(/\s+/)) if (i) parts.push((root.getElementById?.(i) ?? el.ownerDocument.getElementById(i))?.textContent);
    }
    if (el.labels) for (const l of el.labels) parts.push(l.textContent);
    // camelCase and separators read as words: cardNumber, current_password, one-time
    return parts.filter(Boolean).join(" ").replace(/([a-z])([A-Z])/g, "$1 $2").replace(/[_.\-]+/g, " ");
  };
  const masked = (el) => {
    try {
      const cs = styleOf(el);
      const v = cs.getPropertyValue("-webkit-text-security") || cs.webkitTextSecurity || "";
      return v !== "" && v !== "none";
    } catch { return false; }
  };
  const textEntry = (el) => el.tagName === "TEXTAREA" || (el.tagName === "INPUT" && TEXT_TYPES.includes((el.getAttribute("type") || "").toLowerCase())) || isEditable(el);
  // (a checkbox labelled "remember my password" is not a secret: only what takes typed text is judged by its words)
  const secretLike = (el) => isSecret(el) || (textEntry(el) && (SECRET_WORDS.test(labelWords(el)) || masked(el)));

  function roleOf(el) {
    const explicit = clean(el.getAttribute("role")).split(" ")[0];
    if (explicit && ARIA_ROLES[explicit]) return ARIA_ROLES[explicit];
    if (isEditable(el)) return "AXTextArea";
    const f = TAG_ROLES[el.tagName];
    return f ? f(el) : null;
  }

  function visibleText(el) {
    if (el.nodeType === Node.TEXT_NODE) return el.nodeValue || "";
    if (el.nodeType !== Node.ELEMENT_NODE || SKIP.has(el.tagName.toUpperCase()) || isHidden(el)) return "";
    let out = "";
    for (const c of el.childNodes) out += visibleText(c);
    return out;
  }

  // A hidden label element still names its field (accessible-name spec), but hidden words
  // inside a shown label must not leak into the name.
  const refText = (r) => isHidden(r) ? r.textContent : visibleText(r);

  function nameOf(el) {
    const label = el.getAttribute("aria-label");
    if (clean(label)) return cut(clean(label));
    const by = el.getAttribute("aria-labelledby");
    if (by) {
      const t = by.split(/\s+/).map((id) => { const r = el.ownerDocument.getElementById(id); return r ? refText(r) : ""; }).join(" ");
      if (clean(t)) return cut(clean(t));
    }
    if (el.labels && el.labels.length) {
      const t = [...el.labels].map(refText).join(" ");
      if (clean(t)) return cut(clean(t));
    }
    const alt = el.getAttribute("alt");
    if (clean(alt)) return cut(clean(alt));
    if (el.tagName === "INPUT" && ["button", "submit", "reset"].includes((el.getAttribute("type") || "").toLowerCase()) && clean(el.value)) {
      return cut(clean(el.value));
    }
    const isTextRole = ["BUTTON", "A", "H1", "H2", "H3", "H4", "H5", "H6", "LABEL"].includes(el.tagName) || el.hasAttribute("role");
    if (isTextRole) {
      const txt = clean(visibleText(el));
      if (txt) return cut(txt);
    }
    const title = el.getAttribute("title");
    if (clean(title)) return cut(clean(title));
    const ph = el.getAttribute("placeholder");
    if (clean(ph)) return cut(clean(ph));
    return "";
  }

  function valueOf(el, role) {
    // secrets never leave the page: what markup says is one, and what its label or masking says is one (the same judge the
    // fill and the form list use, so a field the fill refuses as a secret never has its value read here either)
    if (secretLike(el)) return undefined;
    if (el.tagName === "INPUT") {
      const t = (el.getAttribute("type") || "text").toLowerCase();
      if (t === "checkbox" || t === "radio") return String(el.checked);
      if (["button", "submit", "reset", "image"].includes(t)) return undefined;
      if (t === "file") return [...(el.files ?? [])].map((f) => f.name).join(", "); // names only, never a path
      return el.value;
    }
    if (el.tagName === "TEXTAREA") return el.value;
    if (el.tagName === "SELECT") return clean(el.selectedOptions?.[0]?.textContent);
    if (role === "AXSlider") return el.value;
    if (isEditable(el)) return el.textContent ?? "";
    if (el.getAttribute("role") === "checkbox" || el.getAttribute("role") === "switch") return String(el.getAttribute("aria-checked") === "true");
    return undefined;
  }

  // ---- frames ---------------------------------------------------------------
  // A frame the agent may read and act in: an <iframe> or <frame> of the page itself (one level only: a frame inside a frame is
  // not entered), not sandboxed (a sandbox, even one that keeps the page's origin, is the page saying "keep out"), showing a
  // document of the page's own origin and loaded. The browser hands out `contentDocument` for a document of the same origin and
  // for nothing else (null for another origin or an opaque one), so what is read here is never another site's: the daemon has
  // already judged this page's. Everything else is listed by `frames` with the reason and never entered.
  let frameLevel = 0; // 0 while the page's own document is read, 1 inside a frame
  let framesEntered = 0; // how many frames the last snapshot went into
  let frameCut = false; // a frame was cut short, or a frame was not entered for want of room
  const MAX_FRAMES = 100;
  const MAX_FRAME_NODES = 500; // one frame may not use up the page's budget of nodes
  function frameState(el) {
    if (frameLevel > 0 || el.ownerDocument !== document) return { reason: "a frame inside a frame is not entered" };
    if (el.hasAttribute("sandbox")) return { reason: "sandboxed frame" };
    let doc = null;
    try { doc = el.contentDocument; } catch (_) { doc = null; }
    if (!doc) return { reason: "another origin or an opaque one: not entered" };
    // `contentDocument` is also handed out for a sibling subdomain that and this page both relaxed with `document.domain`: that is
    // a site the policy may not allow. Only a document of exactly this page's origin is entered.
    try { if (doc.defaultView?.origin !== window.origin) return { reason: "another origin: not entered" }; } catch (_) { return { reason: "another origin: not entered" }; }
    if (doc.readyState === "loading" || !(doc.body ?? doc.documentElement)) return { reason: "still loading" };
    return { doc };
  }
  const isFrame = (el) => el.tagName === "IFRAME" || el.tagName === "FRAME";
  function frameNode(el, depth, budget) {
    const f = frameState(el);
    if (!f.doc) return [];
    if (framesEntered >= MAX_FRAMES) { frameCut = true; return []; } // the rest are listed by `frames`, not entered
    framesEntered++;
    budget.left--;
    // named by the frame element, never by the document inside: a document's title changes as the page works (a click
    // can retitle it), and a node whose name changes under a held id would not be found again
    const title = nameOf(el);
    // a frame has a share of the page's nodes of its own, so a large one cannot crowd out the rest of the page
    const own = { left: Math.max(0, Math.min(budget.left >> 1, MAX_FRAME_NODES)) };
    const start = own.left;
    frameLevel++;
    let kids;
    try { kids = build(f.doc.body ?? f.doc.documentElement, depth + 1, own); } finally { frameLevel--; }
    budget.left -= start - own.left;
    if (own.left <= 0) frameCut = true;
    return [{ role: "AXGroup", title: cut(title ? `frame ${title}` : "frame"), children: kids, el }];
  }
  // how many frames of the page are not entered (for the note "N frames not inspected")
  const frameCount = () => [...document.querySelectorAll("iframe,frame")].filter((f) => ids.get(f) === undefined).length;

  // Build nodes; a node remembers its element in `el` until ids are assigned.
  let depthCut = false; // the last snapshot did not go below MAX_DEPTH somewhere
  function build(el, depth, budget) {
    if (depth > MAX_DEPTH) { depthCut = true; return []; }
    if (budget.left <= 0) return [];
    if (el.nodeType === Node.TEXT_NODE) {
      const t = clean(el.nodeValue);
      if (!t) return [];
      budget.left--;
      return [{ role: "AXStaticText", title: "", value: cut(t), children: [] }];
    }
    if (el.nodeType === Node.ELEMENT_NODE && isFrame(el)) return isHidden(el) ? [] : frameNode(el, depth, budget);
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

  let treeCut = false; // the last snapshot left elements out
  function snapshot() {
    // Messages to the browser are limited to 1 MiB: shrink the tree until it fits.
    let max = 2000, out;
    treeCut = false;
    depthCut = false;
    for (let i = 0; i < 5; i++) {
      elements = new Map(); ids = new WeakMap();
      framesEntered = 0; frameCut = false;
      const budget = { left: max };
      const kids = build(document.body ?? document.documentElement, 0, budget);
      const root = { role: "AXWebArea", title: document.title, value: location.href, children: kids };
      out = finalize(root, "");
      treeCut = budget.left <= 0 || max < 2000 || frameCut;
      if (budget.left <= 0) out.children.push({ id: String(out.children.length), role: "AXStaticText", value: "[page truncated: too many elements]", children: [] });
      if (JSON.stringify(out).length < 900000) return out;
      max = Math.floor(max / 2);
    }
    return out;
  }

  // The page's own frames, one line each: the id the snapshot gave the frame (only a frame that was entered has one), what it is
  // called, where it points (origin and path: never a query or a fragment, which carry tokens), whether it is entered and, if not,
  // why. The words are the page's. Read-only: nothing is touched, and nothing is read from a frame that was not entered but the
  // address the page gave it.
  function frames() {
    snapshot(); // so that the ids are the ones a read of the page gives right now
    const out = [];
    let more = false;
    const all = allFrames();
    for (const el of all) {
      if (out.length >= MAX_FRAMES) { more = true; break; }
      const f = { title: cut(clean(el.getAttribute("title")) || clean(el.getAttribute("name"))) };
      let st = isHidden(el) ? { reason: "hidden frame" } : frameState(el);
      const id = ids.get(el);
      if (st.doc && id === undefined) st = { reason: "not in the page's outline (hidden, or the page is too large)" };
      if (st.doc) {
        f.supported = true;
        f.id = id;
        f.title = cut(clean(st.doc.title)) || f.title;
        f.origin = location.origin;
        f.path = el.hasAttribute("srcdoc") ? "(srcdoc)" : st.doc.location.protocol === "about:" ? "about:blank" : st.doc.location.pathname;
        const ch = detectDocChallenges(st.doc, out.length + 1, id);
        if (ch.length > 0) f.challenge = ch[0];
      } else {
        f.supported = false;
        f.reason = st.reason;
        try {
          const u = new URL(el.src, location.href);
          if (u.protocol === "http:" || u.protocol === "https:") { f.origin = u.origin; f.path = u.pathname; }
        } catch (_) { /* no address */ }
        const ch = classifyFrameUrl(el, document);
        if (ch) f.challenge = { ...ch, frame: out.length + 1 };
      }
      out.push(f);
    }
    return { frames: out, more, url: location.href, parentOrigin: location.origin, parentPath: location.pathname };
  }

  // ---- page text -------------------------------------------------------------
  // The words on the page in reading order, as lines: headings marked with #, list items with -, table rows with
  // cells joined by |, preformatted text with its line breaks. The same rules as the snapshot: hidden elements
  // (display:none, visibility:hidden, hidden, aria-hidden) are not read, and neither are scripts, styles or
  // iframes. A field's typed value is not page text, and a password's never leaves the page. `truncated` says the
  // page was longer than this reads (too many characters, or nested deeper than the walk goes).
  const TEXT_LIMIT = 400000;
  const BLOCK = new Set(["ADDRESS", "ARTICLE", "ASIDE", "BLOCKQUOTE", "DD", "DETAILS", "DIALOG", "DIV", "DL", "DT", "FIELDSET", "FIGCAPTION", "FIGURE", "FOOTER", "FORM", "H1", "H2", "H3", "H4", "H5", "H6", "HEADER", "HR", "LI", "MAIN", "NAV", "OL", "P", "PRE", "SECTION", "SUMMARY", "TABLE", "TR", "UL", "BR"]);
  const INLINE_DISPLAY = new Set(["inline", "contents", "inline-block", "inline-flex", "inline-grid", "inline-table", "ruby", "none"]);
  // an element's tag, in capitals also for SVG and other elements the browser names in lower case
  const tagOf = (el) => el.tagName.toUpperCase();
  const skipped = (el) => SKIP.has(tagOf(el)) || isHidden(el);
  const isField = (tag) => tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
  // a break before and after: by its tag, or by how the page lays it out (a link styled display:block is a line)
  const isBlock = (el) => BLOCK.has(tagOf(el)) || !INLINE_DISPLAY.has(styleOf(el).display);

  // The words inside one element as running text, with the same rules (not `textContent`, which would also carry
  // hidden elements and scripts). `keepBreaks` keeps a preformatted block's line breaks.
  function wordsOf(el, depth, state) {
    if (depth > MAX_DEPTH) { state.truncated = true; return ""; }
    if (el.nodeType === Node.TEXT_NODE) return el.nodeValue;
    if (el.nodeType !== Node.ELEMENT_NODE || skipped(el) || isField(tagOf(el))) return "";
    if (tagOf(el) === "BR") return "\n";
    let s = "";
    for (const c of el.childNodes) s += wordsOf(c, depth + 1, state);
    return isBlock(el) ? `\n${s}\n` : s;
  }

  function pageText() {
    const lines = [];
    const state = { truncated: false };
    let cur = "";
    let mark = ""; // "# " or "- " waiting for the first words of its element
    let size = 0;
    const push = (t) => {
      if (state.truncated && size >= TEXT_LIMIT) return;
      const room = TEXT_LIMIT - size;
      if (t.length > room) { t = t.slice(0, Math.max(room, 0)); state.truncated = true; }
      if (!t) return;
      size += t.length + 1;
      lines.push(t);
    };
    const flush = () => {
      const t = cur.replace(/[ \t\r\n\u00a0]+/g, " ").trim();
      cur = "";
      if (!t) return; // an empty element keeps no line, and its mark waits for the next words
      push(mark + t);
      mark = "";
    };
    const walk = (el, depth) => {
      if (size >= TEXT_LIMIT) { state.truncated = true; return; }
      if (depth > MAX_DEPTH) { state.truncated = true; return; }
      if (el.nodeType === Node.TEXT_NODE) { cur += el.nodeValue; return; }
      if (el.nodeType !== Node.ELEMENT_NODE || skipped(el)) return;
      const tag = tagOf(el);
      if (isField(tag)) return; // values are not page text (see the snapshot)
      const block = isBlock(el);
      if (block) flush();
      const own = /^H[1-6]$/.test(tag) ? "#".repeat(Number(tag[1])) + " " : tag === "LI" ? "- " : "";
      if (own) mark = own;
      if (tag === "PRE") {
        for (const l of wordsOf(el, depth, state).split("\n")) { const t = l.replace(/\s+$/, ""); if (t.trim()) push(mark + t); mark = ""; }
        return;
      }
      if (tag === "TR") {
        const cells = [];
        for (const c of el.children) {
          if ((c.tagName !== "TD" && c.tagName !== "TH") || skipped(c)) continue;
          cells.push(clean(wordsOf(c, depth + 1, state)));
        }
        cur += cells.join(" | ");
        flush();
        return;
      }
      for (const c of el.childNodes) walk(c, depth + 1);
      if (block) flush();
      if (own) mark = ""; // an element with no words of its own does not hand its mark to the next one
    };
    walk(document.body ?? document.documentElement, 0);
    flush();
    return { text: lines.join("\n"), truncated: state.truncated };
  }

  function pageLinks(max) {
    const out = [];
    for (const a of document.querySelectorAll("a[href]")) {
      if (out.length >= max) break;
      const href = a.href;
      if (!/^https?:/i.test(href)) continue;
      let hidden = false;
      for (let p = a; p && !hidden; p = p.parentElement) hidden = skipped(p);
      if (hidden) continue;
      out.push({ text: cut(clean(wordsOf(a, 0, { truncated: false }))), href });
    }
    return out;
  }

  const live = (id) => {
    const el = elements.get(id);
    if (!el || !el.isConnected) return null;
    // an element of a frame counts only while its document is the one the frame shows now, and the frame is still one that is
    // entered: a frame that went elsewhere leaves its old elements "connected" to a document nobody shows
    const doc = el.ownerDocument;
    if (doc !== document) {
      const host = doc.defaultView?.frameElement;
      if (!host || host.ownerDocument !== document || host.contentDocument !== doc || host.hasAttribute("sandbox")) return null;
    }
    return el;
  };

  // The control a person would be pressing at a point of the viewport (CSS pixels from its top-left corner): what is painted
  // there, and then the nearest element above it, in the page's own tree, that the last snapshot gave an id. Only a control
  // counts (a button, link, field, heading, image ...): a group, list or table at that point is not something to press, a
  // frame cannot be entered, and neither can a shadow root (the snapshot does not list what is inside one: a point there is
  // refused, not answered with the host's nearest link). Nothing is touched; the id then goes through the same gates as any press.
  const NOT_CONTROLS = new Set(["AXGroup", "AXList", "AXTable", "AXWebArea"]);
  function elementAt(x, y) {
    if (!Number.isFinite(x) || !Number.isFinite(y) || x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) return { err: "invalid_input" };
    let hit = document.elementFromPoint(x, y);
    while (hit && hit.shadowRoot) {
      const inner = hit.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    if (!hit) return { err: "not_found" };
    if (["IFRAME", "FRAME", "OBJECT", "EMBED"].includes(hit.tagName)) return { err: "unsupported" };
    if (hit.getRootNode() !== document) return { err: "unsupported" }; // inside a shadow root: nothing there was listed
    for (let el = hit; el; el = el.parentElement) {
      const id = ids.get(el);
      if (id === undefined) continue;
      const role = roleOf(el);
      if (!role || NOT_CONTROLS.has(role)) return { err: "unsupported" }; // the nearest named thing is a container, not what was meant
      return { ok: { id, role, title: nameOf(el) } };
    }
    return { err: "not_found" }; // nothing there that the last snapshot named
  }

  function click(id) {
    const el = live(id);
    if (!el) return { err: "not_found" };
    // a click on a file input opens the system's file picker, which this does not govern: browser_upload_file is the way in
    if (el.tagName === "INPUT" && (el.getAttribute("type") || "").toLowerCase() === "file") return { err: "unsupported" };
    const was = leafOf(el.ownerDocument);
    el.click();
    if (leafOf(el.ownerDocument) === was) focusField(el); // unless the page's own handler moved focus (a picker, a dialog)
    return { ok: {} };
  }

  // A click moves focus, as a person's does; a scripted `click()` alone does not, and then text meant for the field that was
  // clicked would go to the one that still had focus. The clicked control takes focus (a text field with its caret at the
  // end of what it holds); a click on something that cannot take focus takes it from the field it was in. A field that
  // already has focus is left as it is, caret and all.
  function focusField(el) {
    const doc = el.ownerDocument; // a field of a frame takes focus in its own document
    if (!el.isConnected || leafOf(doc) === el) return;
    el.focus({ preventScroll: true });
    if (leafOf(doc) !== el) {
      const was = leafOf(doc);
      if (was && was !== doc.body && was !== doc.documentElement) was.blur();
      return;
    }
    const tag = el.tagName;
    const field = tag === "TEXTAREA" || (tag === "INPUT" && TEXT_TYPES.includes((el.getAttribute("type") || "").toLowerCase()));
    if (!field && !isEditable(el)) return;
    try {
      if (field) {
        const n = el.value.length;
        if (el.selectionStart !== null) el.setSelectionRange(n, n);
      } else {
        const r = doc.createRange();
        r.selectNodeContents(el);
        r.collapse(false);
        const sel = doc.defaultView.getSelection();
        sel.removeAllRanges();
        sel.addRange(r);
      }
    } catch { /* a type with no caret */ }
  }

  function append(id, text) {
    const el = live(id);
    if (!el) return { err: "not_found" };
    if (secretLike(el)) return { err: "unsupported" }; // secrets go through human-in-the-loop, not the model
    const tag = el.tagName;
    if ((tag === "INPUT" && !["text", "email", "search", "url", "tel", "number", ""].includes((el.getAttribute("type") || "").toLowerCase())) || (tag !== "INPUT" && tag !== "TEXTAREA" && !isEditable(el))) {
      return { err: "unsupported" };
    }
    if (locked(el)) return { err: "unsupported" };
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


  // ---- fill, select, hover, focus, key ------------------------------------
  // Everything here is a synthetic event: `isTrusted` is false. Page handlers run; the browser's own
  // default actions for trusted input (typing a character, Tab moving focus, Enter submitting a form,
  // CSS :hover) do not. Values are written the way frameworks expect (native setter, then input and
  // change events) and every write is read back, once now and once after the page has had a moment to
  // react, so a controlled input that reverts the value is reported as not verified.
  const TEXT_TYPES = ["text", "email", "search", "url", "tel", "number", ""];
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const SETTLE_MS = 50;

  function writeValue(el, value) {
    const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), "value")?.set;
    if (setter) setter.call(el, value); else el.value = value;
  }

  async function toggle(el, type, want) {
    const w = want.trim().toLowerCase();
    if (w !== "true" && w !== "false") return { err: "invalid_input" };
    const desired = w === "true";
    if (type === "radio" && !desired) return { err: "unsupported" }; // a radio is unchecked by choosing another
    const before = String(el.checked);
    if (el.checked !== desired) el.click(); // a real click: toggles, fires input and change, honours preventDefault
    await sleep(SETTLE_MS);
    const after = String(el.checked);
    return { ok: { before, after, verified: after === String(desired), kind: type } };
  }

  // an option is disabled by itself or by a disabled optgroup around it (`o.disabled` is false inside one)
  const optionLocked = (o) => o.disabled || o.matches(":disabled");

  // The option `want` names: the one whose label is it, else the one whose value is. Exactly one, and not disabled.
  function pickOption(el, want) {
    let hits = [...el.options].filter((o) => clean(o.label || o.textContent) === clean(want));
    if (hits.length === 0) hits = [...el.options].filter((o) => o.value === want);
    if (hits.length !== 1) return { err: "invalid_input" }; // no such option, or more than one by that name
    if (optionLocked(hits[0])) return { err: "unsupported" };
    return { opt: hits[0] };
  }

  const chosenLabels = (el) => [...el.selectedOptions].map((o) => clean(o.label || o.textContent));

  // A multiple select takes its options as a JSON list of strings (the engine's value is one string), or one name that
  // is not a list: it ends up with exactly those chosen and the rest not.
  async function selectMany(el, want) {
    let list = [want];
    try { const j = JSON.parse(want); if (Array.isArray(j)) list = j; } catch (_) { /* one name */ }
    if (list.length === 0 || list.length > 100 || !list.every((x) => typeof x === "string")) return { err: "invalid_input" };
    const chosen = new Set();
    for (const w of list) {
      const r = pickOption(el, w);
      if (r.err) return r;
      if (chosen.has(r.opt)) return { err: "invalid_input" }; // two names for one option
      chosen.add(r.opt);
    }
    const before = chosenLabels(el).join(", ");
    // a disabled option is the page's to set (a locked, preselected one stays as it is): only the others are changed
    for (const o of el.options) if (!optionLocked(o)) o.selected = chosen.has(o);
    const want_ix = [...chosen].map((o) => o.index).sort((a, b) => a - b).join();
    el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    await sleep(SETTLE_MS);
    // by position, not by node: a page that re-renders its options still passes if the same ones are chosen
    const enabled = [...el.options].filter((o) => !optionLocked(o));
    const verified = enabled.filter((o) => o.selected).map((o) => o.index).join() === want_ix;
    return { ok: { before, after: chosenLabels(el).join(", "), verified, kind: "multiple select" } };
  }

  async function selectOption(el, want) {
    if (el.multiple) return selectMany(el, want);
    const r = pickOption(el, want);
    if (r.err) return r;
    const opt = r.opt;
    const label = () => chosenLabels(el)[0] ?? "";
    const before = label();
    opt.selected = true;
    el.selectedIndex = opt.index;
    el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    await sleep(SETTLE_MS);
    return { ok: { before, after: label(), verified: el.selectedIndex === opt.index, kind: "select" } };
  }

  async function set(id, want) {
    const el = live(id);
    if (!el) return { err: "not_found" };
    if (secretLike(el)) return { err: "unsupported" }; // secrets go through human-in-the-loop, not the model
    if (locked(el)) return { err: "unsupported" };
    const tag = el.tagName;
    const type = (el.getAttribute("type") || "").toLowerCase();
    if (tag === "SELECT") return selectOption(el, want);
    if (tag === "INPUT" && (type === "checkbox" || type === "radio")) return toggle(el, type, want);
    const field = tag === "TEXTAREA" || (tag === "INPUT" && TEXT_TYPES.includes(type));
    if (!field && !isEditable(el)) return { err: "unsupported" };
    const read = () => (field ? el.value : el.textContent ?? "");
    const before = read();
    if (field) writeValue(el, want); else el.textContent = want;
    el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertReplacementText", data: want }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    const now = read();
    await sleep(SETTLE_MS);
    const after = read();
    return { ok: { before, after, verified: now === want && after === want, kind: field ? (tag === "TEXTAREA" ? "textarea" : "text") : "rich text" } };
  }

  function hover(id) {
    const el = live(id);
    if (!el) return { err: "not_found" };
    const r = el.getBoundingClientRect();
    const at = { clientX: Math.round(r.left + r.width / 2), clientY: Math.round(r.top + r.height / 2), view: el.ownerDocument.defaultView, composed: true };
    // enter events do not bubble, as in a browser
    for (const type of ["pointerover", "pointerenter", "mouseover", "mouseenter", "pointermove", "mousemove"]) {
      const init = { ...at, bubbles: !type.endsWith("enter"), cancelable: true };
      el.dispatchEvent(type.startsWith("pointer") ? new PointerEvent(type, { ...init, pointerType: "mouse", isPrimary: true }) : new MouseEvent(type, init));
    }
    return { ok: {} };
  }

  // the focused element of a document, through open shadow roots
  const leafOf = (doc) => {
    let a = doc.activeElement;
    while (a?.shadowRoot?.activeElement) a = a.shadowRoot.activeElement; // open shadow roots only
    return a;
  };
  // The focused element of the page itself. Where a frame has focus this is the frame: typing and key presses are not sent into
  // one (`browser_fill` writes a field of a frame; `kind: "frame"` in the key probe says why a key is refused there).
  const activeLeaf = () => leafOf(document);

  function focus(id) {
    const el = live(id);
    if (!el) return { err: "not_found" };
    el.focus({ preventScroll: true });
    return { ok: { verified: leafOf(el.ownerDocument) === el } };
  }

  function scrollTo(id) {
    const el = live(id);
    if (!el) return { err: "not_found" };
    el.scrollIntoView({ block: "center", inline: "nearest" });
    return { ok: { verified: false } };
  }

  // k: { key, code, key_code, ctrl, alt, shift, meta }, built by the daemon from a validated chord.
  function press(k, textKey) {
    if (typeof k.key !== "string" || !k.key) return { err: "invalid_input" };
    const el = activeLeaf() ?? document.body;
    if (isSecret(el) && textKey) return { err: "unsupported" }; // never put a character into a password field
    const init = { key: k.key, code: k.code, keyCode: k.key_code, which: k.key_code, ctrlKey: !!k.ctrl, altKey: !!k.alt, shiftKey: !!k.shift, metaKey: !!k.meta,
      bubbles: true, cancelable: true, composed: true, view: window };
    const down = new KeyboardEvent("keydown", init);
    el.dispatchEvent(down);
    let prevented = down.defaultPrevented;
    const prints = (k.key.length === 1 && !k.ctrl && !k.meta) || k.key === "Enter";
    if (!prevented && prints) {
      const code = k.key === "Enter" ? 13 : k.key.charCodeAt(0);
      const kp = new KeyboardEvent("keypress", { ...init, charCode: code, keyCode: code, which: code });
      el.dispatchEvent(kp);
      prevented = kp.defaultPrevented;
    }
    el.dispatchEvent(new KeyboardEvent("keyup", init));
    const role = roleOf(el);
    return { ok: { default_prevented: prevented, target: `${role ?? el.tagName.toLowerCase()} ${role ? nameOf(el) : ""}`.trim() } };
  }

  // What a real (trusted) key press would land on, read without sending anything. `mark` remembers the element that has focus, so
  // that `moved` can say whether a Tab went anywhere. For Enter the answer says what it would act on, so the daemon can judge it
  // like any press: `kind` is `frame` (focus is inside an embedded frame, which is not entered), `button` (a button, link or widget:
  // `submit` is its own label), `field` (a single-line field or a select: `submit` is the label of the form's default button, "" if
  // there is none) or `multiline` (a text area or rich editor, which Enter may send); `field_name` is the focused control's own
  // label (never a secret's). The form's default button is the first submit button among `form.elements` (which includes buttons
  // tied to the form from outside with `form=`).
  let marked = null;
  const describeFocus = (el) => `${roleOf(el) ?? el.tagName.toLowerCase()} ${secretLike(el) ? "" : nameOf(el)}`.trim();
  const WIDGET_ROLES = ["button", "link", "menuitem", "menuitemcheckbox", "menuitemradio", "tab", "option", "switch", "checkbox", "radio", "treeitem", "gridcell", "row"];
  const defaultButton = (form) => {
    for (const c of form.elements) {
      if ((c.tagName === "BUTTON" && c.type === "submit") || (c.tagName === "INPUT" && ["submit", "image"].includes(c.type))) return c;
    }
    return null;
  };
  function keyProbe(cmd) {
    const el = activeLeaf();
    const none = !el || el === document.body || el === document.documentElement;
    if (cmd.moved === true) return { ok: { moved: !none && el !== marked, target: none ? "" : describeFocus(el) } };
    if (cmd.mark === true) marked = el;
    if (none) return { ok: { target: "", secret: false, submit: "", focused: false, kind: "none", field_name: "" } };
    const secret = secretLike(el);
    const role = (el.getAttribute("role") || "").split(" ")[0];
    const inputType = el.tagName === "INPUT" ? (el.getAttribute("type") || "text").toLowerCase() : "";
    let kind = "field";
    let submit = "";
    if (["IFRAME", "FRAME", "OBJECT", "EMBED"].includes(el.tagName)) {
      kind = "frame";
    } else if (inputType === "file") {
      kind = "file"; // Enter opens the system's file picker: not a key this sends
    } else if (el.tagName === "TEXTAREA" || isEditable(el)) {
      kind = "multiline";
      if (el.form) { const b = defaultButton(el.form); if (b) submit = nameOf(b) || clean(b.textContent); }
    } else if (["BUTTON", "A", "SUMMARY"].includes(el.tagName) || WIDGET_ROLES.includes(role) || ["button", "submit", "reset", "image"].includes(inputType) || el.tagName === "LABEL" || (el.hasAttribute("tabindex") && !el.matches("input, select, textarea"))) {
      kind = "button";
      submit = nameOf(el) || clean(el.textContent);
    } else if (el.form) {
      const b = defaultButton(el.form);
      if (b) submit = nameOf(b) || clean(b.textContent);
    }
    return { ok: { target: describeFocus(el), secret, submit: cut(submit), focused: true, kind, field_name: secret ? "" : cut(nameOf(el) || clean(el.getAttribute("placeholder"))) } };
  }

  // Text typed where the caret is, in the control that has focus: it goes in at the caret (replacing a selection), the
  // page is told as an edit (beforeinput then input on a text field; the browser's own edit events on a rich editor),
  // and what the field holds afterwards is read back. Never a password, a one-time code, a card detail or a field the
  // page marks read-only; a line break is only typed into a multi-line field, since in a single-line one it would have
  // to submit the form. Synthetic: `isTrusted` is false.
  const squash = (t) => t.replace(/\s+/g, "");

  async function typeText(raw) {
    const el = activeLeaf();
    if (!el || el === document.body || el === document.documentElement) return { err: "not_found" }; // nothing has focus
    if (secretLike(el)) return { err: "unsupported" };
    if (locked(el) || el.getAttribute("aria-readonly") === "true" || el.getAttribute("aria-disabled") === "true") return { err: "unsupported" };
    const tag = el.tagName;
    const type = (el.getAttribute("type") || "").toLowerCase();
    const field = tag === "TEXTAREA" || (tag === "INPUT" && TEXT_TYPES.includes(type));
    if (!field && !isEditable(el)) return { err: "unsupported" };
    const text = raw.replace(/\r\n?/g, "\n");
    if (tag === "INPUT" && text.includes("\n")) return { err: "invalid_input" };
    if (!field && text.includes("\n") && el.getAttribute("aria-multiline") === "false") return { err: "invalid_input" };
    if (field) {
      const before = el.value;
      let s = before.length, e = before.length;
      try { if (el.selectionStart !== null) { s = el.selectionStart; e = el.selectionEnd; } } catch { /* no caret in this type: the text is added at the end */ }
      const want = before.slice(0, s) + text + before.slice(e);
      if (el.maxLength >= 0 && want.length > el.maxLength) return { err: "invalid_input" }; // a person's typing would stop at the limit
      if (!el.dispatchEvent(new InputEvent("beforeinput", { bubbles: true, cancelable: true, composed: true, inputType: "insertText", data: text }))) {
        // a page that takes over its own edits (an input mask, an editor): we do not write, but it may have
        await sleep(SETTLE_MS);
        return { ok: { before, after: el.value, verified: false, cancelled: true, changed: el.value !== before } };
      }
      writeValue(el, want);
      if (el.value !== want) { // the browser would not hold it (a number or email field given text it cannot take): leave the field as it was
        writeValue(el, before);
        try { if (el.selectionStart !== null) el.setSelectionRange(s, e); } catch { /* ignore */ }
        return { ok: { before, after: el.value, verified: false } };
      }
      try { if (el.selectionStart !== null) el.setSelectionRange(s + text.length, s + text.length); } catch { /* ignore */ }
      el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertText", data: text }));
      const now = el.value;
      await sleep(SETTLE_MS);
      const after = el.value;
      return { ok: { before, after, verified: now === want && after === want } };
    }
    // a rich text editor: the caret must be inside it. The browser's own edit command tells the page (beforeinput,
    // input); a line break is a soft one (shift+Enter's), never a paragraph, which editors read as Enter (send).
    const sel = getSelection();
    if (!sel.rangeCount || !el.contains(sel.anchorNode)) {
      const r = document.createRange();
      r.selectNodeContents(el);
      r.collapse(false);
      sel.removeAllRanges();
      sel.addRange(r);
    }
    const before = el.textContent ?? "";
    const replaced = squash(sel.toString());
    let done = true;
    text.split("\n").forEach((line, i) => {
      if (!done) return;
      if (i > 0) done = document.execCommand("insertLineBreak");
      if (done && line) done = document.execCommand("insertText", false, line);
    });
    await sleep(SETTLE_MS);
    const after = el.textContent ?? "";
    if (!done) return { ok: { before, after, verified: false, cancelled: after === before, changed: after !== before } };
    const want = squash(before).length - replaced.length + squash(text).length;
    return { ok: { before, after, verified: squash(text) === "" ? after !== before : squash(after).length === want } };
  }

  // ---- forms ----------------------------------------------------------------
  // The page's fields as a list for a form fill: what each is called (its label, kept apart from its value), its
  // kind, whether it is required or invalid and what the browser says is wrong, the options of a select. Read-only.
  // The ids are the ones a snapshot of this moment gives (the page is read again here), so they name the same
  // elements `set` acts on. A secret's value is never listed, and nor is a file's.
  const FIELD_ROLES = new Set(["AXTextField", "AXTextArea", "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXSlider", "AXFileInput"]);
  const MAX_FIELDS = 300;
  const MAX_OPTIONS = 100;
  const FORM_BUDGET = 600000; // characters of JSON: a message to the browser is limited to 1 MiB
  const cutTo = (s, n) => (s.length > n ? s.slice(0, n - 1) + "…" : s);

  // The scope a radio's group lives in, as a short key the same for every radio of it in one listing: its form, or with none
  // the document or shadow root it is in. A group is a name within one of those, so two forms may each have a group "plan".
  const scopeOf = (el, scopes) => {
    const s = el.form ?? el.getRootNode?.() ?? el.ownerDocument;
    if (!scopes.has(s)) scopes.set(s, `f${scopes.size + 1}`);
    return scopes.get(s);
  };

  function fieldInfo(el, id, role, scopes = new Map()) {
    const tag = el.tagName;
    const f = { id, name: nameOf(el), kind: "custom" };
    const native = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
    if (locked(el)) f.editable = false;
    if (!native && !isEditable(el)) { f.unsupported = "custom widget: use browser_click"; return f; }
    // a secret is judged before anything else is read from it: not its value, and not what the page says is wrong with it.
    // Judged as the fill judges it (`secretLike`: the markup, and the label or masking), so a field the fill would refuse as a
    // secret is listed as one and never read
    if (secretLike(el)) { f.kind = "password"; f.secret = true; f.unsupported = "secret: ask the person to enter it"; return f; }
    if (el.required || el.getAttribute("aria-required") === "true") f.required = true;
    if ((el.validity && !el.validity.valid) || el.getAttribute("aria-invalid") === "true") {
      f.invalid = true;
      const m = clean(el.validationMessage);
      if (m) f.validation = cutTo(m, 200);
    }
    if (tag === "INPUT") {
      const type = el.type || "text";
      f.kind = type;
      if (type === "file") { f.unsupported = "file input: not filled"; return f; }
      if (type === "checkbox" || type === "radio") {
        f.checked = el.checked;
        if (type === "radio") {
          f.option = cutTo(clean(f.name || el.value), 80);
          if (el.name) { f.group = cutTo(clean(el.name), 80); f.form = scopeOf(el, scopes); }
        }
        return f;
      }
      if (!TEXT_TYPES.includes(type)) f.unsupported = `input type ${type}: not filled`;
      f.value = cutTo(el.value, 500);
      return f;
    }
    if (tag === "TEXTAREA") { f.kind = "textarea"; f.value = cutTo(el.value, 500); return f; }
    if (tag === "SELECT") {
      f.kind = "select";
      f.value = cutTo(clean(el.selectedOptions?.[0]?.label || el.selectedOptions?.[0]?.textContent), 120);
      if (el.multiple) { f.multiple = true; f.value = cutTo(chosenLabels(el).join(", "), 500); }
      f.options = [...el.options].slice(0, MAX_OPTIONS).map((o) => {
        const x = { value: cutTo(o.value, 120), label: cutTo(clean(o.label || o.textContent), 120) };
        if (o.selected) x.selected = true;
        if (optionLocked(o)) x.disabled = true;
        return x;
      });
      if (el.options.length > MAX_OPTIONS) f.options_cut = el.options.length;
      return f;
    }
    f.kind = "rich text"; // contenteditable
    f.value = cutTo(clean(el.textContent), 500);
    return f;
  }

  function form() {
    snapshot();
    const fields = [];
    let size = 0;
    let truncated = treeCut || depthCut;
    const scopes = new Map();
    for (const [id, el] of elements) {
      const role = roleOf(el);
      if (!FIELD_ROLES.has(role)) continue;
      if (fields.length >= MAX_FIELDS || size > FORM_BUDGET) { truncated = true; break; }
      const f = fieldInfo(el, id, role, scopes);
      size += JSON.stringify(f).length;
      fields.push(f);
    }
    // the frames that were entered, by the id of their node: the fields below one are that frame's
    const entered = [];
    for (const [id, el] of elements) if (isFrame(el) && entered.length < MAX_FRAMES) entered.push(id);
    const challenges = detectChallenges();
    return { title: document.title, url: location.href, fields, truncated, frames: frameCount(), entered, challenges };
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
    if (!(el instanceof Element) || isSecret(el)) return;
    const v = valueOf(el, roleOf(el));
    send({ kind: "value_changed", ...describe(el), value: v === undefined ? undefined : cut(v.slice(-80)) });
  };
  const onFocus = (ev) => {
    if (ev.target instanceof Element && !isSecret(ev.target)) send({ kind: "focus_changed", ...describe(ev.target) });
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

  // ---- file inputs (browser_upload_file) ------------------------------------------------------------
  // A page script cannot set a file input's files, so the extension's debugger does it (see background.js). This marks the
  // input for it, counts the events the page gets, and reads back what the input holds (names and sizes, never paths). The
  // debugger asks for the element by `fileTarget`, from this world: nothing is written into the page, where its script could
  // see a mark and move it to another input.
  let upload = null; // { el, count of events, how to stop listening }
  function endUpload() {
    if (!upload) return null;
    const u = upload;
    upload = null;
    u.el.removeEventListener("change", u.on, true);
    u.el.removeEventListener("input", u.on, true);
    return u;
  }
  function fileMark(id, count, token) {
    const el = live(id);
    if (!el) return { err: "not_found" };
    if (typeof token !== "string" || !/^[0-9a-f-]{20,64}$/.test(token) || !Number.isInteger(count) || count < 1) return { err: "invalid_input" };
    if (el.tagName !== "INPUT" || (el.getAttribute("type") || "").toLowerCase() !== "file") return { err: "unsupported" };
    if (el.ownerDocument !== document) return { err: "unsupported" }; // an input of a frame: the debugger would reach it, but frames are not where files go
    if (el.matches(":disabled") || el.hasAttribute("webkitdirectory") || el.hasAttribute("directory")) return { err: "unsupported" }; // a folder picker is another thing
    if (count > 1 && !el.multiple) return { err: "invalid_input" };
    endUpload();
    const u = { el, token, change: 0, input: 0, on: null };
    u.on = (e) => { if (e.type === "change") u.change++; else u.input++; };
    el.addEventListener("change", u.on, true);
    el.addEventListener("input", u.on, true);
    upload = u;
    return { ok: { multiple: el.multiple } };
  }
  // the element a marked upload is for, to the debugger and only if it holds the token it was given
  const fileTarget = (token) => (upload && upload.token === token && upload.el.isConnected ? upload.el : null);
  function fileDone() {
    const u = endUpload();
    if (!u) return { err: "not_found" };
    const files = [...(u.el.files ?? [])].map((f) => ({ name: f.name, size: f.size }));
    return { ok: { files, change: u.change, input: u.input, cleared: files.length === 0 } };
  }

  // ---- credentials: fields the person fills in themselves ---------------------------------------------------------------------
  // The extension shows the person a window of its own and brings back what they typed; it goes straight into the fields below.
  // Nothing here reads a value, and what is written is never part of an answer. A field qualifies if it takes typed text (a
  // password included: that is the point), is shown, can be written to, and is in the page itself (a frame is not where a person
  // is asked to sign in: they could not tell which document they were typing into). The field the person is shown is pinned when
  // they are asked (under a token only this script knows): what is filled later is that element, not whatever an id points to by
  // then, and only while it is still the same kind of field with the same label. What was typed counts as a secret from then on.
  const CRED_TYPES = [...TEXT_TYPES, "password"];
  const pins = new Map(); // token -> { id, el, type, label }
  function credField(el) {
    if (!el || el.ownerDocument !== document) return null;
    const type = (el.getAttribute("type") || "").toLowerCase();
    const ok = el.tagName === "TEXTAREA" || (el.tagName === "INPUT" && CRED_TYPES.includes(type));
    if (!ok || locked(el) || isHidden(el) || el.getClientRects().length === 0) return null;
    return { type: el.tagName === "TEXTAREA" ? "textarea" : type || "text", label: clean(nameOf(el)).replace(/[\p{Cf}\p{Cc}]/gu, "").slice(0, 60) };
  }
  // what the person will be asked for, by id: the field's kind and its own label (the page's words, shown as such)
  function credDescribe(els) {
    if (!Array.isArray(els) || els.length === 0 || els.length > 6) return { err: "invalid_input" };
    const found = [];
    let ineligible = false;
    for (const id of els) {
      const el = typeof id === "string" ? live(id) : null;
      if (!el) return { err: "not_found" };
      const f = credField(el);
      if (!f) ineligible = true; else found.push({ id, el, ...f });
    }
    if (ineligible) return { err: "unsupported" };
    while (pins.size > 24) pins.delete(pins.keys().next().value); // a request nobody finished does not pile up
    const fields = found.map((f) => {
      const token = [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join(""); // (randomUUID needs a secure context: not every page is one)
      pins.set(token, { id: f.id, el: f.el, type: f.type, label: f.label });
      return { el: f.id, token, type: f.type, label: f.label, secret: secretLike(f.el) };
    });
    return { ok: { fields } };
  }
  // write what the person typed, into the very fields they were shown. The answer says which tokens were filled, and why not for the
  // others, never what was written.
  async function credFill(entries) {
    if (!Array.isArray(entries) || entries.length === 0 || entries.length > 6) return { err: "invalid_input" };
    if (!entries.every((e) => e && typeof e.token === "string" && typeof e.value === "string" && e.value.length <= 1000)) return { err: "invalid_input" };
    const out = { filled: [], gone: [], empty: [], rejected: [] };
    // first find every field that is still what the person was shown, and only then write: a field that is gone is known before
    // the first character goes in (a page's handlers run between writes and may change what is there)
    const todo = [];
    for (const e of entries) {
      const pin = pins.get(e.token);
      pins.delete(e.token); // a pin is good for one fill
      const f = pin && pin.el.isConnected ? credField(pin.el) : null;
      if (!pin || !f || f.type !== pin.type || f.label !== pin.label) out.gone.push(e.token);
      else if (e.value === "") out.empty.push(e.token); // nothing typed: the field is left as it is
      else todo.push([e.token, pin.el, e.value]);
    }
    const written = [];
    for (const [token, el, value] of todo) {
      if (!el.isConnected) { out.gone.push(token); continue; }
      typed.add(el); // a secret from before the page hears of it: no event it sees can carry the value anywhere
      el.focus({ preventScroll: true });
      writeValue(el, value);
      el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertReplacementText", data: value }));
      el.dispatchEvent(new Event("change", { bubbles: true }));
      written.push([token, el, value]);
    }
    await sleep(SETTLE_MS);
    // a page that clears or rewrites what was typed has not taken it: said, so the person is not told it went in
    for (const [id, el, value] of written) (el.isConnected && el.value === value ? out.filled : out.rejected).push(id);
    return { ok: out };
  }

  // ---- CAPTCHA / bot-wall detection (R6.11, read-only: never solve or interact) ----
  const MAX_CHALLENGES = 20;
  const GENERIC_CHALLENGE_PROMPT = /^(please\s+)?(verify(\s+that)?\s+you\s+are(\s+a)?\s+human|prove\s+you\s+are(\s+a)?\s+human|i['’]?m\s+not\s+a\s+robot|i\s+am\s+not\s+a\s+robot|human\s+verification|are\s+you(\s+a)?\s+(robot|human)\??|security\s+check\s*[:!\-]|complete(\s+the)?\s+(security\s+check|captcha)|enter(\s+the)?\s+captcha(\s+code)?|press\s+(&|and)\s+hold\b|slide\s+to\s+verify|captcha(\s+(code|text|answer))?\s*[:*]?)$/i;
  const CAPTCHA_LABEL_PROMPT = /^((enter|type|solve)\s+(the\s+)?captcha(\s+(code|text|answer))?|captcha(\s+(code|text|answer))?)$/i;
  const PROSE_ANCESTOR = "article, blockquote, pre, code";
  // A word every prompt above has one of (a loose net: "press" also catches "express"). Only the elements around a run of the
  // page's text that has one are looked at; a page without any is not walked at all.
  const GENERIC_WORD = /human|robot|captcha|security|press|slide/i;
  const GENERIC_CANDIDATE = "h1, h2, h3, h4, h5, h6, label, button, [role='button'], [role='checkbox'], [role='dialog'], [role='alert'], p, div, span";

  function allFrames() {
    const all = [...document.querySelectorAll("iframe,frame")];
    for (const el of [...all]) {
      const doc = frameState(el).doc;
      if (doc && ids.get(el) !== undefined) all.push(...doc.querySelectorAll("iframe,frame"));
    }
    return all;
  }

  // the element a node is inside: its parent, or for the top of an open shadow root the element that hosts it
  const parentOf = (p) => p.parentElement ?? p.parentNode?.host ?? null;

  // The document and the OPEN shadow roots in it, nested ones too. A closed root cannot be read from a page script and is not:
  // a challenge inside one is not detected (unsupported). Only read: nothing is attached, opened or changed.
  function openRoots(doc) {
    const roots = [doc];
    for (let i = 0; i < roots.length; i++) {
      const w = doc.createTreeWalker(roots[i], NodeFilter.SHOW_ELEMENT);
      for (let n = w.nextNode(); n; n = w.nextNode()) if (n.shadowRoot) roots.push(n.shadowRoot);
    }
    return roots;
  }

  function isHiddenDeep(el) {
    for (let p = el; p && p.nodeType === Node.ELEMENT_NODE; p = parentOf(p)) {
      if (isHidden(p)) return true;
    }
    return false;
  }

  function hasBox(el) {
    try {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0;
    } catch { return false; }
  }

  function parseHttpUrl(raw, doc) {
    if (!raw || typeof raw !== "string") return null;
    try {
      const u = new URL(raw, (doc?.location?.href) || location.href);
      return (u.protocol === "http:" || u.protocol === "https:") ? u : null;
    } catch { return null; }
  }

  const hostIs = (host, domain) => host === domain || host.endsWith("." + domain);
  const familyOf = (kind) => kind.startsWith("recaptcha") ? "recaptcha" : kind;

  function nodeIdFor(el) {
    for (let p = el; p && p !== p.ownerDocument?.body && p !== p.ownerDocument?.documentElement; p = parentOf(p)) {
      const id = ids.get(p);
      if (id !== undefined) return id;
    }
    const host = el?.ownerDocument && el.ownerDocument !== document ? el.ownerDocument.defaultView?.frameElement : null;
    return host ? (ids.get(host) ?? null) : null;
  }

  function classifyFrameUrl(el, doc) {
    const u = parseHttpUrl(el.getAttribute("src") || el.src, doc);
    if (!u) return null;
    const host = u.hostname.toLowerCase();
    const path = u.pathname.toLowerCase();
    if ((hostIs(host, "google.com") || hostIs(host, "recaptcha.net") || hostIs(host, "gstatic.com")) && path.includes("/recaptcha")) {
      const size = (u.searchParams.get("size") || "").toLowerCase();
      const inBadge = !!el.closest?.(".grecaptcha-badge");
      if (size === "invisible" || inBadge || !!el.closest?.("[data-size='invisible']")) {
        return { kind: inBadge ? "recaptcha_v3" : "recaptcha_v2", visibility: "loaded", confidence: "high" };
      }
      const vis = !isHiddenDeep(el) && hasBox(el) ? "visible" : "loaded";
      return { kind: "recaptcha_v2", visibility: vis, confidence: "high" };
    }
    if (hostIs(host, "hcaptcha.com")) {
      const size = (u.searchParams.get("size") || "").toLowerCase();
      const vis = size !== "invisible" && !isHiddenDeep(el) && hasBox(el) ? "visible" : "loaded";
      return { kind: "hcaptcha", visibility: vis, confidence: "high" };
    }
    if (host === "challenges.cloudflare.com" || host.endsWith(".challenges.cloudflare.com")) {
      const isInterstitial = !!(doc?.querySelector?.("#challenge-form, #challenge-stage, .cf-browser-verification, form[action*='__cf_chl_']"));
      const vis = !path.includes("invisible") && !isHiddenDeep(el) && hasBox(el) ? "visible" : "loaded";
      return { kind: isInterstitial ? "cloudflare_interstitial" : "turnstile", visibility: vis, confidence: "high" };
    }
    if (hostIs(host, "arkoselabs.com") || hostIs(host, "funcaptcha.com")) {
      const vis = !isHiddenDeep(el) && hasBox(el) ? "visible" : "loaded";
      return { kind: "arkose", visibility: vis, confidence: "high" };
    }
    return null;
  }

  function classifyScript(el, doc) {
    const u = parseHttpUrl(el.getAttribute("src") || el.src, doc);
    if (!u) return null;
    const host = u.hostname.toLowerCase();
    const path = u.pathname.toLowerCase();
    if ((hostIs(host, "google.com") || hostIs(host, "recaptcha.net") || hostIs(host, "gstatic.com")) && path.includes("/recaptcha")) {
      const render = (u.searchParams.get("render") || "").trim();
      const kind = (render && render.toLowerCase() !== "explicit") ? "recaptcha_v3" : "recaptcha";
      return { kind, visibility: "loaded", confidence: "high" };
    }
    if (hostIs(host, "hcaptcha.com") && (path.includes("api.js") || path.includes("/1/"))) {
      return { kind: "hcaptcha", visibility: "loaded", confidence: "high" };
    }
    if (host === "challenges.cloudflare.com" && path.includes("turnstile")) {
      return { kind: "turnstile", visibility: "loaded", confidence: "high" };
    }
    if (hostIs(host, "arkoselabs.com") || hostIs(host, "funcaptcha.com")) {
      return { kind: "arkose", visibility: "loaded", confidence: "high" };
    }
    return null;
  }

  function hasSubmitControl(form) {
    for (const c of form.elements) {
      if (isHiddenDeep(c) || c.matches?.(":disabled")) continue;
      if (c.tagName === "BUTTON" && (c.getAttribute("type") || "submit").toLowerCase() === "submit") return true;
      if (c.tagName === "INPUT" && ["submit", "image"].includes((c.getAttribute("type") || "").toLowerCase())) return true;
    }
    return false;
  }

  function submitFormsOf(doc) {
    const all = [...doc.querySelectorAll("form")].filter((f) => !isHiddenDeep(f) && hasSubmitControl(f));
    const nonSearch = all.filter((f) => {
      if ((f.getAttribute("role") || "").toLowerCase() === "search") return false;
      return [...f.elements].some((c) => {
        if (isHiddenDeep(c)) return false;
        const t = (c.getAttribute("type") || "text").toLowerCase();
        return c.tagName === "TEXTAREA" || c.tagName === "SELECT" || (c.tagName === "INPUT" && !["hidden", "submit", "button", "reset", "image", "search"].includes(t));
      });
    });
    return nonSearch.length > 0 ? nonSearch : all;
  }

  function formFor(el) {
    if (!el || el.nodeType !== Node.ELEMENT_NODE) return null;
    if (el.tagName === "FORM") return el;
    if (el.form) return el.form;
    return el.closest?.("form") ?? null;
  }

  // A control a person answers a check with: a box to tick, a button to press or hold, a field to type the code into.
  const CHALLENGE_CONTROL = "input:not([type=hidden]), button, select, textarea, [role='button'], [role='checkbox'], [role='slider']";
  // The part of a page a check is asked in: a form, a dialog or an alert.
  const CHALLENGE_CONTEXT = "form, [role='dialog'], [role='alertdialog'], [role='alert']";
  // A page with no more words than a bot wall has (its prompt, a line of help, a reference number).
  const NEAR_EMPTY_PAGE = 600;
  const hasVisibleControl = (root) => [...root.querySelectorAll(CHALLENGE_CONTROL)].some((c) => !isHiddenDeep(c));

  // The element a generic "verify you are human" check is anchored to, or null. Words alone are not a check: prose names
  // checks too (a help page's "Are you a robot?" heading, a blog's "Security check:"). A prompt counts only where a check is
  // asked: inside a form, a dialog or an alert; on or beside a control in the same container; or on a near-empty page that has
  // a control. A heading counts only inside a form, a dialog or an alert. Read-only: nothing is clicked, focused or scrolled.
  function genericChallenge(doc) {
    let pageLen = null;
    const nearEmpty = () => {
      if (pageLen === null) pageLen = clean(doc.body.innerText || "").length;
      return pageLen <= NEAR_EMPTY_PAGE && hasVisibleControl(doc.body);
    };
    // one pass over the page's words first: most pages name no check at all, and then no element is looked at
    if (!GENERIC_WORD.test(doc.body.textContent || "")) return null;
    // the few elements a prompt could be: the nearest ancestors of a run of text with one of the words (a prompt is short, so
    // its element is close to its text), in the order of the page
    const near = new Set();
    const walker = doc.createTreeWalker(doc.body, NodeFilter.SHOW_TEXT);
    for (let t = walker.nextNode(); t; t = walker.nextNode()) {
      if (!GENERIC_WORD.test(t.nodeValue)) continue;
      for (let p = t.parentElement, i = 0; p && p !== doc.body && i < 6 && !near.has(p); p = p.parentElement, i++) near.add(p);
    }
    const candidates = [...near].filter((el) => el.matches(GENERIC_CANDIDATE))
      .sort((a, b) => (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1));
    for (const el of candidates) {
      // the cheap tests first (the words, then the pattern); styles and ancestors only for an element whose words are a prompt
      // Skip wrapper containers that have block children when checking generic div/p/span
      if ((el.tagName === "DIV" || el.tagName === "SPAN" || el.tagName === "P") && el.querySelector("h1,h2,h3,h4,h5,h6,p,div,form,article,ul,ol,table")) continue;
      const raw = el.textContent;
      if (!raw || raw.length > 1000) continue;
      const txt = clean(raw);
      if (!txt || txt.length > 140) continue;
      let hit = GENERIC_CHALLENGE_PROMPT.test(txt);
      if (!hit && el.tagName === "LABEL" && CAPTCHA_LABEL_PROMPT.test(txt)) {
        const f = formFor(el);
        if (f && f.querySelector("input:not([type=hidden]):not([type=submit])")) hit = true;
      }
      if (!hit) continue;
      if (isHiddenDeep(el) || el.closest(PROSE_ANCESTOR)) continue;
      const f = formFor(el);
      if (f || el.closest(CHALLENGE_CONTEXT)) return f ?? el;
      if (/^H[1-6]$/.test(el.tagName)) continue; // a bare heading is a title, never a check
      if (el.matches(CHALLENGE_CONTROL) || hasVisibleControl(el)) return el;
      const box = el.parentElement;
      if (box && box !== doc.body && box !== doc.documentElement && hasVisibleControl(box)) return el;
      if (nearEmpty()) return el;
    }
    return null;
  }

  function detectDocChallenges(doc, ownFrameIndex, ownFrameId, frameMap) {
    if (!doc) return [];
    const items = [];
    const seenEls = new Set();
    const confRank = { high: 3, medium: 2, low: 1 };
    const add = (entry, el) => {
      if (el) seenEls.add(el);
      items.push({ ...entry, _el: el ?? null });
    };
    // markers are looked for in the document and in its open shadow roots
    const roots = openRoots(doc);
    const all = (sel) => (roots.length === 1 ? doc.querySelectorAll(sel) : roots.flatMap((r) => [...r.querySelectorAll(sel)]));
    // the frame index a provider's wrapper takes from the frame inside it: kept here, never written on the page's elements
    const wrapperFrame = new WeakMap();

    // 1. Cloudflare interstitial DOM markers
    const cfNodes = all("form#challenge-form, form[action*='__cf_chl_'], #challenge-stage, #challenge-running, #cf-challenge-running, .cf-browser-verification, #cf-please-wait");
    if (cfNodes.length > 0) {
      const el = cfNodes[0];
      add({ kind: "cloudflare_interstitial", visibility: "visible", confidence: "high", id: nodeIdFor(el) ?? ownFrameId ?? null, frame: ownFrameIndex ?? null, at_submit: false }, el);
    }

    // 2. Provider frames inside this document
    for (const ifr of all("iframe,frame")) {
      const ch = classifyFrameUrl(ifr, doc);
      if (!ch) continue;
      const fIdx = frameMap?.get(ifr) ?? ownFrameIndex ?? null;
      // if inside a known provider wrapper, let the wrapper merge the frame index rather than duplicating
      const wrapper = ifr.closest?.(".g-recaptcha, .grecaptcha-badge, .h-captcha, .cf-turnstile, #FunCaptcha, .funcaptcha, #arkose-enforcement");
      if (wrapper) {
        if (wrapperFrame.get(wrapper) == null) wrapperFrame.set(wrapper, fIdx);
        continue;
      }
      add({ ...ch, id: nodeIdFor(ifr) ?? ownFrameId ?? null, frame: fIdx, at_submit: false }, ifr);
    }

    // 3. Explicit provider widgets
    for (const el of all(".g-recaptcha")) {
      const inv = (el.getAttribute("data-size") || "").toLowerCase() === "invisible";
      const vis = (!inv && !isHiddenDeep(el)) ? "visible" : "loaded";
      const fIdx = wrapperFrame.get(el) ?? ownFrameIndex ?? null;
      add({ kind: "recaptcha_v2", visibility: vis, confidence: "high", id: nodeIdFor(el) ?? ownFrameId ?? null, frame: fIdx, at_submit: false }, el);
    }
    for (const el of all(".grecaptcha-badge")) {
      const fIdx = wrapperFrame.get(el) ?? ownFrameIndex ?? null;
      add({ kind: "recaptcha_v3", visibility: "loaded", confidence: "high", id: nodeIdFor(el) ?? ownFrameId ?? null, frame: fIdx, at_submit: false }, el);
    }
    for (const el of all(".h-captcha, [data-hcaptcha-widget-id]")) {
      if (seenEls.has(el)) continue;
      const inv = (el.getAttribute("data-size") || "").toLowerCase() === "invisible";
      const vis = (!inv && !isHiddenDeep(el)) ? "visible" : "loaded";
      const fIdx = wrapperFrame.get(el) ?? ownFrameIndex ?? null;
      add({ kind: "hcaptcha", visibility: vis, confidence: "high", id: nodeIdFor(el) ?? ownFrameId ?? null, frame: fIdx, at_submit: false }, el);
    }
    for (const el of all(".cf-turnstile")) {
      const inv = (el.getAttribute("data-size") || "").toLowerCase() === "invisible" || (el.getAttribute("data-appearance") || "").toLowerCase() === "interaction-only";
      const vis = (!inv && !isHiddenDeep(el)) ? "visible" : "loaded";
      const fIdx = wrapperFrame.get(el) ?? ownFrameIndex ?? null;
      add({ kind: "turnstile", visibility: vis, confidence: "high", id: nodeIdFor(el) ?? ownFrameId ?? null, frame: fIdx, at_submit: false }, el);
    }
    for (const el of all("#FunCaptcha, .funcaptcha, #arkose-enforcement, #enforcement-frame")) {
      const vis = !isHiddenDeep(el) ? "visible" : "loaded";
      const fIdx = wrapperFrame.get(el) ?? ownFrameIndex ?? null;
      add({ kind: "arkose", visibility: vis, confidence: "high", id: nodeIdFor(el) ?? ownFrameId ?? null, frame: fIdx, at_submit: false }, el);
    }
    for (const el of all("[data-pkey]")) {
      if (seenEls.has(el) || el.closest("#FunCaptcha, .funcaptcha, #arkose-enforcement")) continue;
      const vis = !isHiddenDeep(el) ? "visible" : "loaded";
      add({ kind: "arkose", visibility: vis, confidence: "medium", id: nodeIdFor(el) ?? ownFrameId ?? null, frame: ownFrameIndex ?? null, at_submit: false }, el);
    }

    // 4. Scripts (also used to infer bare [data-sitekey] provider)
    const scripts = [];
    for (const sc of all("script[src]")) {
      const s = classifyScript(sc, doc);
      if (s) scripts.push({ ...s, _el: sc });
    }
    const scriptProviders = [...new Set(scripts.map((s) => familyOf(s.kind)))];

    for (const el of all("[data-sitekey]")) {
      if (seenEls.has(el) || el.matches(".g-recaptcha, .h-captcha, .cf-turnstile")) continue;
      const inv = (el.getAttribute("data-size") || "").toLowerCase() === "invisible";
      const vis = (!inv && !isHiddenDeep(el)) ? "visible" : "loaded";
      const kind = scriptProviders.length === 1 ? (scripts.find((s) => familyOf(s.kind) === scriptProviders[0])?.kind ?? "recaptcha") : "recaptcha";
      add({ kind, visibility: vis, confidence: "medium", id: nodeIdFor(el) ?? ownFrameId ?? null, frame: ownFrameIndex ?? null, at_submit: false }, el);
    }

    // 5. Hidden token response inputs (only when that provider isn't already recorded for the same form/doc)
    const respRules = [
      ["textarea[name='g-recaptcha-response'], input[name='g-recaptcha-response'], #g-recaptcha-response", "recaptcha"],
      ["textarea[name='h-captcha-response'], input[name='h-captcha-response']", "hcaptcha"],
      ["input[name='cf-turnstile-response']", "turnstile"],
      ["input[name='fc-token']", "arkose"],
    ];
    for (const [sel, kind] of respRules) {
      for (const el of all(sel)) {
        const f = formFor(el);
        const covered = items.some((x) => familyOf(x.kind) === familyOf(kind) && (!f || formFor(x._el) === f));
        if (!covered) add({ kind, visibility: "loaded", confidence: "medium", id: nodeIdFor(el) ?? ownFrameId ?? null, frame: ownFrameIndex ?? null, at_submit: false }, el);
      }
    }

    // 6. Cloudflare interstitial heuristic (title + concise challenge text, no prose article)
    if (!items.some((x) => x.kind === "cloudflare_interstitial")) {
      const title = clean(doc.title).toLowerCase();
      const hasInterstitialTitle = title === "just a moment..." || title === "attention required! | cloudflare";
      const CF_WORDS = /(checking your browser|checking if the site connection is secure|enable javascript and cookies to continue|ray id)/i;
      // `innerText` lays the page out: read it only for a page whose raw words could be an interstitial's
      const bodyText = (hasInterstitialTitle || /checking your browser/i.test(doc.body?.textContent || "")) && CF_WORDS.test(doc.body?.textContent || "") ? clean(doc.body?.innerText || "") : "";
      const hasCfWords = CF_WORDS.test(bodyText);
      if ((hasInterstitialTitle || /^checking your browser/i.test(bodyText)) && bodyText.length > 0 && bodyText.length <= 1200 && !doc.querySelector("article") && hasCfWords) {
        const anchor = doc.querySelector("form, main, h1, h2") ?? doc.body;
        add({ kind: "cloudflare_interstitial", visibility: "visible", confidence: "medium", id: nodeIdFor(anchor) ?? ownFrameId ?? null, frame: ownFrameIndex ?? null, at_submit: false }, anchor);
      }
    }

    // 7. Merge script entries when no widget/iframe already exists for that provider, and detect forms likely to raise at submit
    const submitForms = submitFormsOf(doc);
    for (const sc of scripts) {
      const fam = familyOf(sc.kind);
      const existing = items.filter((x) => familyOf(x.kind) === fam);
      if (existing.length > 0) {
        // upgrade bare `recaptcha` (e.g. from badge/hidden field) to `recaptcha_v3` when script has render=<key>
        if (sc.kind === "recaptcha_v3") {
          for (const x of existing) if (x.kind === "recaptcha" || (x.kind === "recaptcha_v2" && x.visibility === "loaded")) x.kind = "recaptcha_v3";
        }
        continue;
      }
      add({ kind: sc.kind, visibility: "loaded", confidence: sc.confidence, id: ownFrameId ?? null, frame: ownFrameIndex ?? null, at_submit: false }, sc._el);
    }

    // Tag loaded challenges inside or near a form with a submit button as `at_submit: true`
    const expanded = [];
    for (const item of items) {
      if (item.visibility !== "loaded") { expanded.push(item); continue; }
      const f = formFor(item._el);
      if (f && submitForms.includes(f)) {
        item.at_submit = true;
        item.id = nodeIdFor(f) ?? item.id;
        expanded.push(item);
        continue;
      }
      // Page-level loaded script/badge/invisible iframe: associate with nearby submit form(s) not already visibly covered
      if (!f && submitForms.length > 0) {
        const fam = familyOf(item.kind);
        const targetForms = submitForms.filter((sf) => !items.some((x) => x.visibility === "visible" && familyOf(x.kind) === fam && formFor(x._el) === sf));
        if (targetForms.length > 0) {
          // If the marker sits in the same parent container as one specific form, target that form only
          const sibling = item._el?.parentElement ? targetForms.find((sf) => sf.parentElement === item._el.parentElement) : null;
          const chosen = sibling ? [sibling] : targetForms.slice(0, 5);
          for (const sf of chosen) {
            expanded.push({ ...item, id: nodeIdFor(sf) ?? item.id, at_submit: true });
          }
          continue;
        }
      }
      expanded.push(item);
    }

    // 8. Generic low-confidence heuristic only when no specific provider matched in this document
    if (expanded.length === 0 && doc.body) {
      const anchor = genericChallenge(doc);
      if (anchor) expanded.push({ kind: "generic", visibility: "visible", confidence: "low", id: nodeIdFor(anchor) ?? ownFrameId ?? null, frame: ownFrameIndex ?? null, at_submit: false, _el: anchor });
    }

    // Deduplicate identical (kind, visibility, id, frame, at_submit), keeping highest confidence
    const dedup = new Map();
    for (const c of expanded) {
      const key = `${c.kind}|${c.visibility}|${c.id ?? ""}|${c.frame ?? ""}|${c.at_submit}`;
      const prev = dedup.get(key);
      if (!prev || confRank[c.confidence] > confRank[prev.confidence]) dedup.set(key, c);
    }
    return [...dedup.values()].map(({ _el, ...rest }) => {
      const cleanOut = { kind: rest.kind, visibility: rest.visibility, confidence: rest.confidence };
      if (rest.id !== null && rest.id !== undefined) cleanOut.id = rest.id;
      if (rest.frame !== null && rest.frame !== undefined) cleanOut.frame = rest.frame;
      if (rest.at_submit) cleanOut.at_submit = true;
      return cleanOut;
    });
  }

  function detectChallenges() {
    const all = allFrames();
    const frameMap = new Map();
    all.forEach((el, i) => { if (i < MAX_FRAMES) frameMap.set(el, i + 1); });
    const out = detectDocChallenges(document, null, null, frameMap);
    // Also inspect entered same-origin frames (one level deep, never cross-origin or sandboxed)
    for (let i = 0; i < all.length && i < MAX_FRAMES; i++) {
      const el = all[i];
      const st = isHidden(el) ? null : frameState(el);
      const fid = ids.get(el);
      if (st?.doc && fid !== undefined) {
        for (const c of detectDocChallenges(st.doc, i + 1, fid, frameMap)) {
          if (out.length >= MAX_CHALLENGES) break;
          out.push(c);
        }
      }
    }
    return out.slice(0, MAX_CHALLENGES);
  }

  const hasEnterableFrame = () => [...document.querySelectorAll("iframe,frame")].some((el) => !isHidden(el) && frameState(el).doc);

  function textWithChallenges(cmd) {
    // Node ids are the last snapshot's. Without one, the page is first looked at as it is: only when that finds a challenge
    // (which needs its node's id) or the page has a same-origin frame (entered only by a snapshot) is a snapshot taken, and the
    // earlier state put back, so a read of a page with neither costs no outline.
    let challenges = detectChallenges();
    if (elements.size === 0 && (challenges.length > 0 || hasEnterableFrame())) {
      const saved = { elements, ids, treeCut, depthCut, framesEntered, frameCut };
      try {
        snapshot();
        challenges = detectChallenges();
      } finally {
        elements = saved.elements;
        ids = saved.ids;
        treeCut = saved.treeCut;
        depthCut = saved.depthCut;
        framesEntered = saved.framesEntered;
        frameCut = saved.frameCut;
      }
    }
    return {
      ...pageText(),
      title: document.title,
      url: location.href,
      links: cmd.links === true ? pageLinks(150) : [],
      challenges,
    };
  }

  globalThis.__deskhand = {
    fileTarget,
    run(cmd) {
      // Act only on the page the daemon checked: if the address moved since, refuse.
      if (typeof cmd.expect_url === "string" && cmd.expect_url !== location.href) return { err: "not_found" };
      switch (cmd.cmd) {
        case "snapshot": return { ok: snapshot() };
        case "form": return { ok: form() };
        case "frames": return { ok: frames() };
        case "text": return { ok: textWithChallenges(cmd) };
        case "click": return click(String(cmd.el));
        case "at": return elementAt(Number(cmd.x), Number(cmd.y));
        case "append": return append(String(cmd.el), String(cmd.text ?? ""));
        case "set": return set(String(cmd.el), String(cmd.value ?? ""));
        case "hover": return hover(String(cmd.el));
        case "focus": return focus(String(cmd.el));
        case "scroll": return scrollTo(String(cmd.el));
        case "type": return typeText(String(cmd.text ?? ""));
        case "key": return press(cmd.key ?? {}, cmd.text_key === true);
        case "key_probe": return keyProbe(cmd);
        case "file_mark": return fileMark(String(cmd.el), Number(cmd.count), cmd.token);
        case "file_done": return fileDone();
        case "cred_describe": return credDescribe(cmd.els);
        case "cred_fill": return credFill(cmd.entries);
        case "watch": return watch(cmd.on === true);
        default: return { err: "unsupported" };
      }
    },
  };
})();
