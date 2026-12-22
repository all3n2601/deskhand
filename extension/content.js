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
  // The real-key guard listens first of all, on `window` in the capture phase (the earliest any script injected after the page
  // can be); what it does is described with `armGuard` below.
  for (const t of ["keydown", "keypress", "beforeinput"]) window.addEventListener(t, guardKeys, true);
  function guardKeys(e) {
    const g = keyGuard;
    if (!g || g.expired || !e.isTrusted) return;
    // past its time it stands down (the person's keys go where they type) but is kept: whatever of the key it did not see
    // makes the next check say the key was unguarded
    if (performance.now() > g.until) { g.expired = true; return; }
    const target = (typeof e.composedPath === "function" ? e.composedPath()[0] : null) ?? e.target;
    const secret = target === g.el && secretLike(g.el);
    if (target === g.el && !secret) {
      // each step of the key is remembered apart: the key down, the key press, and the edit itself (beforeinput), which is
      // the one that says where the text goes
      if (e.type === "keydown") { g.down = e; g.edits = g.mode !== "delete" || somethingToDelete(g.el, e.key); }
      else if (e.type === "keypress") g.press = e;
      else g.input = true;
      return;
    }
    e.preventDefault();
    e.stopImmediatePropagation();
    g.held = true;
    g.why = secret ? "refused" : "moved";
  }
  // whether Backspace or Delete has anything to delete in this field where its caret is now (else no edit, and no
  // beforeinput, is to be expected of it); a field with no caret to read is taken to have something
  function somethingToDelete(el, key) {
    try {
      const s = el.selectionStart, e = el.selectionEnd;
      if (typeof s === "number" && typeof e === "number") return s !== e || (key === "Delete" ? e < el.value.length : s > 0);
    } catch { /* a type with no caret */ }
    return true;
  }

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
  // a card number by its words, or by the names pages give it with no label at all: cardnumber, card_number, card-num, ccnum
  // (cardnumbers, ccnum1, mycardnumber too; never a word that only ends in "card", like discard)
  const CARD_NUMBER = String.raw`(?<![a-z])(my|your|credit|debit|bank)?card ?(numbers?|nums?|no)(?![a-z])|(?<![a-z])cc ?(numbers?|nums?)(?![a-z])`;
  const SECRET_AUTOCOMPLETE = /(^|\s)(one-time-code|current-password|new-password|cc-[a-z-]+)(\s|$)/;
  // a field the person typed into through `browser_request_credentials`: while it holds anything, it is a secret like a password
  // (never read, listed, sent in an event, or written over), whatever kind of field it is. Not only while it holds exactly what was
  // typed: a page that trims, lowercases, groups or masks the value has not made it any less theirs.
  const typed = new WeakSet();
  const holdsTyped = (el) => typed.has(el) && el.value !== "";
  const isSecret = (el) => holdsTyped(el) || (el.tagName === "INPUT" && (el.getAttribute("type") || "").toLowerCase() === "password")
    || ((el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.tagName === "SELECT") && SECRET_AUTOCOMPLETE.test((el.getAttribute("autocomplete") || "").toLowerCase()))
    || cardExpiry(el);
  // A card's expiry is a card detail like its number, whatever markup it comes in: a month or date input, a select, or a text
  // box with a mask (MM/YY). It is one when its own words say so (expiry, expiration, valid thru, cc-exp, MM/YY, and the common
  // words for it in a few other languages), or when it sits near a card number or security code and its words or type are a
  // month and a year (a month input, MM, YY, YYYY, month, year). "Near" is the same form; with no form, any of the few
  // elements around it that also holds a card field. A date of birth or a start date in an ordinary form is not; a lone
  // "Start date" next to a card is not. Any field whose words say expiry is refused, card or not: a passport's or a licence's
  // expiry date cannot be told apart from a card's safely ("Visa" names both a card and a travel document), so it fails safe.
  const EXPIRY_WORDS = /\bexp(iry|iration|ires)?\b|\bvalid (thru|through|until)\b|\bgood thru\b|\bcc ?exp|\bmm ?\/ ?yy\b|vencimiento|caducidad|ablauf|g(ü|ue)ltig bis|scadenza|validade|validit[ée]|有効期限|유효기간|有效期/i;
  const MONTH_YEAR_WORDS = /\b(mm|yy|yyyy|aaaa|jjjj|month|year|mo|yr|mes|año|ano|monat|jahr|mois|année|annee|mese|anno|mês)\b|月|年|월|년/i;
  // the words for a card in other languages as whole words (a German compound for a card too: Kreditkarte, Kartennummer),
  // never inside another word (Landkarte, descartar) nor in "à la carte"
  const CARD_WORDS = new RegExp(String.raw`${CARD_NUMBER}|credit card|debit card|cvv|cvc|\bcsc\b|security code|(?<![a-zà-ÿ])(tarjetas?|cartas?|cart(ão|ao|ões|oes)|(?<!(à|a) la )cartes?|(kredit|bank|geld|debit|ec ?)?karten?(nummer)?)(?![a-zà-ÿ])|カード|카드`, "i");
  const CARD_AUTOCOMPLETE = /(^|\s)cc-(number|csc)(\s|$)/;
  const FIELD_TAGS = new Set(["INPUT", "TEXTAREA", "SELECT"]);
  const inputType = (el) => (el.tagName === "INPUT" ? (el.getAttribute("type") || "text").toLowerCase() : "");
  const isCardField = (f) => CARD_AUTOCOMPLETE.test((f.getAttribute("autocomplete") || "").toLowerCase()) || CARD_WORDS.test(labelWords(f));
  // Whether a card number or security code is near a field: in its form; with no form, in the fieldset or group around it,
  // or in any of the few elements around it, up to the page's body. The card fields of a form or of a document (or shadow
  // root) are found once, in one pass over its controls, and kept for the rest of one command's synchronous work
  // (`cardMemo`: a snapshot or a form list judges every field, and on a big page a pass per field and ancestor was slow).
  // Each ancestor is then asked only whether it contains one of those few fields. Nothing is capped, so no card field is
  // missed however many controls come before it.
  let cardMemo = null; // Map: form, document or shadow root -> its card fields
  function cardFields(scope, controls) {
    const known = cardMemo?.get(scope);
    if (known) return known;
    const found = [];
    for (const f of controls()) if (FIELD_TAGS.has(f.tagName) && isCardField(f)) found.push(f);
    cardMemo?.set(scope, found);
    return found;
  }
  const NEAR_DEPTH = 6;
  function nearCard(el) {
    if (el.form) return cardFields(el.form, () => el.form.elements).some((c) => c !== el);
    const root = el.getRootNode?.() ?? el.ownerDocument;
    const cards = cardFields(root, () => (typeof root.querySelectorAll === "function" ? root.querySelectorAll("input, select, textarea") : []));
    if (cards.length === 0) return false;
    const near = (p) => cards.some((c) => c !== el && p.contains(c));
    const group = el.closest?.("fieldset, [role=form], [role=group]");
    if (group && near(group)) return true;
    let p = el.parentElement;
    for (let d = 0; p && d < NEAR_DEPTH && p !== el.ownerDocument.documentElement; d++, p = p.parentElement) {
      if (near(p)) return true;
    }
    return false;
  }
  function cardExpiry(el) {
    if (!FIELD_TAGS.has(el.tagName)) return false;
    const type = inputType(el);
    if (["checkbox", "radio", "button", "submit", "reset", "image", "file", "hidden"].includes(type)) return false;
    const words = labelWords(el);
    if (EXPIRY_WORDS.test(words)) return true;
    if (type !== "month" && !MONTH_YEAR_WORDS.test(words)) return false;
    return nearCard(el);
  }
  // disabled by itself or by a disabled fieldset around it (`el.disabled` is false for a control inside one), or read-only
  const locked = (el) => el.readOnly === true || (typeof el.matches === "function" && el.matches(":disabled"));
  const isEditable = (el) => el.isContentEditable && el.getAttribute("contenteditable") !== null;

  // What markup does not always say: a field that shows dots (CSS masking) or whose label, name, id, placeholder, title or
  // description speaks of a password, a code or a card. Judged on everything a person or a password manager would read, never
  // on a rich editor's own words. Used before anything is written; a miss here is still caught by `isSecret` for the
  // markup that says so, and by the daemon's own label check for what it lists.
  const SECRET_WORDS = new RegExp(String.raw`password|passcode|passphrase|one ?time|verification code|security code|auth(entication)? code|sms code|recovery code|backup code|2fa|mfa|two ?factor|${CARD_NUMBER}|credit card|cvv|cvc|social security|ssn|secret|\b(pin|otp)\b`, "i");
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

  function nameOf(el) {
    const label = el.getAttribute("aria-label");
    if (clean(label)) return cut(clean(label));
    const by = el.getAttribute("aria-labelledby");
    if (by) {
      const t = by.split(/\s+/).map((id) => el.ownerDocument.getElementById(id)?.textContent ?? "").join(" ");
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
    if (isSecret(el)) return undefined; // secrets never leave the page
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
    // the page's frames, and the frames inside the ones that were entered (listed, never entered)
    const all = [...document.querySelectorAll("iframe,frame")];
    for (const el of [...all]) {
      const doc = frameState(el).doc;
      if (doc && ids.get(el) !== undefined) all.push(...doc.querySelectorAll("iframe,frame"));
    }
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
      } else {
        f.supported = false;
        f.reason = st.reason;
        try {
          const u = new URL(el.src, location.href);
          if (u.protocol === "http:" || u.protocol === "https:") { f.origin = u.origin; f.path = u.pathname; }
        } catch (_) { /* no address */ }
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

  // A date, time, month or week input takes its ISO value (what `.value` holds whatever the person's locale shows): 2024-01-15,
  // 09:30, 2024-01-15T09:30, 2024-01, 2024-W03; "" clears it. A value the browser would not hold (2024-02-30, 9:30) is refused,
  // not written. It is set the way the browser's own picker does (the value, then input and change), and read back. A text field
  // with a date mask (MM/DD/YYYY) is not one of these: it takes typed keys (`type`, real keys with the debugger switch on).
  // A Map, not an object: a type attribute of "constructor" or "__proto__" is not a date form.
  const DATE_FORMS = new Map([
    ["date", /^\d{4}-\d{2}-\d{2}$/],
    ["time", /^\d{2}:\d{2}(:\d{2}(\.\d{1,3})?)?$/],
    ["datetime-local", /^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(:\d{2}(\.\d{1,3})?)?$/],
    ["month", /^\d{4}-\d{2}$/],
    ["week", /^\d{4}-W\d{2}$/],
  ]);
  const dateForm = (type) => DATE_FORMS.get(type) ?? null;
  // What a write tells the daemon when the field became a secret while it was written (the page turned it into a password
  // field from its input handler, or a moment later): no value, before or after.
  const turnedSecret = (kind) => ({ ok: { verified: false, secret: true, kind } });
  async function setDate(el, type, raw) {
    const want = raw.trim();
    if (want !== "" && !dateForm(type).test(want)) return { err: "invalid_input" };
    // what the browser makes of it: the same value in its normal form (09:30:00 -> 09:30:00, a space -> T), or "" if it is no such day
    const scratch = el.ownerDocument.createElement("input");
    scratch.type = type;
    scratch.value = want;
    const norm = scratch.value;
    if (want !== "" && norm === "") return { err: "invalid_input" };
    if (secretLike(el)) return { err: "unsupported" }; // judged again right before the write
    const before = el.value;
    writeValue(el, norm);
    el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    if (secretLike(el)) return turnedSecret(type);
    el.dispatchEvent(new Event("change", { bubbles: true }));
    if (secretLike(el)) return turnedSecret(type);
    const now = el.value;
    await sleep(SETTLE_MS);
    // the page may have made it a password field (or a card detail) since: then nothing it holds is told
    if (secretLike(el) || inputType(el) !== type) return turnedSecret(type);
    const after = el.value;
    return { ok: { before, after, verified: now === norm && after === norm, kind: type } };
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
    if (tag === "INPUT" && dateForm(type)) return setDate(el, type, want);
    const field = tag === "TEXTAREA" || (tag === "INPUT" && TEXT_TYPES.includes(type));
    if (!field && !isEditable(el)) return { err: "unsupported" };
    const read = () => (field ? el.value : el.textContent ?? "");
    const before = read();
    if (field) writeValue(el, want); else el.textContent = want;
    el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertReplacementText", data: want }));
    if (secretLike(el)) return turnedSecret(field ? "text" : "rich text");
    el.dispatchEvent(new Event("change", { bubbles: true }));
    const now = read();
    await sleep(SETTLE_MS);
    if (secretLike(el)) return turnedSecret(field ? "text" : "rich text"); // it became a secret since: never read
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
  // Whether focus is somewhere the page agent cannot see into: inside a closed shadow root (a component that hides its own
  // password field, say). The browser's API for extensions says so where it exists; elsewhere, an element that cannot take
  // focus itself (not a control, no tabindex, not editable) that is still the active element must be hosting it inside.
  // Such focus is judged unknown, and so a secret: no typing, no deleting, no Enter, no caret keys are sent to it.
  const NATIVE_FOCUS = new Set(["INPUT", "SELECT", "TEXTAREA", "BUTTON", "A", "AREA", "IFRAME", "FRAME", "OBJECT", "EMBED", "SUMMARY", "AUDIO", "VIDEO", "DETAILS"]);
  function closedRootOf(el) {
    try {
      const r = api?.dom?.openOrClosedShadowRoot ? api.dom.openOrClosedShadowRoot(el) : typeof el.openOrClosedShadowRoot === "function" ? el.openOrClosedShadowRoot() : undefined;
      return r === undefined ? undefined : r && r !== el.shadowRoot ? r : null; // undefined: this browser cannot tell
    } catch { return undefined; }
  }
  function opaqueFocus(el) {
    if (!el || el === document.body || el === document.documentElement || el.shadowRoot) return false; // an open root is followed by leafOf
    const closed = closedRootOf(el);
    if (closed) return closed.activeElement !== null; // focus is inside it (the host itself focused is judged as itself)
    if (closed === null) return false; // the browser says there is no closed root here
    return !NATIVE_FOCUS.has(el.tagName) && !el.hasAttribute("tabindex") && !isEditable(el);
  }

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
  // A control whose value the arrow keys (and Home, End, Page Up and Down) change, rather than move a caret in: a select, a
  // number, range, date or time input, a radio button (an arrow checks the next one), a color input, and a widget the page
  // marks as a slider, spin button or radio. Its kind, or "" for anything else.
  const VALUE_TYPES = new Set(["number", "range", "date", "time", "datetime-local", "month", "week", "radio", "color"]);
  const VALUE_ROLES = new Set(["slider", "spinbutton", "radio", "radiogroup"]);
  function valueControl(el) {
    if (el.tagName === "SELECT") return "select";
    const t = inputType(el);
    if (VALUE_TYPES.has(t)) return t;
    const role = (el.getAttribute("role") || "").split(" ")[0];
    return VALUE_ROLES.has(role) ? role : "";
  }

  // The guard for real keys. A key sent through the debugger goes to whatever has focus when it arrives, and the page can move
  // focus between the page agent's check and the key (CDP has no "only if focus is still here"). While armed, a trusted key
  // event (or a trusted text insertion) aimed at anything but the element that was judged, or at that element once it has
  // become a secret (a page that turns it into a password field from its own keydown handler), is cancelled before the page's
  // own handlers in the bubbling phase see it, and the guard remembers it held one back. It also remembers whether the key
  // reached it at all: a page's own capture listener on `window`, registered before the page agent was injected, can
  // stop the key's events before the guard sees them, and then where the key went cannot be told. The next check says so
  // (`unguarded`) and typing stops there: at most that one key of the agent's own text is exposed, never anything of the
  // person's. Armed for one key at a time, for at most two seconds. The listeners are put on `window` in the capture phase
  // as the first thing this script does (see the top of the file).
  //
  // Seeing the key down is not enough: a page listener can let the key down through and stop only the key press and the
  // edit (beforeinput), and move focus from its key down handler, so the text goes elsewhere unseen. So a key counts as
  // seen only when the guard saw its edit aimed at its element (beforeinput), or saw its key down and the page cancelled
  // it there or at the key press (then nothing is typed anywhere: an input mask that builds its value from key presses
  // does this). Anything else is `unguarded`, and typing stops: a key with nothing to edit that leaves no beforeinput (a
  // full field, say) is reported so too (fails safe). A Backspace or Delete with nothing to delete where the caret was is
  // seen by its key down alone, while focus is still on its element. A guard that runs out of time (a page listener that
  // stalls the key past it) stops guarding and is judged on what it saw, so it is unguarded too.
  let keyGuard = null; // { id, check, el, mode, until, held, why, down, press, input, edits, expired }
  let guardSeq = 0;
  const GUARD_MS = 2000;
  // mode: "insert" (a key that types a character) or "delete" (Backspace, Delete)
  // `check` is the number of the real check that armed it, when one did (a stand-down can name a guard by it)
  function armGuard(el, mode, check) { keyGuard = { id: ++guardSeq, check, el, mode, until: performance.now() + GUARD_MS, held: false, why: "", down: null, press: null, input: false, edits: true, expired: false }; return keyGuard.id; }
  // whether the guard was armed for a key that it cannot say went to its element (see above)
  function unguardedKey(g) {
    if (!g || g.held === true || g.input === true) return false;
    if (!g.down) return true; // nothing of the key reached it
    if (g.down.defaultPrevented || g.press?.defaultPrevented) return false; // the page took the key itself: nothing was typed anywhere
    if (g.mode === "delete" && !g.edits && activeLeaf() === g.el) return false; // nothing to delete, and focus never left
    return true;
  }
  // what a guard has to say about its key, once: held back (and why), unguarded, or nothing
  const verdictOf = (g) => (g?.held === true ? { held: true, why: g.why || "moved" } : unguardedKey(g) ? { unguarded: true } : null);
  const describeFocus = (el) => `${roleOf(el) ?? el.tagName.toLowerCase()} ${secretLike(el) ? "" : nameOf(el)}`.trim();
  const WIDGET_ROLES = ["button", "link", "menuitem", "menuitemcheckbox", "menuitemradio", "tab", "option", "switch", "checkbox", "radio", "treeitem", "gridcell", "row"];
  const defaultButton = (form) => {
    for (const c of form.elements) {
      if ((c.tagName === "BUTTON" && c.type === "submit") || (c.tagName === "INPUT" && ["submit", "image"].includes(c.type))) return c;
    }
    return null;
  };
  const NOT_TEXT_INPUTS = new Set(["checkbox", "radio", "button", "submit", "reset", "image", "file", "hidden", "range", "color"]);
  function keyProbe(cmd) {
    const el = activeLeaf();
    const none = !el || el === document.body || el === document.documentElement;
    if (cmd.moved === true) {
      // the key has been sent: stand the guard down, and say whether it held the key back (focus moved before it arrived), or
      // never saw it (a page listener stopped it first: where it went cannot be told)
      const g = keyGuard;
      keyGuard = null;
      const v = verdictOf(g);
      return { ok: { moved: !none && el !== marked, target: none ? "" : describeFocus(el), ...(v ?? {}) } };
    }
    if (cmd.mark === true) marked = el;
    if (none) return { ok: { target: "", secret: false, submit: "", focused: false, kind: "none", field_name: "", control: "" } };
    if (opaqueFocus(el)) return { ok: { target: roleOf(el) ?? el.tagName.toLowerCase(), secret: true, submit: "", focused: true, kind: "opaque", field_name: "", editable: false, select: false, control: "" } };
    // a key that deletes goes only to the element judged now: anything else that has focus when it arrives does not get it
    const guard = cmd.guard === true ? armGuard(el, "delete") : undefined;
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
    // for the keys that move the caret: whether focus is where text is edited, whether it is a native select (where Up and Down
    // change the choice), and where the caret is now (never in a secret: its length is not told either)
    // and whether it is a one-line text box, where a real Up or Down can pick a browser autofill or password-manager suggestion
    // and do nothing else
    const editable = textEntry(el);
    const singleLine = el.tagName === "INPUT" && !NOT_TEXT_INPUTS.has(inputType);
    const out = { target: describeFocus(el), secret, submit: cut(submit), focused: true, kind, field_name: secret ? "" : cut(nameOf(el) || clean(el.getAttribute("placeholder"))), editable, select: el.tagName === "SELECT", control: valueControl(el), single_line: singleLine, ...(guard ? { guard } : {}) };
    if (editable && !secret && !isEditable(el)) {
      try { if (el.selectionStart !== null) out.caret = [el.selectionStart, el.selectionEnd]; } catch { /* a type with no caret */ }
    }
    return { ok: out };
  }

  // Text typed where the caret is, in the control that has focus: it goes in at the caret (replacing a selection), the
  // page is told as an edit (beforeinput then input on a text field; the browser's own edit events on a rich editor),
  // and what the field holds afterwards is read back. Never a password, a one-time code, a card detail or a field the
  // page marks read-only; a line break is only typed into a multi-line field, since in a single-line one it would have
  // to submit the form. Synthetic: `isTrusted` is false.
  const squash = (t) => t.replace(/\s+/g, "");

  // The focused control text may be typed into, or why not. Shared by the synthetic insert and the real keys, so both refuse
  // exactly the same fields.
  const typeLocked = (el) => locked(el) || el.getAttribute("aria-readonly") === "true" || el.getAttribute("aria-disabled") === "true";
  function typeTarget(raw) {
    const el = activeLeaf();
    if (!el || el === document.body || el === document.documentElement) return { err: "not_found" }; // nothing has focus
    if (opaqueFocus(el)) return { err: "unsupported" }; // focus is inside a closed shadow root: what it is cannot be told
    if (secretLike(el)) return { err: "unsupported" };
    if (typeLocked(el)) return { err: "unsupported" };
    const tag = el.tagName;
    const type = (el.getAttribute("type") || "").toLowerCase();
    const field = tag === "TEXTAREA" || (tag === "INPUT" && TEXT_TYPES.includes(type));
    if (!field && !isEditable(el)) return { err: "unsupported" };
    const text = raw.replace(/\r\n?/g, "\n");
    if (tag === "INPUT" && text.includes("\n")) return { err: "invalid_input" };
    if (!field && text.includes("\n") && el.getAttribute("aria-multiline") === "false") return { err: "invalid_input" };
    return { el, field, text, tag };
  }

  async function typeText(raw) {
    const t = typeTarget(raw);
    if (t.err) return t;
    const { el, field, text, tag } = t;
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

  // ---- real typing (the debugger switch) -------------------------------------
  // The extension types the text as a person's keys through the debugger; the page agent only says which field they may go to
  // and reads it back. `real_probe` judges the focused control exactly as `type` does (a secret, a read-only field, a control
  // that is not for text are refused) and marks it; before every key `real_check` says whether focus is still on that field
  // and it is still not a secret, so a page that moves focus mid-way (to a password field) gets nothing more. `real_read`
  // reads the marked field afterwards. A rich editor is not typed into this way (`real` false): its edits already go through
  // the browser's own edit commands.
  let typeMark = null; // { el, token, before, want }
  // A field that looks like it is driven by an input mask: it asks for digits (inputmode numeric, decimal or tel, or a tel
  // field), or shows a pattern (a placeholder like MM/DD/YYYY, __/__, ###-####, or a `pattern` attribute, or a mask library's
  // data attribute). Only such a field is typed with real keys before a synthetic insert has been tried: a field that merely
  // listens for keys (most search boxes do) gets the synthetic insert first.
  const MASK_PLACEHOLDER = /[_#]|\b(mm|dd|yy|yyyy|hh)\b|\d[\s/.\-]\d/i;
  const maskLike = (el) => ["numeric", "decimal", "tel"].includes((el.getAttribute("inputmode") || "").toLowerCase()) || inputType(el) === "tel"
    || MASK_PLACEHOLDER.test(el.getAttribute("placeholder") || "") || el.hasAttribute("pattern")
    || [...el.attributes].some((a) => /^data-(input)?mask/i.test(a.name));
  function markField(t, token) {
    const el = t.el;
    const before = el.value;
    let s = before.length, e = before.length;
    try { if (el.selectionStart !== null) { s = el.selectionStart; e = el.selectionEnd; } } catch { /* no caret in this type */ }
    typeMark = { el, token, before, want: before.slice(0, s) + t.text + before.slice(e), text: t.text };
  }
  // `bind`: the token of the probe that judged the field (type_probe). Typing goes only to that same element, still focused:
  // if focus is elsewhere now, or the page replaced the field, nothing is typed (`conflict`). The field is judged again, and
  // what it holds now is what the read-back is compared with.
  function realProbe(cmd) {
    const bind = typeof cmd.bind === "string" ? cmd.bind : null;
    const prev = typeMark;
    typeMark = null;
    keyGuard = null;
    if (bind !== null && (!prev || prev.token !== bind || !prev.el.isConnected || activeLeaf() !== prev.el)) return { err: "conflict" };
    const t = typeTarget(String(cmd.text ?? ""));
    if (t.err) return t;
    if (bind !== null && t.el !== prev.el) return { err: "conflict" };
    if (!t.field) return { ok: { real: false } };
    markField(t, bind ?? (typeof cmd.token === "string" ? cmd.token : null));
    return { ok: { real: true, masked: maskLike(t.el) } };
  }
  // the marked field, for the debugger to ask the page which listeners it has (only with the token of that probe)
  const typeElement = (token) => (typeMark && typeof token === "string" && typeMark.token === token && typeMark.el.isConnected ? typeMark.el : null);
  // Before each key: focus is still on the marked field, it is still not a secret, and the last key was not held back by the
  // guard. Then the guard is armed for this key.
  // A key the guard cannot say went to the field (a page listener stopped it first) stops typing too. Whatever the
  // guard says, it says once: it stands down here, and is armed again only for the next key.
  // `n` numbers the check, so a read-back after a check whose answer never reached the extension can tell whether it ran.
  function realCheck(cmd) {
    const m = typeMark;
    const g = keyGuard;
    keyGuard = null;
    const v = verdictOf(g);
    if (m) { m.checked = cmd.n; m.verdict = v; }
    if (!m || !m.el.isConnected) return { ok: { ...(v ?? {}), same: false, why: "gone" } }; // a held or unguarded key is still said
    if (v?.held) return { ok: { same: false, why: v.why, held: true } };
    if (v?.unguarded) return { ok: { same: false, why: "unguarded", unguarded: true } };
    if (activeLeaf() !== m.el) return { ok: { same: false, why: "moved" } };
    if (secretLike(m.el) || typeLocked(m.el)) return { ok: { same: false, why: "refused" } };
    // a check the extension gave up on (its read-back said it was lost) is not answered: the answer would go nowhere, and the
    // guard it armed would sit there for two seconds over the person's own keys
    if (m.abandoned !== undefined && cmd.n <= m.abandoned) return { ok: { same: false, why: "slow" } };
    const guard = armGuard(m.el, "insert", cmd.n);
    return { ok: { same: true, guard } };
  }
  // After the last key: the guard stands down, and the field is read, never a secret's. What it says of the guard depends on
  // what came last (`last`): a key (the guard speaks for it; the default), a check that passed with no key after it (the
  // guard it armed has nothing to say), or a check whose answer never came (`lost`, with its `n`: what that check found is
  // said here instead, or, if it never ran, what the guard found).
  function realRead(cmd) {
    const m = typeMark;
    const g = keyGuard;
    keyGuard = null;
    if (cmd.last === "lost" && m && typeof cmd.n === "number") m.abandoned = Math.max(m.abandoned ?? cmd.n, cmd.n); // a check that comes after this arms nothing
    const v = cmd.last === "check" ? null : cmd.last === "lost" && m && m.checked === cmd.n ? m.verdict : verdictOf(g);
    const h = v ?? {};
    if (!m || !m.el.isConnected) return { ok: { gone: true, ...h } };
    if (secretLike(m.el) || opaqueFocus(m.el)) return { ok: { secret: true, ...h } }; // it became a secret: never read
    return { ok: { before: m.before, after: m.el.value, want: m.want, ...h } };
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

  function fieldInfo(el, id, role) {
    const tag = el.tagName;
    const f = { id, name: nameOf(el), kind: "custom" };
    const native = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
    if (locked(el)) f.editable = false;
    if (!native && !isEditable(el)) { f.unsupported = "custom widget: use browser_click"; return f; }
    // a secret is judged before anything else is read from it: not its value, and not what the page says is wrong with it
    if (isSecret(el)) { f.kind = "password"; f.secret = true; f.unsupported = "secret: ask the person to enter it"; return f; }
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
          if (el.name) f.group = cutTo(clean(el.name), 80);
        }
        return f;
      }
      if (!TEXT_TYPES.includes(type) && !dateForm(type)) f.unsupported = `input type ${type}: not filled`;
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
    for (const [id, el] of elements) {
      const role = roleOf(el);
      if (!FIELD_ROLES.has(role)) continue;
      if (fields.length >= MAX_FIELDS || size > FORM_BUDGET) { truncated = true; break; }
      const f = fieldInfo(el, id, role);
      size += JSON.stringify(f).length;
      fields.push(f);
    }
    // the frames that were entered, by the id of their node: the fields below one are that frame's
    const entered = [];
    for (const [id, el] of elements) if (isFrame(el) && entered.length < MAX_FRAMES) entered.push(id);
    return { title: document.title, url: location.href, fields, truncated, frames: frameCount(), entered };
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

  globalThis.__deskhand = {
    fileTarget,
    typeElement,
    run(cmd) {
      // the card fields found while judging one field are kept for the rest of this command's synchronous work only: a
      // command that waits (a write that lets the page settle) judges again afresh after it
      cardMemo = new Map();
      try { return runCommand(cmd); } finally { cardMemo = null; }
    },
  };
  function runCommand(cmd) {
    // Act only on the page the daemon checked: if the address moved since, refuse.
    if (typeof cmd.expect_url === "string" && cmd.expect_url !== location.href) return { err: "not_found" };
    switch (cmd.cmd) {
      case "snapshot": return { ok: snapshot() };
      case "form": return { ok: form() };
      case "frames": return { ok: frames() };
      case "text": return { ok: { ...pageText(), title: document.title, url: location.href, links: cmd.links === true ? pageLinks(150) : [] } };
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
      // a key was refused or could not be sent: the guard stands down (only the one named, when one is: a stand-down that
      // waited behind a dialog does not take down a guard armed since)
      case "guard_off": {
        // naming a check (one whose answer never came) takes down the guard that check armed, if it has, and keeps it from arming
        // one if it arrives late
        if (typeof cmd.check === "number" && typeMark) typeMark.abandoned = Math.max(typeMark.abandoned ?? cmd.check, cmd.check);
        const named = cmd.guard !== undefined || cmd.check !== undefined;
        if (!named || (cmd.guard !== undefined && keyGuard?.id === cmd.guard) || (cmd.check !== undefined && keyGuard?.check === cmd.check)) keyGuard = null;
        return { ok: {} };
      }
      case "real_probe": return realProbe(cmd);
      case "real_check": return realCheck(cmd);
      case "real_read": return realRead(cmd);
      case "file_mark": return fileMark(String(cmd.el), Number(cmd.count), cmd.token);
      case "file_done": return fileDone();
      case "cred_describe": return credDescribe(cmd.els);
      case "cred_fill": return credFill(cmd.entries);
      case "watch": return watch(cmd.on === true);
      default: return { err: "unsupported" };
    }
  }
})();
