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

  // ---- open shadow roots ------------------------------------------------------------------------------------------------
  // The page as it is shown is the "composed" tree: what a host element shows is the content of its OPEN shadow root, and a
  // <slot> shows the nodes slotted into it (its own, as a fallback, when none are). So that is what is read and listed: a control in
  // an open root is a control like any other, with an id, and the secret guard judges it by the same rules (it is judged by what it
  // is and what its label says, never by where it lives). A CLOSED root cannot be read from a page script: where the browser says
  // there is one (a custom element, see `closedRootOf`) the snapshot says so with a node of its own, and the form list with a field
  // marked unsupported, and nothing inside is read, listed or written. An element's root's host, and whether a node is inside another
  // across roots:
  const hostOfRoot = (el) => { const r = el.getRootNode?.(); return r && r.host ? r.host : null; };
  const within = (p, c) => {
    for (let n = c; n; n = n.parentElement ?? (n.parentNode && n.parentNode.host) ?? null) if (n === p) return true;
    return false;
  };
  // the children of a node as the page shows them
  function kidsOf(el) {
    if (el.nodeType !== Node.ELEMENT_NODE) return el.childNodes;
    if (el.shadowRoot) return el.shadowRoot.childNodes;
    if (el.localName === "slot" && typeof el.assignedNodes === "function") {
      const shown = el.assignedNodes({ flatten: true });
      if (shown.length > 0) return shown;
    }
    return el.childNodes;
  }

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
  // The inputs of a document or shadow root and of every open shadow root below it (a card number is often one component and its
  // expiry another).
  const deepControls = (root) => {
    const out = [];
    for (const r of openRoots(root)) out.push(...r.querySelectorAll("input, select, textarea"));
    return out;
  };
  // Whether a card number or security code is near `el`: asked where it sits and, when that is inside an open shadow root, again
  // from the host it is in, and so on up to the document (a card form made of one component per field has each field alone in its
  // own root). A card field inside a host is judged by the step before, so each step only asks about what lies beside it.
  function nearCard(el) {
    for (let cur = el, hop = 0; cur && hop < 8; cur = hostOfRoot(cur), hop++) if (nearCardAround(cur)) return true;
    return false;
  }
  function nearCardAround(el) {
    if (el.form) return cardFields(el.form, () => el.form.elements).some((c) => c !== el);
    const root = el.getRootNode?.() ?? el.ownerDocument;
    const cards = cardFields(root, () => (typeof root.querySelectorAll === "function" ? deepControls(root) : []));
    if (cards.length === 0) return false;
    const near = (p) => cards.some((c) => c !== el && !within(el, c) && within(p, c));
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
  // The labels of every control of a document or shadow root, found once per command (`labelMemo`, kept for as long as
  // `cardMemo` is): the first read of `el.labels` makes the browser walk the whole document for the labels aimed at that
  // control, so reading it for each field of a big page was a pass over the page per field. A label names the control it
  // points at (`label.control`), which is the same set `el.labels` holds, in the same order. Outside a command there is no
  // memo and `labelsOf` reads `el.labels` as before.
  let labelMemo = null; // Map: document or shadow root -> Map: control -> its label elements
  function labelsOf(el) {
    const root = el.getRootNode?.() ?? el.ownerDocument;
    if (!labelMemo || typeof root.querySelectorAll !== "function") return [...el.labels];
    let byControl = labelMemo.get(root);
    if (!byControl) {
      byControl = new Map();
      for (const l of root.querySelectorAll("label")) {
        const c = l.control;
        if (!c) continue;
        const known = byControl.get(c);
        if (known) known.push(l); else byControl.set(c, [l]);
      }
      labelMemo.set(root, byControl);
    }
    return byControl.get(el) ?? [];
  }
  const labelWords = (el) => {
    const root = el.getRootNode?.() ?? document;
    const parts = ["aria-label", "placeholder", "title", "name", "id", "autocomplete"].map((a) => el.getAttribute(a));
    for (const attr of ["aria-labelledby", "aria-describedby"]) {
      for (const i of (el.getAttribute(attr) || "").split(/\s+/)) if (i) parts.push((root.getElementById?.(i) ?? el.ownerDocument.getElementById(i))?.textContent);
    }
    if (el.labels) for (const l of labelsOf(el)) parts.push(l.textContent);
    else {
      // a div or button has no `labels`: a <label for=id> and a <label> around it name it all the same
      if (el.id) for (const l of root.querySelectorAll?.("label[for]") ?? []) if (l.getAttribute("for") === el.id) parts.push(l.textContent);
      parts.push(el.closest?.("label")?.textContent);
    }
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
    for (const c of kidsOf(el)) out += visibleText(c);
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
      const root = el.getRootNode?.() ?? el.ownerDocument; // an id names an element of the same tree: a shadow root has its own
      const t = by.split(/\s+/).map((id) => { const r = root.getElementById?.(id) ?? el.ownerDocument.getElementById(id); return r ? refText(r) : ""; }).join(" ");
      if (clean(t)) return cut(clean(t));
    }
    const labels = el.labels ? labelsOf(el) : [];
    if (labels.length) {
      const t = labels.map(refText).join(" ");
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
  // (the open shadow roots the last snapshot went into are in `shadowsSeen`: no walk of the page to find them again)
  const framesOfPage = () => [document, ...shadowsSeen].flatMap((r) => [...r.querySelectorAll("iframe,frame")]);
  const frameCount = () => framesOfPage().filter((f) => ids.get(f) === undefined).length;

  // ---- frames of another origin (R6.2) ------------------------------------------------------------------------------
  // This script cannot enter a frame of another origin: the browser gives it no document for one. It only says which frames are
  // worth the extension's trying (`xi`: where each sits among the page's frames, as `window[i]`), and the extension injects its
  // own copy of this script into the frame itself, if the daemon's site policy allows that frame's address. A candidate is a frame
  // of the page's own document (never one inside another frame, and never when this script is itself in a frame), not sandboxed
  // (a sandbox is the page saying "keep out"), not hidden, not a CAPTCHA or bot-wall provider (those are named and left alone), of
  // another origin than the page's, and loaded. What is read from a frame comes back marked by the daemon as a third party's.
  const MAX_XFRAMES = 20;
  const topFrames = () => openRoots(document).flatMap((r) => [...r.querySelectorAll("iframe,frame")]);
  // where the frame element's window sits among the document's frames (`window[i]`), or -1: the frame itself finds its own place
  // the same way (background.js, `probeFrame`), which is how the extension tells which frame is which
  function frameIndex(el) {
    try {
      const w = el.contentWindow;
      if (!w) return -1;
      for (let i = 0; i < window.length; i++) if (window[i] === w) return i;
    } catch (_) { /* no window to look up */ }
    return -1;
  }
  function crossOrigin(el) {
    if (window !== window.top || el.ownerDocument !== document || !isFrame(el)) return false;
    if (el.hasAttribute("sandbox") || isHiddenDeep(el) || classifyFrameUrl(el, document)) return false;
    return /^another origin/.test(frameState(el).reason ?? "");
  }
  // the places (see `frameIndex`) of the candidate frames, in the order of the page, at most MAX_XFRAMES
  function xframeIndexes() {
    if (window !== window.top) return [];
    const out = [];
    for (const el of topFrames()) {
      if (out.length >= MAX_XFRAMES) break;
      if (!crossOrigin(el)) continue;
      const i = frameIndex(el);
      if (i >= 0 && !out.includes(i)) out.push(i);
    }
    return out;
  }

  // Build nodes; a node remembers its element in `el` until ids are assigned.
  // A closed root is looked for on custom elements only (a name with a hyphen, which is what web components are): asking the browser
  // about every element of a big page would be slow, so a closed root on a plain div or span is not detected. Where the browser has
  // no way to say (`closedRootOf` undefined), nothing is claimed either way.
  const CLOSED_ROOT = "closed shadow root: its contents are not inspected";
  let closedHosts = new Set(); // the elements the last snapshot found to hold a closed root
  let shadowsSeen = []; // the open shadow roots the last snapshot went into
  const closedHost = (el) => el.localName.includes("-") && !el.shadowRoot && !!closedRootOf(el);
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
    if (dropMarked.has(el)) { budget.left--; return [{ role: "AXMenuItem", title: dropLabel(el), children: [], el }]; } // an option of a dropdown browser_select_option opened
    const role = roleOf(el);
    if (role && LEAF_ROLES.has(role)) {
      budget.left--;
      return [{ role, title: nameOf(el), value: valueOf(el, role), children: [], el }];
    }
    const kids = [];
    if (el.shadowRoot) shadowsSeen.push(el.shadowRoot);
    for (const c of kidsOf(el)) kids.push(...build(c, depth + 1, budget));
    // a custom element whose shadow root is closed: what is inside cannot be read, and the outline says so where it is
    if (closedHost(el)) {
      budget.left--;
      closedHosts.add(el);
      if (!role) return [...kids, { role: "AXGroup", title: CLOSED_ROOT, children: [], el }];
      kids.push({ role: "AXGroup", title: CLOSED_ROOT, children: [] });
    }
    if (!role) return kids; // a plain wrapper: show what is inside, not the wrapper
    budget.left--;
    const title = nameOf(el);
    return [{ role, title, anchor: anchorOf(el, title), value: valueOf(el, role), children: kids, el }];
  }

  // The name a container was given on purpose: aria-label, aria-labelledby or title, and nothing else. `nameOf` names an element
  // that has a `role` attribute by everything inside it, so the title of a `<div role="dialog">` with no label changes with
  // every word in it; the daemon finds an element again after the page changed by what is above it (role and name), and a
  // name that changes with the page cannot say whether the container is the same one. Sent (as `anchor`, never shown) only
  // where it differs from the title, possibly as ""; a container whose title is its own name needs nothing.
  function anchorOf(el, title) {
    let own = clean(el.getAttribute("aria-label"));
    if (!own) {
      const by = el.getAttribute("aria-labelledby");
      if (by) own = clean(by.split(/\s+/).map((id) => { const r = el.ownerDocument.getElementById(id); return r ? refText(r) : ""; }).join(" "));
    }
    if (!own) own = clean(el.getAttribute("title"));
    own = cut(own);
    return own === title ? undefined : own;
  }

  let elements = new Map(); // id -> element, from the last snapshot
  let ids = new WeakMap(); //  element -> id

  function finalize(node, id) {
    if (node.el) { elements.set(id, node.el); ids.set(node.el, id); }
    const out = { id, role: node.role, children: node.children.map((c, i) => finalize(c, id === "" ? String(i) : `${id}.${i}`)) };
    if (node.title) out.title = node.title;
    if (node.anchor !== undefined) out.anchor = node.anchor;
    if (node.value !== undefined) out.value = node.value;
    return out;
  }

  let treeCut = false; // the last snapshot left elements out
  let lastKids = 0; // how many nodes the last snapshot's root has (the daemon numbers the frames of another origin after them)
  function snapshot() {
    // Messages to the browser are limited to 1 MiB: shrink the tree until it fits.
    let max = 2000, out;
    treeCut = false;
    depthCut = false;
    for (let i = 0; i < 5; i++) {
      elements = new Map(); ids = new WeakMap(); closedHosts = new Set(); shadowsSeen = [];
      framesEntered = 0; frameCut = false;
      const budget = { left: max };
      const kids = build(document.body ?? document.documentElement, 0, budget);
      const root = { role: "AXWebArea", title: document.title, value: location.href, children: kids };
      out = finalize(root, "");
      treeCut = budget.left <= 0 || max < 2000 || frameCut;
      if (budget.left <= 0) out.children.push({ id: String(out.children.length), role: "AXStaticText", value: "[page truncated: too many elements]", children: [] });
      // frames that were not entered (another origin, sandboxed, still loading) are said so after the rest, where no id moves
      const skipped = framesOfPage().filter((f) => ids.get(f) === undefined && !isHiddenDeep(f)).length;
      if (skipped > 0) out.children.push({ id: String(out.children.length), role: "AXStaticText", value: `[${skipped} frame${skipped === 1 ? "" : "s"} not entered: another origin, sandboxed or still loading. browser_frames says which and why]`, children: [] });
      lastKids = out.children.length;
      if (JSON.stringify(out).length < 900000) { const xi = xframeIndexes(); if (xi.length > 0) out.xi = xi; return out; }
      max = Math.floor(max / 2);
    }
    lastKids = out.children.length;
    const xi = xframeIndexes();
    if (xi.length > 0) out.xi = xi;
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
        // a frame the extension may be asked to enter (see `xframeIndexes`): where it sits, so the daemon can match it
        if (crossOrigin(el)) { const at = frameIndex(el); if (at >= 0) f.index = at; }
      }
      out.push(f);
    }
    return { frames: out, more, url: location.href, parentOrigin: location.origin, parentPath: location.pathname, kids: lastKids, xi: xframeIndexes() };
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
    for (const c of kidsOf(el)) s += wordsOf(c, depth + 1, state);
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
      for (const c of kidsOf(el)) walk(c, depth + 1);
      if (block) flush();
      if (closedHost(el)) { flush(); push(`[closed shadow root in <${el.localName}>: its words are not read]`); }
      if (own) mark = ""; // an element with no words of its own does not hand its mark to the next one
    };
    walk(document.body ?? document.documentElement, 0);
    flush();
    return { text: lines.join("\n"), truncated: state.truncated };
  }

  function pageLinks(max) {
    const out = [];
    for (const a of openRoots(document).flatMap((r) => [...r.querySelectorAll("a[href]")])) { // the page's own and those in open shadow roots
      if (out.length >= max) break;
      const href = a.href;
      if (!/^https?:/i.test(href)) continue;
      let hidden = false;
      for (let p = a; p && !hidden; p = parentOf(p)) hidden = skipped(p);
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
  // frame cannot be entered, and neither can a closed shadow root (the snapshot does not list what is inside one: a point there is
  // refused, not answered with the host's nearest link). A control inside an OPEN shadow root is listed, so it is answered. Nothing is
  // touched; the id then goes through the same gates as any press.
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
    if (hit.getRootNode() !== document && !hit.getRootNode().host) return { err: "unsupported" }; // inside a frame's document: not entered
    if (closedRootOf(hit)) return { err: "unsupported" }; // painted by a closed shadow root: what is inside cannot be told
    for (let el = hit; el; el = parentOf(el)) {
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
    // browser_select_option pinned the option it means to press: checked again now, in the same task as the click (see `pinGuard`)
    const stale = pinGuard(el);
    if (stale) return stale;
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
    if (dropField(el, f)) return f; // a dropdown the page built: browser_select_option chooses in it by label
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
    const scopes = new Map();
    for (const [id, el] of elements) {
      const role = roleOf(el);
      if (!FIELD_ROLES.has(role) && !((role === "AXButton" || role === "AXList") && dropKind(el) === "custom")) continue;
      if (fields.length >= MAX_FIELDS || size > FORM_BUDGET) { truncated = true; break; }
      const f = fieldInfo(el, id, role, scopes);
      size += JSON.stringify(f).length;
      fields.push(f);
    }
    // a closed shadow root may hold fields that cannot be listed or filled: said as a field of its own, marked unsupported
    for (const host of closedHosts) {
      const id = ids.get(host);
      if (id === undefined) continue;
      if (fields.length >= MAX_FIELDS) { truncated = true; break; }
      fields.push({ id, name: nameOf(host) || `<${host.localName}>`, kind: "custom", unsupported: "closed shadow root: its fields are not listed or filled" });
    }
    // the frames that were entered, by the id of their node: the fields below one are that frame's
    const entered = [];
    for (const [id, el] of elements) if (isFrame(el) && entered.length < MAX_FRAMES) entered.push(id);
    const challenges = detectChallenges();
    return { title: document.title, url: location.href, fields, truncated, frames: frameCount(), entered, challenges, kids: lastKids, xi: xframeIndexes() };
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
    const all = openRoots(document).flatMap((r) => [...r.querySelectorAll("iframe,frame")]);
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
  function openRoots(start) {
    const roots = [start];
    const doc = start.ownerDocument ?? start; // a document, or a shadow root of one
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

  const hasEnterableFrame = () => allFrames().some((el) => !isHidden(el) && frameState(el).doc);

  function textWithChallenges(cmd) {
    // Node ids are the last snapshot's. Without one, the page is first looked at as it is: only when that finds a challenge
    // (which needs its node's id) or the page has a same-origin frame (entered only by a snapshot) is a snapshot taken, and the
    // earlier state put back, so a read of a page with neither costs no outline.
    let challenges = detectChallenges();
    if (elements.size === 0 && (challenges.length > 0 || hasEnterableFrame())) {
      const saved = { elements, ids, treeCut, depthCut, framesEntered, frameCut, closedHosts, shadowsSeen };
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
        closedHosts = saved.closedHosts;
        shadowsSeen = saved.shadowsSeen;
      }
    }
    return {
      ...pageText(),
      title: document.title,
      url: location.href,
      xi: xframeIndexes(),
      links: cmd.links === true ? pageLinks(150) : [],
      challenges,
    };
  }

  // ---- custom dropdowns (browser_select_option on a widget the page built) ------------------------------------------
  // A combobox, a listbox, a button with a list of choices: not a <select>, so there is nothing to set. The daemon opens one with
  // the ordinary press (and, for a typeahead, types the label as ordinary typing), asks here which options the list shows, presses
  // the option it picked by its id, and asks here what the control shows afterwards. Nothing here presses, types or changes the page:
  // it only reads, and marks the options it listed so that the outline gives each an id (`AXMenuItem`, titled with its whole label)
  // that the press goes through every gate with.
  //
  // Only a widget that holds a value counts, never one that runs commands: a combobox, a listbox, a button with aria-haspopup=listbox,
  // react-select's markup, or a button in a form beside a plain list of words. A menu (role menu, aria-haspopup menu or true), a list
  // inside a nav, a menubar, a toolbar or a tab list, and a list whose items are links, buttons or menu items are not dropdowns, and
  // their items are never listed as options.
  //
  // A list counts if the control names it (aria-controls, aria-owns), if it sits in the control's own wrapper, or, for a list the page
  // puts elsewhere (a portal at the end of <body>), if it was not showing before and it says it holds options (role listbox, role
  // option, react-select's markup).
  //
  // Right before the press the daemon asks again by label (`pin`): the option is found anew in the list as it is then, and only if
  // exactly one option has that label is it pinned. The press of a pinned option is checked once more as it is made (`click`): the
  // element at the id must be the pinned one, still in the control's list, still saying the same words and not disabled; anything else
  // is refused (`conflict`) and nothing is pressed.
  const MAX_DROP_OPTIONS = 200;
  const MAX_DROP_LABEL = 1000; // a label is matched and judged whole up to this; a longer one is flagged `long` and never chosen
  const MAX_DROP_SCAN = 1000; //  options looked at in one list
  const MAX_DROP_LISTS = 300; //  lists looked at in the document
  const DROP_SCAN_MS = 250; //    time one look through the document may take
  const DROP_WAIT_MAX = 3000;
  const PIN_MS = 5000; //         how long a pin waits for its press
  let dropMarked = new WeakSet(); // the option elements the last listing named: the outline shows them as menu items
  let dropBase = new WeakSet(); //   lists that were showing before the dropdown was opened: never taken for its list
  let dropPinned = null; //          { el, control, label, until }: the one option the next press may hit
  let dropCut = false; //            the last look stopped before the end (too many lists or options, or too slow)
  const dropRole = (el) => clean(el.getAttribute("role")).split(" ")[0];
  const shownEl = (e) => e.isConnected && e.getClientRects().length > 0 && styleOf(e).visibility !== "hidden" && !e.closest("[hidden],[aria-hidden='true']");
  const dropSubmits = (el) => {
    const b = el.closest?.("button, input[type=submit], input[type=image]");
    return !!b && b.form != null && (b.tagName === "INPUT" || b.type === "submit");
  };
  // where commands live, not values
  const ACTION_ROLES = ["menu", "menubar", "navigation", "toolbar", "tablist"];
  const ACTION_AREA = "nav, [role=navigation], [role=menu], [role=menubar], [role=toolbar], [role=tablist]";
  const inActionArea = (e) => !!e.closest?.(ACTION_AREA);
  const COMMAND_ROLES = ["menuitem", "menuitemcheckbox", "menuitemradio", "button", "link", "tab"];
  const COMMAND_INSIDE = "a[href], button, input, select, textarea, [role=menuitem], [role=menuitemcheckbox], [role=menuitemradio], [role=button], [role=link], [role=tab]";
  const commandLike = (o) => COMMAND_ROLES.includes(dropRole(o)) || o.matches?.("a[href], button, input, select, textarea") || !!o.querySelector?.(COMMAND_INSIDE);
  // react-select's options: `<prefix>__option` classes, `react-select-N-option-M` ids
  // A plain list (no role, no react-select markup) is judged by its words too: items that begin with a verb that changes or leaves
  // something are commands, and a control named "More", "Actions", "Options", "Menu", "⋮" or nothing at all is a menu button. A list
  // that says it holds options (role option, a listbox, react-select) is not held to either.
  const COMMAND_WORDS = /^(edit|delete|remove|archive|rename|duplicate|clone|revoke|disable|deactivate|reset|share|export|download|print|sign out|log out)(?![\p{L}\p{N}])/iu;
  const commandWords = (o) => COMMAND_WORDS.test(clean((o.getAttribute("aria-label") || o.textContent || "").slice(0, 200)));
  const MENU_NAME = /(^|[^\p{L}\p{N}])(more|actions?|options|menu)($|[^\p{L}\p{N}])|[\u22ee\u2026\u22ef\u2630\u2261]/iu;
  const menuNamed = (el) => { const n = nameOf(el); return !/[\p{L}\p{N}]/u.test(n) || MENU_NAME.test(n); };
  const reactOption = (o) => /(^|\s)[\w-]*__option(\s|$)/.test(o.getAttribute("class") || "") || /^react-select-\d+-option-\d+$/.test(o.id || "");
  const formish = (el) => !!(el.form || el.closest?.("form, [role=form]"));
  // The options a list holds, by its markup alone (shown or not), and whether its markup says it holds options (`strong`): role option,
  // react-select's markup, a listbox's children. A plain ul/ol's items count too, but not `strong`. Nothing for a menu, a list in a
  // nav or toolbar, or a list any of whose items is a command (a link, a button, a menu item).
  function structOptions(c) {
    const none = { opts: [], strong: false };
    if (!c || c.nodeType !== Node.ELEMENT_NODE || ACTION_ROLES.includes(dropRole(c)) || inActionArea(c)) return none;
    let opts = c.matches?.("[role=option]") ? [c] : [...c.querySelectorAll("[role=option]")];
    let strong = opts.length > 0;
    if (!opts.length) { opts = leafMost([...c.querySelectorAll("[class*='__option' i], [id*='-option-']")].filter(reactOption)); strong = opts.length > 0; }
    if (!opts.length && dropRole(c) === "listbox") { opts = [...c.children]; strong = opts.length > 0; }
    let plain = false;
    if (!opts.length && (c.tagName === "UL" || c.tagName === "OL") && ["", "list"].includes(dropRole(c))) { opts = [...c.children].filter((li) => li.tagName === "LI"); plain = opts.length > 0; }
    if (opts.length > MAX_DROP_SCAN) { dropCut = true; opts = opts.slice(0, MAX_DROP_SCAN); }
    if (opts.some(commandLike)) return none; // a menu by any other name
    if (plain && opts.some(commandWords)) return none; // a plain list of Edit / Delete / Revoke access is a row's menu, not a value to choose
    return { opts, strong };
  }
  const strongList = (t) => structOptions(t).strong;
  // (beside a control that is named like a menu button, only a list that says it holds options counts)
  const plainList = (t, el) => {
    if (t.tagName !== "UL" && t.tagName !== "OL") return false;
    const s = structOptions(t);
    return s.opts.length > 0 && (s.strong || !menuNamed(el));
  };
  // the elements a control names as its list: its own aria-controls / aria-owns, or those of a combobox wrapped around it (ARIA 1.1)
  function dropNamed(el) {
    const out = [];
    const root = el.getRootNode?.() ?? el.ownerDocument;
    for (let n = el, i = 0; n && i < 3; n = n.parentElement, i++) {
      if (n !== el && dropRole(n) !== "combobox") continue;
      for (const attr of ["aria-controls", "aria-owns"]) {
        for (const id of (n.getAttribute(attr) || "").split(/\s+/)) {
          const t = id && (root.getElementById?.(id) ?? el.ownerDocument.getElementById(id));
          if (t && !t.contains(el)) out.push(t);
        }
      }
    }
    return out;
  }
  // a list of choices right beside the control, hidden until it is opened (or showing while the control says it is expanded): a ul/li
  // dropdown that names nothing. A plain list counts only beside a control in a form; a list that says it holds options anywhere. Once
  // a control was taken for one it stays one while its list shows (`dropSeen`).
  let dropSeen = new WeakSet();
  function dropNearby(el) {
    const open = el.getAttribute("aria-expanded") === "true" || dropSeen.has(el);
    for (const t of [el.nextElementSibling, el.previousElementSibling]) {
      if (!t || !t.matches("ul, ol, [role=listbox]") || !(open || !shownEl(t))) continue;
      if (strongList(t) || (formish(el) && plainList(t, el))) return t;
    }
    return null;
  }
  // "select" for a native select, "custom" for a dropdown the page built, null for anything else. A menu of commands (aria-haspopup
  // "menu" or "true", or a control inside a nav, menubar, toolbar or tab list) is not a dropdown: what it holds are actions, not a
  // value the control keeps.
  function dropKind(el) {
    if (el.tagName === "SELECT") return "select";
    const role = dropRole(el);
    if (COMMAND_ROLES.includes(role) && role !== "button") return null;
    if (inActionArea(el)) return null;
    if (role === "combobox" || role === "listbox") return "custom";
    const popup = (el.getAttribute("aria-haspopup") || "").toLowerCase();
    if (popup === "listbox") return "custom";
    if (popup && popup !== "false") return null; // menu, true (a menu), dialog, tree, grid
    const named = dropNamed(el);
    if (named.some(strongList)) return "custom";
    if (formish(el) && named.some((t) => plainList(t, el))) return "custom";
    const buttonish = el.tagName === "BUTTON" || role === "button" || (el.tagName === "INPUT" && (el.getAttribute("type") || "").toLowerCase() === "button");
    if (buttonish && dropNearby(el)) { dropSeen.add(el); return "custom"; }
    return null;
  }
  const dropTypeahead = (el) => el.tagName === "INPUT" && TEXT_TYPES.includes((el.getAttribute("type") || "").toLowerCase()) && !locked(el)
    && (dropRole(el) === "combobox" || ["list", "both"].includes((el.getAttribute("aria-autocomplete") || "").toLowerCase()) || el.hasAttribute("list"));
  const dropLocked = (el) => locked(el) || el.getAttribute("aria-disabled") === "true" || el.getAttribute("aria-readonly") === "true";
  // a dropdown whose words speak of a secret (a card's expiry, a security question) is one, whatever kind of element it is
  // (and one whose own text is a card number or speaks of a secret, or whose `autocomplete` says so, whatever the element is)
  const CARD_DIGITS = /(\d[ -]?){13,19}/;
  const dropSecret = (el) => {
    if (secretLike(el) || SECRET_WORDS.test(labelWords(el)) || SECRET_AUTOCOMPLETE.test((el.getAttribute("autocomplete") || "").toLowerCase())) return true;
    const own = clean(el.tagName === "INPUT" ? el.value : (el.textContent || "").slice(0, 500));
    return CARD_DIGITS.test(own) || SECRET_WORDS.test(own);
  };
  // the leaf-most elements of a list, of those that match
  // (linear: each element's ancestors are walked once, however many of the elements there are)
  const leafMost = (els) => {
    const set = new Set(els), seen = new Set(), inner = new Set();
    for (const o of els) for (let p = o.parentElement; p && !seen.has(p); p = p.parentElement) { seen.add(p); if (set.has(p)) inner.add(p); }
    return els.filter((e) => !inner.has(e));
  };
  // An option's whole label, and whether it was longer than is read (`long`). Matching and the risky-word check use all of it; only
  // what is shown to the model is shortened (by the daemon).
  function dropFull(o) {
    const t = clean(o.getAttribute("aria-label")) || clean(wordsOf(o, 0, { truncated: false }));
    return t.length > MAX_DROP_LABEL ? { label: t.slice(0, MAX_DROP_LABEL), long: true } : { label: t, long: false };
  }
  const dropLabel = (o) => dropFull(o).label;
  // the options a list shows now
  const optionsIn = (c) => structOptions(c).opts.filter((o) => shownEl(o) && dropLabel(o));
  const dropDisabled = (o) => o.getAttribute("aria-disabled") === "true" || o.hasAttribute("disabled") || (typeof o.matches === "function" && o.matches(":disabled"))
    || /(^|[\s_-])(is-)?disabled($|[\s_-])/i.test(o.getAttribute("class") || "") || !!o.parentElement?.closest("[aria-disabled='true'], fieldset:disabled");
  // where the lists a page builds live, anywhere in the document (a menu is not one: see `structOptions`)
  const LIST_SELECTOR = "[role=listbox], ul, ol, [class*='menu' i], [class*='listbox' i], [class*='dropdown' i], [class*='options' i]";
  // the lists showing now, at most MAX_DROP_LISTS and DROP_SCAN_MS of looking; `strong` keeps only those that say they hold options
  function dropListsShowing(doc, strong) {
    const until = performance.now() + DROP_SCAN_MS;
    const all = doc.querySelectorAll(LIST_SELECTOR);
    const out = [];
    for (let i = 0; i < all.length; i++) {
      if (i >= MAX_DROP_LISTS || performance.now() > until) { dropCut = true; break; }
      const c = all[i];
      if (!shownEl(c)) continue;
      const s = structOptions(c);
      if (!s.opts.length || (strong && !s.strong)) continue;
      if (s.opts.some((o) => shownEl(o))) out.push(c);
    }
    return out;
  }
  // The open list of the dropdown `el`, as [container, options], or null.
  function dropList(el) {
    const pick = (c, needStrong) => {
      if (!c || !shownEl(c) || (needStrong && !strongList(c))) return null;
      const o = optionsIn(c);
      return o.length ? [c, o] : null;
    };
    const plainOk = formish(el) && !menuNamed(el); // a plain ul/li list is a dropdown's only beside a control in a form
    for (const t of dropNamed(el)) { const r = pick(t, !plainOk); if (r) return r; }
    if (dropRole(el) === "listbox") { const r = pick(el, false); if (r) return r; }
    // in the control's own wrapper (a div combobox with its list inside it counts too)
    for (let p = el, i = 0; p && i < 3; p = p.parentElement, i++) {
      for (const t of p.querySelectorAll(LIST_SELECTOR)) {
        if (t.contains(el) || dropBase.has(t)) continue;
        const r = pick(t, !plainOk);
        if (r) return r;
      }
    }
    // a list the page put somewhere else that was not showing before and says it holds options: the last one in the document
    // (portals are added at the end)
    const fresh = dropListsShowing(el.ownerDocument, true).filter((c) => !dropBase.has(c));
    // the innermost of nested candidates (a menu around a listbox): the one whose options are its own
    const inner = leafMost(fresh);
    return inner.length ? pick(inner[inner.length - 1], true) : null;
  }
  // What the control shows as its value: a typeahead's text, else the words around its input (react-select shows the choice beside
  // it), else its own words. A list inside the control is not its value.
  function dropValue(el, list) {
    const words = (root) => {
      const walk = (n) => {
        if (n.nodeType === Node.TEXT_NODE) return n.nodeValue;
        if (n.nodeType !== Node.ELEMENT_NODE || skipped(n) || isField(tagOf(n)) || (list && n === list)) return "";
        let s = "";
        for (const c of n.childNodes) s += " " + walk(c);
        return s;
      };
      return cut(clean(walk(root)));
    };
    if (el.tagName === "INPUT") {
      if (clean(el.value)) return cut(clean(el.value));
      for (let p = el.parentElement, i = 0; p && i < 3; p = p.parentElement, i++) {
        const others = [...p.querySelectorAll("input:not([type=hidden]), select, textarea, button, label")].filter((x) => x !== el);
        if (others.length) break;
        const t = words(p);
        if (t) return t;
      }
      return "";
    }
    return words(el);
  }
  // how two labels are compared: no characters a person cannot see, white space as one space, any case (as the daemon compares)
  const INVISIBLE = /[\u00ad\u034f\u061c\u115f\u1160\u17b4\u17b5\u180b-\u180f\u200b-\u200f\u202a-\u202e\u2060-\u206f\u3164\ufe00-\ufe0f\ufeff\uffa0\ufff9-\ufffb\ue000-\uf8ff\u{e0000}-\u{e0fff}\u{f0000}-\u{10ffff}]/gu;
  const labelKey = (s) => clean(String(s ?? "").replace(INVISIBLE, "")).toLowerCase();
  // Whether the pin still holds as the press is made: the same element, in the control's list as it is now, saying the same words,
  // not a command and not disabled.
  function pinHolds(p) {
    if (!p.el.isConnected || !p.control.isConnected || Date.now() > p.until) return false;
    if (commandLike(p.el) || dropDisabled(p.el)) return false;
    const f = dropFull(p.el);
    if (f.long || f.label !== p.label) return false;
    const l = dropList(p.control);
    return !!l && l[1].includes(p.el);
  }
  // The guard `click` runs before every press while a pin is set: the press must be of the pinned option and the pin must still hold.
  // Returns an error to answer with, or null to go ahead. A pin is used once.
  function pinGuard(el) {
    const p = dropPinned;
    if (!p) return null;
    dropPinned = null;
    if (el === p.el) return pinHolds(p) ? null : { err: "conflict" };
    // the id now names something else: the page moved between the check and the press. An unrelated press long after a pin that was
    // never used (the engine refused it) goes ahead.
    if (Date.now() <= p.until || dropMarked.has(el)) return { err: "conflict" };
    return null;
  }
  async function dropdown(id, waitMs, done, pin) {
    const el = live(id);
    if (!el) return { err: "not_found" };
    dropPinned = null;
    const kind = dropKind(el);
    if (kind !== "custom") return { ok: { kind: kind ?? "none" } };
    if (dropSecret(el)) return { ok: { kind, secret: true } }; // nothing of a secret is read, not even what it shows
    const out = { kind, typeahead: dropTypeahead(el), locked: dropLocked(el), submits: dropSubmits(el), open: false, value: "", options: [], more: 0 };
    if (done) {
      dropMarked = new WeakSet();
      await sleep(SETTLE_MS);
      if (!live(id)) return { err: "not_found" };
      const open = dropList(el);
      out.open = !!open;
      out.value = dropValue(el, open?.[0]);
      return { ok: out };
    }
    dropCut = false;
    const first = !waitMs && pin === undefined;
    if (first) {
      dropMarked = new WeakSet();
      // what is showing now is not this dropdown's list, unless it says it is open
      dropBase = new WeakSet(el.getAttribute("aria-expanded") === "true" ? [] : dropListsShowing(el.ownerDocument, false));
    }
    let found = dropList(el);
    const deadline = Date.now() + Math.min(Math.max(waitMs | 0, 0), DROP_WAIT_MAX);
    while (!found && Date.now() < deadline) {
      await sleep(SETTLE_MS);
      if (!live(id)) return { err: "not_found" };
      found = dropList(el);
    }
    out.value = dropValue(el, found?.[0]);
    if (dropCut) out.cut = true;
    if (!found) { dropMarked = new WeakSet(); return { ok: out }; }
    const opts = found[1];
    dropMarked = new WeakSet(opts.slice(0, MAX_DROP_OPTIONS));
    snapshot(); // gives the marked options their ids, as the next read of the page will
    out.open = true;
    // where the control itself is now: a list put before it in the page moves it, and the daemon's next steps name it by position
    if (ids.get(el) !== undefined) out.control = ids.get(el);
    for (const o of opts.slice(0, MAX_DROP_OPTIONS)) {
      const oid = ids.get(o);
      if (oid === undefined) continue; // left out of the outline (too deep, or the page is too large)
      const f = dropFull(o);
      const x = { id: oid, label: f.label };
      if (f.long) x.long = true;
      if (dropDisabled(o)) x.disabled = true;
      if (dropSubmits(o)) x.submits = true;
      out.options.push(x);
    }
    out.more = Math.max(0, opts.length - out.options.length);
    if (pin !== undefined) {
      // the option to press, found again by its label in the list as it is now: exactly one, or none is pinned
      const want = labelKey(pin);
      const hits = opts.slice(0, MAX_DROP_OPTIONS).filter((o) => ids.get(o) !== undefined && labelKey(dropFull(o).label) === want);
      out.pin_matches = hits.length;
      const o = hits[0];
      if (hits.length === 1 && !dropFull(o).long && !dropDisabled(o) && !dropSubmits(o)) {
        dropPinned = { el: o, control: el, label: dropFull(o).label, until: Date.now() + PIN_MS };
        out.pinned = ids.get(o);
      }
    }
    return { ok: out };
  }
  // the form snapshot's line for a dropdown the page built: kind "custom select", what it shows, and how to choose. A dropdown that is
  // a secret by its markup or its words says only that.
  function dropField(el, f) {
    if (isSecret(el) || dropKind(el) !== "custom") return null;
    if (dropSecret(el)) {
      f.kind = "password"; f.secret = true; f.unsupported = "secret: ask the person to enter it";
      f.name = f.name.replace(/\d[\d ./-]{5,}\d/g, "…"); // a control named by what it shows must not give the number away
      return f;
    }
    f.kind = "custom select";
    if (dropLocked(el)) f.editable = false;
    if (el.required || el.getAttribute("aria-required") === "true") f.required = true;
    if (el.getAttribute("aria-invalid") === "true") f.invalid = true;
    f.value = cutTo(dropValue(el, dropList(el)?.[0]), 120);
    if (dropSubmits(el)) f.unsupported = "pressing it would submit its form";
    return f;
  }

  // ---- wait for a selector (R6.3 `wait_for_selector`) -------------------------------------------------------------------------
  // Whether anything the page shows matches a CSS selector: in the page's own tree and in its OPEN shadow roots (not in frames, not in
  // closed roots; the daemon's answer says so). Read-only, and it answers with counts only: how many matching elements are visible (shown,
  // with a box, and nothing hidden around them) and how many are not, so a timeout can say what was there. Nothing of the page is returned.
  // `wait_ms` (at most one slice, the daemon asks again for more) is spent waiting for it to be true: the page is watched for changes
  // (a MutationObserver on the document and on each open root, new ones found as they appear) and looked at every 200 ms besides, for
  // what changes without touching the tree (a stylesheet, a transition).
  const MAX_SELECTOR = 2000;
  const WAIT_SLICE_MS = 3000;
  const MAX_MATCHES_CHECKED = 500;
  function selectorState(selector) {
    // A selector must not be a way to test a secret one guess at a time (`input[value^=a]`, `input[value^=a] + button`,
    // `form:has(input[value^=a])`): a secret field is never counted, and the selector is refused when it could read a value
    // from anything else: nothing named `value` after an attribute bracket opens (read loosely: a `]` inside a string or a
    // comment must not hide it), no comment and no backslash (an escape could spell the name another way)
    if (selector.includes("\\") || selector.includes("/*") || /\[[\s\S]*value/i.test(selector)) return null;
    let list;
    try { list = openRoots(document).flatMap((r) => [...r.querySelectorAll(selector)]).filter((el) => !secretLike(el)); } catch (_) { return null; } // not a selector
    let visible = 0;
    for (const el of list.slice(0, MAX_MATCHES_CHECKED)) {
      if (!isHiddenDeep(el) && (hasBox(el) || styleOf(el).display === "contents")) visible++;
    }
    return { visible, hidden: list.length - visible };
  }
  function waitSelector(selector, waitMs) {
    if (typeof selector !== "string" || selector.length === 0 || selector.length > MAX_SELECTOR) return Promise.resolve({ err: "invalid_input" });
    const started = Date.now();
    const first = selectorState(selector);
    if (!first) return Promise.resolve({ err: "invalid_input" });
    const limit = Math.min(Math.max(0, Number.isFinite(waitMs) ? waitMs : 0), WAIT_SLICE_MS);
    if (first.visible > 0 || limit === 0) return Promise.resolve({ ok: { ...first, waited_ms: 0 } });
    return new Promise((resolve) => {
      let last = first, timer = null, tick = null, over = false;
      const watched = new Set();
      const mo = new MutationObserver(() => { if (timer === null) timer = setTimeout(look, 30); });
      const watch = () => {
        for (const r of openRoots(document)) if (!watched.has(r)) { watched.add(r); mo.observe(r, { childList: true, subtree: true, attributes: true }); }
      };
      const finish = () => {
        if (over) return;
        over = true;
        mo.disconnect();
        clearTimeout(timer);
        clearInterval(tick);
        resolve({ ok: { ...last, waited_ms: Date.now() - started } });
      };
      function look() {
        timer = null;
        if (over) return;
        last = selectorState(selector) ?? last;
        if (last.visible > 0 || Date.now() - started >= limit) return finish();
        watch(); // a root attached since is watched from now on
      }
      watch();
      tick = setInterval(look, 200);
      setTimeout(() => { if (!over) last = selectorState(selector) ?? last; finish(); }, limit); // one last look at the end
    });
  }

  globalThis.__deskhand = {
    fileTarget,
    typeElement,
    run(cmd) {
      // the card fields found while judging one field are kept for the rest of this command's synchronous work only: a
      // command that waits (a write that lets the page settle) judges again afresh after it
      cardMemo = new Map();
      labelMemo = new Map();
      try { return runCommand(cmd); } finally { cardMemo = null; labelMemo = null; }
    },
  };
  function runCommand(cmd) {
    // Act only on the page the daemon checked: if the address moved since, refuse.
    if (typeof cmd.expect_url === "string" && cmd.expect_url !== location.href) return { err: "not_found" };
    // a command for a frame of another origin (R6.2, background.js sends `third_party`): the one command is judged here as well as by
    // the daemon and the service worker. It must run in a frame (never the tab's own document), the frame must have an origin of its
    // own (a sandboxed or opaque one reads as "null"), it must say which address the daemon judged (checked above), and it may only
    // read the outline, the words or the form list, or fill a field (a secret field is refused by `set` as anywhere else)
    if (cmd.third_party === true) {
      if (window === window.top || String(window.origin) === "null" || typeof cmd.expect_url !== "string") return { err: "unsupported" };
      if (!["snapshot", "text", "form", "set"].includes(cmd.cmd)) return { err: "unsupported" };
    }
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
      case "wait_selector": return waitSelector(String(cmd.selector ?? ""), Number(cmd.wait_ms) || 0);
      case "dropdown": return dropdown(String(cmd.el), Number(cmd.wait_ms) || 0, cmd.done === true, typeof cmd.pin === "string" ? cmd.pin : undefined);
      default: return { err: "unsupported" };
    }
  }
})();
