#!/usr/bin/env node
// Checks the deskhand docs site (R8.5):
//   1. Nav coverage: every docs/**/*.md (except docs/SUMMARY.md) is either in docs/SUMMARY.md or
//      explicitly listed with a non-empty reason in ci/docs-site-exclude.json (no orphans, no
//      stale exclusions, no duplicates, and tools.md cannot be excluded).
//   2. Source Markdown links: every relative link, image, and HTML href/src in nav-listed docs
//      points to an existing file (repo-relative ../ links must exist in the repo) and, when a
//      #fragment targets a Markdown file, matches a heading or explicit anchor.
//   3. Built HTML (--check-html DIR): every relative link/asset stays inside DIR and resolves to
//      an existing file and rendered HTML id/name; no external JS, CSS, fonts, images, iframes,
//      CDNs, or analytics snippets exist anywhere in the rendered HTML or CSS.
//
//   node scripts/check-docs-site.mjs [--root DIR] [--check-html SITE_DIR]
//
// Exit 0 when every check passes, 1 on any problem, 2 on bad arguments.
// Zero dependencies (Node 18 or later).
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const EXCLUDE_FILE = "ci/docs-site-exclude.json";
const SUMMARY_FILE = "docs/SUMMARY.md";
const ASSET_ALLOW_FILE = "ci/docs-site-assets.json";
const REQUIRED_NAV = ["tools.md"];

// Patterns that indicate external resource loads or analytics/tracking in rendered HTML/CSS/JS.
const FORBIDDEN_HOST_RE =
  /(?:https?:)?\/\/(?:fonts\.googleapis\.com|fonts\.gstatic\.com|www\.google-analytics\.com|analytics\.google\.com|www\.googletagmanager\.com|plausible\.io|cdn\.usefathom\.com|static\.cloudflareinsights\.com|cdn\.jsdelivr\.net|unpkg\.com|cdnjs\.cloudflare\.com|cdn\.segment\.com|api\.segment\.io|cdn\.mxpnl\.com|cdn\.amplitude\.com|static\.hotjar\.com|script\.hotjar\.com)(?:[/"'\s)>]|$)/i;

const FORBIDDEN_ANALYTICS_RE =
  /\b(?:(?:gtag|plausible|fathom)\s*\(|GoogleAnalyticsObject\b|_gaq\s*\.push\b|matomo\.js\b|piwik\.js\b|posthog\.init\b)/i;

function toPosix(p) {
  return p.split("\\").join("/");
}

function walkFiles(dir, filter) {
  const out = [];
  if (!existsSync(dir)) return out;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkFiles(full, filter));
    } else if (entry.isFile() && filter(full)) {
      out.push(full);
    }
  }
  return out.sort();
}

function stripFencedCode(markdown) {
  const lines = markdown.split(/\r?\n/);
  const out = [];
  let fence = null;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const m = line.match(/^(\s*)(`{3,}|~{3,})/);
    if (m) {
      const marker = m[2];
      if (!fence) {
        fence = { ch: marker[0], len: marker.length };
        out.push("");
        continue;
      }
      if (marker[0] === fence.ch && marker.length >= fence.len && /^\s*(?:`{3,}|~{3,})\s*$/.test(line)) {
        fence = null;
        out.push("");
        continue;
      }
    }
    out.push(fence ? "" : line);
  }
  return out;
}

function stripInlineCode(line) {
  // Character scan so backtick spans of matching length are stripped cleanly without fragile regexes.
  let out = "";
  let i = 0;
  while (i < line.length) {
    if (line[i] === "`") {
      let ticks = 0;
      while (i + ticks < line.length && line[i + ticks] === "`") ticks++;
      const delim = "`".repeat(ticks);
      const close = line.indexOf(delim, i + ticks);
      if (close >= 0) {
        i = close + ticks;
        continue;
      }
      out += delim;
      i += ticks;
      continue;
    }
    out += line[i];
    i++;
  }
  return out;
}

function decodeHtmlEntities(s) {
  return s
    .replace(/&amp;/g, "&")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'");
}

function safeDecodeURI(s) {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

export function slugifyHeading(heading) {
  // GitHub-style slugification for source Markdown checks; exact rendered ids are checked by checkBuiltHtml.
  let s = heading.trim().toLowerCase();
  s = s.replace(/\[([^\]]+)\]\([^)]+\)/g, "$1");
  s = s.replace(/<[^>]+>/g, "");
  s = s.replace(/`/g, "");
  s = s.replace(/[^\p{L}\p{N}\s_-]/gu, "");
  s = s.replace(/\s+/g, "-");
  return s;
}

export function extractMarkdownAnchors(markdown) {
  const anchors = new Set();
  const counts = new Map();
  for (const line of stripFencedCode(markdown)) {
    const hm = line.match(/^#{1,6}\s+(.*?)\s*#*$/);
    if (hm) {
      const base = slugifyHeading(hm[1]);
      if (base) {
        const n = counts.get(base) ?? 0;
        counts.set(base, n + 1);
        anchors.add(n === 0 ? base : `${base}-${n}`);
      }
    }
    for (const am of line.matchAll(/<a\s+[^>]*(?:id|name)=["']([^"']+)["']/gi)) {
      anchors.add(am[1]);
    }
    for (const im of line.matchAll(/<[a-z0-9-]+\s+[^>]*\bid=["']([^"']+)["']/gi)) {
      anchors.add(im[1]);
    }
  }
  return anchors;
}

// Replace <!-- ... --> (possibly multi-line) with blanks, keeping newlines so line numbers stay right.
export function stripMarkdownComments(text) {
  return text.replace(/<!--[\s\S]*?(?:-->|$)/g, (m) => m.replace(/[^\n]/g, " "));
}

export function parseSummary(summaryText) {
  const entries = [];
  const lines = stripFencedCode(stripMarkdownComments(summaryText));
  for (let i = 0; i < lines.length; i++) {
    const line = stripInlineCode(lines[i]);
    for (const m of line.matchAll(/\[[^\]]*\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g)) {
      let target = m[1].trim();
      if (target.startsWith("<") && target.endsWith(">")) {
        target = target.slice(1, -1);
      }
      target = target.replace(/^\.\//, "");
      entries.push({ path: toPosix(safeDecodeURI(target.split("#")[0])), line: i + 1 });
    }
  }
  return entries;
}

export function loadExclusions(root) {
  const full = join(root, EXCLUDE_FILE);
  if (!existsSync(full)) {
    return { entries: [], problems: [`missing ${EXCLUDE_FILE}`] };
  }
  let parsed;
  try {
    parsed = JSON.parse(readFileSync(full, "utf8"));
  } catch (err) {
    return { entries: [], problems: [`invalid JSON in ${EXCLUDE_FILE}: ${err.message}`] };
  }
  if (!parsed || !Array.isArray(parsed.exclude)) {
    return { entries: [], problems: [`${EXCLUDE_FILE} must contain an "exclude" array`] };
  }
  const entries = [];
  const problems = [];
  for (let i = 0; i < parsed.exclude.length; i++) {
    const item = parsed.exclude[i];
    if (!item || typeof item.path !== "string" || !item.path.trim()) {
      problems.push(`${EXCLUDE_FILE}[${i}]: missing non-empty "path"`);
      continue;
    }
    if (typeof item.reason !== "string" || !item.reason.trim()) {
      problems.push(`${EXCLUDE_FILE}[${i}] (${item.path}): missing non-empty "reason"`);
    }
    entries.push({ path: toPosix(item.path.trim().replace(/^\.\//, "")), reason: (item.reason ?? "").trim() });
  }
  return { entries, problems };
}

export function checkNav(root) {
  const problems = [];
  const docsDir = join(root, "docs");
  const summaryPath = join(root, SUMMARY_FILE);
  if (!existsSync(summaryPath)) {
    return { problems: [`missing ${SUMMARY_FILE}`], navPaths: [], excludedPaths: [] };
  }

  const summaryEntries = parseSummary(readFileSync(summaryPath, "utf8"));
  const { entries: excludedEntries, problems: exclProblems } = loadExclusions(root);
  problems.push(...exclProblems);

  const navSeen = new Map();
  for (const e of summaryEntries) {
    if (!e.path) continue;
    if (navSeen.has(e.path)) {
      problems.push(`${SUMMARY_FILE}:${e.line}: duplicate entry "${e.path}" (first seen at line ${navSeen.get(e.path)})`);
    } else {
      navSeen.set(e.path, e.line);
    }
    const target = join(docsDir, e.path);
    if (!existsSync(target) || !statSync(target).isFile()) {
      problems.push(`${SUMMARY_FILE}:${e.line}: missing file "docs/${e.path}"`);
    }
  }

  const exclSeen = new Set();
  for (const e of excludedEntries) {
    if (exclSeen.has(e.path)) {
      problems.push(`${EXCLUDE_FILE}: duplicate exclusion "${e.path}"`);
    }
    exclSeen.add(e.path);
    const target = join(docsDir, e.path);
    if (!existsSync(target) || !statSync(target).isFile()) {
      problems.push(`${EXCLUDE_FILE}: excluded file does not exist: "docs/${e.path}"`);
    }
    if (navSeen.has(e.path)) {
      problems.push(`"${e.path}" is listed in both ${SUMMARY_FILE} and ${EXCLUDE_FILE}`);
    }
  }

  for (const req of REQUIRED_NAV) {
    if (!navSeen.has(req)) {
      problems.push(`${SUMMARY_FILE}: required doc "${req}" must be included in navigation`);
    }
  }

  const allDocs = walkFiles(docsDir, (f) => f.endsWith(".md"))
    .map((f) => toPosix(relative(docsDir, f)))
    .filter((rel) => rel !== "SUMMARY.md");

  for (const rel of allDocs) {
    if (!navSeen.has(rel) && !exclSeen.has(rel)) {
      problems.push(`orphan doc: "docs/${rel}" is neither in ${SUMMARY_FILE} nor in ${EXCLUDE_FILE}`);
    }
  }

  return {
    problems,
    navPaths: [...navSeen.keys()],
    excludedPaths: [...exclSeen],
  };
}

export function extractMarkdownLinks(markdown) {
  const links = [];
  const lines = stripFencedCode(stripMarkdownComments(markdown));
  for (let i = 0; i < lines.length; i++) {
    const clean = stripInlineCode(lines[i]);
    // Inline markdown links and images: [label](target) or ![alt](target)
    for (const m of clean.matchAll(/!?\[[^\]]*\]\(\s*(?:<([^>]+)>|([^\s)]+))(?:\s+"[^"]*")?\s*\)/g)) {
      const target = (m[1] ?? m[2] ?? "").trim();
      if (target) links.push({ target, line: i + 1 });
    }
    // Inline HTML href/src attributes
    for (const m of clean.matchAll(/\b(?:href|src)\s*=\s*(?:"([^"]*)"|'([^']*)')/gi)) {
      const target = decodeHtmlEntities((m[1] ?? m[2] ?? "").trim());
      if (target) links.push({ target, line: i + 1 });
    }
  }
  return links;
}

function globToRegExp(glob) {
  const esc = glob.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, "[^/]*");
  return new RegExp(`^${esc}$`);
}

// Every non-.md file under docs/ is copied verbatim into the published site, so each must be
// either linked from a nav doc or listed with a reason in ci/docs-site-assets.json. Markdown
// written as .MD/.markdown/.mdown is rejected: mdBook would copy it as a raw, unchecked file.
export function checkAssets(root, navPaths) {
  const problems = [];
  const docsDir = join(root, "docs");
  const files = walkFiles(docsDir, () => true).map((f) => toPosix(relative(docsDir, f)));

  const allowFull = join(root, ASSET_ALLOW_FILE);
  const allow = [];
  if (existsSync(allowFull)) {
    try {
      const parsed = JSON.parse(readFileSync(allowFull, "utf8"));
      if (!parsed || !Array.isArray(parsed.allow)) {
        problems.push(`${ASSET_ALLOW_FILE} must contain an "allow" array`);
      } else {
        parsed.allow.forEach((item, i) => {
          if (!item || typeof item.path !== "string" || !item.path.trim()) {
            problems.push(`${ASSET_ALLOW_FILE}[${i}]: missing non-empty "path"`);
          } else if (typeof item.reason !== "string" || !item.reason.trim()) {
            problems.push(`${ASSET_ALLOW_FILE}[${i}] (${item.path}): missing non-empty "reason"`);
          } else {
            const path = toPosix(item.path.trim());
            allow.push({ path, re: globToRegExp(path), used: false });
          }
        });
      }
    } catch (err) {
      problems.push(`invalid JSON in ${ASSET_ALLOW_FILE}: ${err.message}`);
    }
  }

  const referenced = new Set();
  for (const rel of navPaths) {
    const full = join(docsDir, rel);
    if (!existsSync(full)) continue;
    for (const { target } of extractMarkdownLinks(readFileSync(full, "utf8"))) {
      if (/^(?:https?:|mailto:|data:|javascript:|tel:|#)/i.test(target)) continue;
      const pathPart = safeDecodeURI(target.split("#")[0].split("?")[0]);
      if (!pathPart) continue;
      referenced.add(toPosix(relative(docsDir, resolve(dirname(full), pathPart))));
    }
  }

  for (const rel of files) {
    if (/\.(?:md|markdown|mdown|mkd)$/i.test(rel)) {
      if (!rel.endsWith(".md")) {
        problems.push(`docs/${rel}: Markdown must use the exact lowercase ".md" extension (other spellings are published unchecked)`);
      }
      continue;
    }
    const hits = allow.filter((a) => a.re.test(rel));
    hits.forEach((a) => (a.used = true));
    if (hits.length === 0 && !referenced.has(rel)) {
      problems.push(`unchecked file: "docs/${rel}" is not linked from a nav doc and not listed in ${ASSET_ALLOW_FILE}`);
    }
  }
  for (const a of allow) {
    if (!a.used) problems.push(`${ASSET_ALLOW_FILE}: stale allowlist entry matches no file: "${a.path}"`);
  }
  return problems;
}

export function checkSourceLinks(root, navPaths) {
  const problems = [];
  const rootResolved = resolve(root);
  const docsDir = join(rootResolved, "docs");
  const anchorCache = new Map();

  function getAnchors(filePath) {
    if (!anchorCache.has(filePath)) {
      anchorCache.set(filePath, extractMarkdownAnchors(readFileSync(filePath, "utf8")));
    }
    return anchorCache.get(filePath);
  }

  for (const rel of navPaths) {
    const full = join(docsDir, rel);
    if (!existsSync(full)) continue;
    const text = readFileSync(full, "utf8");
    const links = extractMarkdownLinks(text);
    for (const { target, line } of links) {
      if (/^(?:https?:|mailto:|data:|javascript:|tel:)/i.test(target)) continue;
      const hashIdx = target.indexOf("#");
      const rawPath = hashIdx >= 0 ? target.slice(0, hashIdx) : target;
      const rawFrag = hashIdx >= 0 ? target.slice(hashIdx + 1) : null;
      const pathPart = safeDecodeURI(rawPath.split("?")[0]);
      const frag = rawFrag !== null ? safeDecodeURI(rawFrag) : null;

      const dest = pathPart === "" ? full : resolve(dirname(full), pathPart);
      if (!existsSync(dest)) {
        problems.push(`docs/${rel}:${line}: broken relative link "${target}"`);
        continue;
      }
      if (frag && dest.endsWith(".md") && statSync(dest).isFile()) {
        const anchors = getAnchors(dest);
        if (!anchors.has(frag) && !anchors.has(frag.toLowerCase())) {
          problems.push(`docs/${rel}:${line}: broken anchor "#${frag}" in "${target}"`);
        }
      }
    }
  }
  return problems;
}

function isExternalUrl(url) {
  return /^(?:https?:|\/\/)/i.test(url.trim());
}

function isSkippableHref(url) {
  const u = url.trim();
  return !u || /^(?:https?:|mailto:|data:|javascript:|tel:)/i.test(u);
}

function stripHtmlComments(html) {
  return html.replace(/<!--[\s\S]*?-->/g, "");
}

function extractHtmlIds(html) {
  const ids = new Set();
  const clean = stripHtmlComments(html);
  for (const m of clean.matchAll(/\bid\s*=\s*(?:"([^"]+)"|'([^']+)'|([^\s"'=<>`]+))/gi)) {
    ids.add(decodeHtmlEntities(m[1] ?? m[2] ?? m[3]));
  }
  for (const m of clean.matchAll(/<a\s+[^>]*\bname\s*=\s*(?:"([^"]+)"|'([^']+)')/gi)) {
    ids.add(decodeHtmlEntities(m[1] ?? m[2]));
  }
  return ids;
}

function extractTagAttrs(html, tagName, attrNames) {
  const found = [];
  const tagRe = new RegExp(`<${tagName}\\b([^>]*)>`, "gi");
  const attrSet = new Set(attrNames.map((a) => a.toLowerCase()));
  for (const tm of html.matchAll(tagRe)) {
    const attrsStr = tm[1];
    const attrs = {};
    for (const am of attrsStr.matchAll(/([a-zA-Z0-9_:-]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g)) {
      const k = am[1].toLowerCase();
      attrs[k] = decodeHtmlEntities(am[2] ?? am[3] ?? am[4] ?? "");
    }
    for (const k of Object.keys(attrs)) {
      if (attrSet.has(k)) {
        found.push({ tag: tagName.toLowerCase(), attr: k, value: attrs[k], attrs });
      }
    }
  }
  return found;
}

function checkCssForExternal(cssText, relFile, problems) {
  // Strip CSS comments so license headers do not false-positive.
  const clean = cssText.replace(/\/\*[\s\S]*?\*\//g, "");
  for (const m of clean.matchAll(/@import\s+(?:url\(\s*["']?([^"')]+)["']?\s*\)|["']([^"']+)["'])/gi)) {
    const url = (m[1] ?? m[2] ?? "").trim();
    if (isExternalUrl(url)) {
      problems.push(`${relFile}: external CSS @import "${url}"`);
    }
  }
  for (const m of clean.matchAll(/url\(\s*["']?([^"')]+)["']?\s*\)/gi)) {
    const url = (m[1] ?? "").trim();
    if (isExternalUrl(url)) {
      problems.push(`${relFile}: external CSS url("${url}")`);
    }
  }
  const hm = clean.match(FORBIDDEN_HOST_RE);
  if (hm) {
    problems.push(`${relFile}: forbidden external font/CDN/analytics reference "${hm[0].trim()}"`);
  }
}

export function checkBuiltHtml(siteDir) {
  const problems = [];
  const root = resolve(siteDir);
  if (!existsSync(root) || !statSync(root).isDirectory()) {
    return [`built site directory does not exist: ${siteDir}`];
  }

  const toolsHtml = join(root, "tools.html");
  if (!existsSync(toolsHtml) || statSync(toolsHtml).size === 0) {
    problems.push(`missing or empty tools.html in built site (${siteDir})`);
  }

  const htmlFiles = walkFiles(root, (f) => f.endsWith(".html"));
  if (htmlFiles.length === 0) {
    problems.push(`no .html files found in ${siteDir}`);
    return problems;
  }

  const idCache = new Map();
  for (const file of htmlFiles) {
    const text = readFileSync(file, "utf8");
    idCache.set(file, extractHtmlIds(text));
  }

  for (const file of htmlFiles) {
    const rel = toPosix(relative(root, file));
    const raw = readFileSync(file, "utf8");
    const html = stripHtmlComments(raw);

    // 1. Check inline <style> blocks and external resource tags.
    for (const sm of html.matchAll(/<style\b[^>]*>([\s\S]*?)<\/style>/gi)) {
      checkCssForExternal(sm[1], rel, problems);
    }

    // Remove script/style bodies before checking tags so HTML-like strings in JS don't trigger.
    const tagsOnly = html
      .replace(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi, (full, attrs, body) => {
        if (FORBIDDEN_HOST_RE.test(body)) {
          problems.push(`${rel}: forbidden external CDN/analytics host in inline <script>`);
        }
        if (FORBIDDEN_ANALYTICS_RE.test(body)) {
          problems.push(`${rel}: analytics snippet detected in inline <script>`);
        }
        return `<script${attrs}></script>`;
      })
      .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, "<style></style>");

    const resourceChecks = [
      ...extractTagAttrs(tagsOnly, "script", ["src"]),
      ...extractTagAttrs(tagsOnly, "link", ["href"]),
      ...extractTagAttrs(tagsOnly, "img", ["src", "srcset"]),
      ...extractTagAttrs(tagsOnly, "iframe", ["src"]),
      ...extractTagAttrs(tagsOnly, "audio", ["src"]),
      ...extractTagAttrs(tagsOnly, "video", ["src", "poster"]),
      ...extractTagAttrs(tagsOnly, "source", ["src", "srcset"]),
      ...extractTagAttrs(tagsOnly, "embed", ["src"]),
      ...extractTagAttrs(tagsOnly, "object", ["data"]),
    ];

    for (const item of resourceChecks) {
      const { tag, attr, value, attrs } = item;
      // Ignore plain informational link rels like canonical/alternate if present (mdBook doesn't emit them externally anyway).
      const linkRel = (attrs.rel ?? "").toLowerCase();
      const urls =
        attr === "srcset"
          ? value
              .split(",")
              .map((part) => part.trim().split(/\s+/)[0])
              .filter(Boolean)
          : [value.trim()];

      for (const u of urls) {
        if (!u) continue;
        if (isExternalUrl(u)) {
          const allowedLinkRel =
            tag === "link" && !/\b(?:stylesheet|preload|prefetch|preconnect|dns-prefetch|icon|shortcut|manifest|modulepreload)\b/.test(linkRel);
          if (!allowedLinkRel) {
            problems.push(`${rel}: external ${tag}[${attr}]="${u}" (site must work offline)`);
          }
          continue;
        }
        if (isSkippableHref(u)) continue;
        const hashIdx = u.indexOf("#");
        const rawPath = hashIdx >= 0 ? u.slice(0, hashIdx) : u;
        const pathPart = safeDecodeURI(rawPath.split("?")[0]);
        if (!pathPart) continue;
        const dest = pathPart.startsWith("/")
          ? resolve(root, "." + pathPart)
          : resolve(dirname(file), pathPart);
        const relDest = toPosix(relative(root, dest));
        if (relDest.startsWith("..") || relDest === "") {
          if (relDest.startsWith("..")) {
            problems.push(`${rel}: ${tag}[${attr}]="${u}" escapes built site directory`);
          }
          continue;
        }
        if (!existsSync(dest)) {
          problems.push(`${rel}: broken ${tag}[${attr}]="${u}"`);
        }
      }
    }

    // Meta refresh external redirect check
    for (const m of extractTagAttrs(tagsOnly, "meta", ["content"])) {
      if ((m.attrs["http-equiv"] ?? "").toLowerCase() === "refresh") {
        const um = m.value.match(/url\s*=\s*["']?([^"';\s]+)/i);
        if (um && isExternalUrl(um[1])) {
          problems.push(`${rel}: external meta refresh redirect "${um[1]}"`);
        }
      }
    }

    // 2. Check all <a href="..."> internal links and anchors.
    for (const item of extractTagAttrs(tagsOnly, "a", ["href"])) {
      const u = item.value.trim();
      if (isSkippableHref(u)) continue;
      const hashIdx = u.indexOf("#");
      const rawPath = hashIdx >= 0 ? u.slice(0, hashIdx) : u;
      const rawFrag = hashIdx >= 0 ? u.slice(hashIdx + 1) : null;
      const pathPart = safeDecodeURI(rawPath.split("?")[0]);
      const frag = rawFrag !== null ? safeDecodeURI(rawFrag) : null;

      let dest = pathPart === "" ? file : pathPart.startsWith("/") ? resolve(root, "." + pathPart) : resolve(dirname(file), pathPart);
      const relDest = toPosix(relative(root, dest));
      if (relDest.startsWith("..")) {
        problems.push(`${rel}: link "${u}" escapes built site directory`);
        continue;
      }
      if (!existsSync(dest)) {
        problems.push(`${rel}: broken link "${u}"`);
        continue;
      }
      if (statSync(dest).isDirectory()) {
        dest = join(dest, "index.html");
        if (!existsSync(dest)) {
          problems.push(`${rel}: link "${u}" points to directory without index.html`);
          continue;
        }
      }
      if (frag && dest.endsWith(".html")) {
        let ids = idCache.get(dest);
        if (!ids) {
          ids = extractHtmlIds(readFileSync(dest, "utf8"));
          idCache.set(dest, ids);
        }
        if (!ids.has(frag)) {
          problems.push(`${rel}: broken anchor "#${frag}" in link "${u}"`);
        }
      }
    }
  }

  // 3. Check CSS files for external fonts/@import/url().
  for (const file of walkFiles(root, (f) => f.endsWith(".css"))) {
    const rel = toPosix(relative(root, file));
    checkCssForExternal(readFileSync(file, "utf8"), rel, problems);
  }

  // 4. Check JS files for analytics/CDN host references (strip comments first to avoid license URLs).
  for (const file of walkFiles(root, (f) => f.endsWith(".js"))) {
    const rel = toPosix(relative(root, file));
    const text = readFileSync(file, "utf8");
    const hm = text.match(FORBIDDEN_HOST_RE);
    if (hm) {
      problems.push(`${rel}: forbidden external font/CDN/analytics reference "${hm[0].trim()}"`);
    }
    const am = text.match(FORBIDDEN_ANALYTICS_RE);
    if (am) {
      problems.push(`${rel}: analytics snippet detected "${am[0].trim()}"`);
    }
  }

  return problems;
}

function parseArgs(argv) {
  let root = process.cwd();
  let checkHtml = null;
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--root") {
      root = argv[++i];
      if (!root) return { error: "--root requires a directory" };
    } else if (a === "--check-html") {
      checkHtml = argv[++i];
      if (!checkHtml) return { error: "--check-html requires a directory" };
    } else {
      return { error: `unknown argument: ${a}` };
    }
  }
  return { root: resolve(root), checkHtml: checkHtml ? resolve(checkHtml) : null };
}

function main() {
  const args = parseArgs(process.argv.slice(2));
  if (args.error) {
    console.error(`error: ${args.error}`);
    process.exit(2);
  }
  const { problems: navProblems, navPaths, excludedPaths } = checkNav(args.root);
  const linkProblems = checkSourceLinks(args.root, navPaths);
  const assetProblems = checkAssets(args.root, navPaths);
  const htmlProblems = args.checkHtml ? checkBuiltHtml(args.checkHtml) : [];

  const all = [
    ...navProblems.map((p) => `[nav] ${p}`),
    ...linkProblems.map((p) => `[source-link] ${p}`),
    ...assetProblems.map((p) => `[asset] ${p}`),
    ...htmlProblems.map((p) => `[html] ${p}`),
  ];

  if (all.length > 0) {
    for (const p of all) console.error(p);
    console.error(`docs site check failed (${all.length} problem${all.length === 1 ? "" : "s"})`);
    process.exit(1);
  }

  const parts = [`${navPaths.length} nav docs`, `${excludedPaths.length} excluded`, "source links ok", "assets ok"];
  if (args.checkHtml) parts.push(`built HTML offline/link checks ok (${args.checkHtml})`);
  console.log(`docs site check passed: ${parts.join(", ")}`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
