#!/usr/bin/env node
// Builds and validates the offline deskhand docs site with mdBook (R8.5).
//
//   node scripts/build-docs-site.mjs [--root DIR] [--dest DIR] [--mdbook BIN]
//
// Steps:
//   1. Check docs/SUMMARY.md coverage and source Markdown links (scripts/check-docs-site.mjs).
//   2. Copy docs/ into a staging directory (dist/.docs-site-src) and rewrite repo-relative links
//      that leave docs/ (such as ../bench/results.json) to GitHub blob/tree URLs so the built
//      static site contains zero dangling ../ links while docs/*.md stays valid locally.
//   3. Run the pinned mdBook binary (v0.5.4) with book.toml pointing at the staging copy.
//   4. Run scripts/check-docs-site.mjs --check-html on the built output.
//
// Zero dependencies (Node 18 or later).
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { checkAssets, checkBuiltHtml, checkNav, checkSourceLinks } from "./check-docs-site.mjs";

export const MDBOOK_VERSION = "0.5.4";
export const REPO_URL = "https://github.com/all3n2601/deskhand";
export const DEFAULT_REF = "main";

// Official release archive SHA-256 digests from rust-lang/mdBook v0.5.4.
export const MDBOOK_SHA256 = {
  "mdbook-v0.5.4-aarch64-apple-darwin.tar.gz": "03e8a6d8b13a2971e0b3280affd03b388373c1485e26f73407c3a76b0b1838df",
  "mdbook-v0.5.4-aarch64-unknown-linux-musl.tar.gz": "753e5c5c363ee8a56972344dcf91466f005a51db84a7aeffe427ae3ef83d6d44",
  "mdbook-v0.5.4-x86_64-apple-darwin.tar.gz": "a47d7bf0d5d670cff9ee6cce95537cbeb62dc10704d9e7131ffbd13e2b59a5de",
  "mdbook-v0.5.4-x86_64-pc-windows-msvc.zip": "8a6b2421aa522de06d746871d2b8fff9c8d71773467e310a4516d2566e7f2de4",
  "mdbook-v0.5.4-x86_64-unknown-linux-gnu.tar.gz": "3f28de05dafca9d0f2eab99c662116b0e37b89b1d96a08f8f430b9eeae958cd7",
  "mdbook-v0.5.4-x86_64-unknown-linux-musl.tar.gz": "5222beabd3e37dc5be0d18ff99b79058469354db5c220153a1b92db5ba12be89",
};

function toPosix(p) {
  return p.split("\\").join("/");
}

function repoLinkFor(repoRoot, fileDir, target, repoUrl, ref) {
  if (/^(?:https?:|mailto:|data:|javascript:|tel:|#)/i.test(target)) return target;
  const hashIdx = target.indexOf("#");
  const rawPath = hashIdx >= 0 ? target.slice(0, hashIdx) : target;
  const frag = hashIdx >= 0 ? target.slice(hashIdx) : "";
  if (!rawPath) return target;

  const docsDir = resolve(repoRoot, "docs");
  const resolved = resolve(fileDir, rawPath);
  const relToDocs = toPosix(relative(docsDir, resolved));
  if (!relToDocs.startsWith("..")) return target;

  const relToRepo = toPosix(relative(resolve(repoRoot), resolved));
  if (relToRepo.startsWith("..")) return target;
  if (!existsSync(resolved)) return target;

  const kind = statSync(resolved).isDirectory() ? "tree" : "blob";
  return `${repoUrl}/${kind}/${ref}/${relToRepo}${frag}`;
}

// Rewrite inline Markdown links/images while leaving backtick code spans untouched.
// A character scan avoids fragile regex backreferences when a link label itself contains
// inline code, e.g. [`bench/results.json`](../bench/results.json).
function rewriteMarkdownLinksInLine(line, rewriteTarget) {
  let out = "";
  let i = 0;
  while (i < line.length) {
    // Pass inline code spans through unchanged.
    if (line[i] === "`") {
      let ticks = 0;
      while (i + ticks < line.length && line[i + ticks] === "`") ticks++;
      const delim = "`".repeat(ticks);
      const close = line.indexOf(delim, i + ticks);
      if (close >= 0) {
        out += line.slice(i, close + ticks);
        i = close + ticks;
        continue;
      }
      out += delim;
      i += ticks;
      continue;
    }
    // Check for `](` closing a link/image label (allows backticks inside the label).
    if (line[i] === "]" && line[i + 1] === "(") {
      const m = line.slice(i + 2).match(/^(\s*)(<[^>]+>|[^\s)]+)((?:\s+"[^"]*")?\s*\))/);
      if (m) {
        const [full, lead, rawTarget, trail] = m;
        const wrapped = rawTarget.startsWith("<") && rawTarget.endsWith(">");
        const target = wrapped ? rawTarget.slice(1, -1) : rawTarget;
        const rewritten = rewriteTarget(target);
        out += `](${lead}${wrapped ? `<${rewritten}>` : rewritten}${trail}`;
        i += 2 + full.length;
        continue;
      }
    }
    // Check for inline HTML href="..." or src="..."
    if (line[i] === "h" || line[i] === "s" || line[i] === "H" || line[i] === "S") {
      const hm = line.slice(i).match(/^((?:href|src)\s*=\s*)(["'])([^"']+)\2/i);
      if (hm && (i === 0 || !/[a-zA-Z0-9_-]/.test(line[i - 1]))) {
        const [full, prefix, quote, target] = hm;
        out += `${prefix}${quote}${rewriteTarget(target)}${quote}`;
        i += full.length;
        continue;
      }
    }
    out += line[i];
    i++;
  }
  return out;
}

// A published doc may link to a doc kept off the site (ci/docs-site-exclude.json). The target has no
// page, and its content (e.g. an open vulnerability write-up) must not be linked from the site at all,
// so the link is dropped: the label stays, followed by a plain-text pointer to the repository.
export function dropExcludedDocLinks(line, { fileDir, docsDir, excludedAbs }) {
  if (excludedAbs.size === 0) return line;
  // Alternation: an inline code span matches first (and is returned untouched), else a link.
  return line.replace(/(`+)[\s\S]*?\1|\[((?:[^\]\\]|\\.)*)\]\(\s*<?([^\s)>]+)>?(?:\s+"[^"]*")?\s*\)/g, (all, ticks, label, target) => {
    if (ticks !== undefined) return all;
    if (/^(?:[a-z][a-z0-9+.-]*:|#|\/\/)/i.test(target)) return all;
    const pathPart = target.split("#")[0].split("?")[0];
    if (!pathPart) return all;
    let abs;
    try {
      abs = resolve(fileDir, decodeURIComponent(pathPart));
    } catch {
      return all;
    }
    if (!excludedAbs.has(abs)) return all;
    return `${label} (not on this site; see \`docs/${toPosix(relative(docsDir, abs))}\` in the repository)`;
  });
}

export function rewriteOutsideDocsLinks(markdown, { repoRoot, fileDir, repoUrl = REPO_URL, ref = DEFAULT_REF, excludedAbs = new Set() }) {
  const docsDir = resolve(repoRoot, "docs");
  const lines = markdown.split(/\r?\n/);
  let fence = null;
  const out = lines.map((line) => {
    const fm = line.match(/^(\s*)(`{3,}|~{3,})/);
    if (fm) {
      const marker = fm[2];
      if (!fence) {
        fence = { ch: marker[0], len: marker.length };
        return line;
      }
      if (marker[0] === fence.ch && marker.length >= fence.len && /^\s*(?:`{3,}|~{3,})\s*$/.test(line)) {
        fence = null;
        return line;
      }
    }
    if (fence) return line;
    const kept = dropExcludedDocLinks(line, { fileDir, docsDir, excludedAbs });
    return rewriteMarkdownLinksInLine(kept, (target) => repoLinkFor(repoRoot, fileDir, target, repoUrl, ref));
  });
  return out.join("\n");
}

function walkMarkdown(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walkMarkdown(full));
    else if (entry.isFile() && entry.name.endsWith(".md")) out.push(full);
  }
  return out;
}

function stageDocs(root, stageRoot, excludedPaths) {
  rmSync(stageRoot, { recursive: true, force: true });
  const stageDocsDir = join(stageRoot, "docs");
  mkdirSync(stageDocsDir, { recursive: true });
  cpSync(join(root, "docs"), stageDocsDir, { recursive: true });

  // Remove excluded docs from staging so they are never accidentally copied or rendered.
  for (const excl of excludedPaths) {
    rmSync(join(stageDocsDir, excl), { force: true });
    let parent = dirname(join(stageDocsDir, excl));
    while (parent !== stageDocsDir && existsSync(parent) && readdirSync(parent).length === 0) {
      rmSync(parent, { recursive: true, force: true });
      parent = dirname(parent);
    }
  }

  const excludedAbs = new Set(excludedPaths.map((e) => resolve(root, "docs", e)));
  for (const file of walkMarkdown(stageDocsDir)) {
    const rel = toPosix(relative(stageDocsDir, file));
    const origDir = dirname(join(root, "docs", rel));
    const text = readFileSync(file, "utf8");
    const rewritten = rewriteOutsideDocsLinks(text, { repoRoot: root, fileDir: origDir, excludedAbs });
    if (rewritten !== text) {
      writeFileSync(file, rewritten, "utf8");
    }
  }

  // Copy book.toml verbatim (src = "docs", build-dir overridden via --dest-dir).
  cpSync(join(root, "book.toml"), join(stageRoot, "book.toml"));
}

function parseArgs(argv) {
  let root = process.cwd();
  let dest = null;
  let mdbook = "mdbook";
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--root") {
      root = argv[++i];
      if (!root) return { error: "--root requires a directory" };
    } else if (a === "--dest") {
      dest = argv[++i];
      if (!dest) return { error: "--dest requires a directory" };
    } else if (a === "--mdbook") {
      mdbook = argv[++i];
      if (!mdbook) return { error: "--mdbook requires a binary path" };
    } else {
      return { error: `unknown argument: ${a}` };
    }
  }
  const absRoot = resolve(root);
  return {
    root: absRoot,
    dest: dest ? resolve(dest) : join(absRoot, "dist", "docs-site"),
    mdbook,
  };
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
  const preProblems = [
    ...navProblems.map((p) => `[nav] ${p}`),
    ...linkProblems.map((p) => `[source-link] ${p}`),
    ...assetProblems.map((p) => `[asset] ${p}`),
  ];
  if (preProblems.length > 0) {
    for (const p of preProblems) console.error(p);
    console.error(`docs site pre-build check failed (${preProblems.length})`);
    process.exit(1);
  }

  const stageRoot = join(args.root, "dist", ".docs-site-src");
  stageDocs(args.root, stageRoot, excludedPaths);

  rmSync(args.dest, { recursive: true, force: true });
  mkdirSync(args.dest, { recursive: true });

  const ver = spawnSync(args.mdbook, ["--version"], { encoding: "utf8" });
  if (ver.error || ver.status !== 0) {
    console.error(`error: failed to run "${args.mdbook} --version": ${ver.error?.message ?? ver.stderr}`);
    process.exit(1);
  }
  const reported = (ver.stdout || "").trim();
  if (!reported.includes(MDBOOK_VERSION)) {
    console.warn(`warning: expected mdbook v${MDBOOK_VERSION}, got "${reported}"`);
  }

  const build = spawnSync(args.mdbook, ["build", stageRoot, "--dest-dir", args.dest], { encoding: "utf8" });
  if (build.stdout) process.stdout.write(build.stdout);
  if (build.stderr) process.stderr.write(build.stderr);
  const combined = `${build.stdout ?? ""}\n${build.stderr ?? ""}`;
  if (build.error || build.status !== 0) {
    console.error(`error: mdbook build failed (exit ${build.status ?? "error"})`);
    process.exit(1);
  }
  if (/^\s*ERROR\b/m.test(combined)) {
    console.error("error: mdbook logged an ERROR while building (check book.toml and docs/SUMMARY.md)");
    process.exit(1);
  }

  const htmlProblems = checkBuiltHtml(args.dest);
  if (htmlProblems.length > 0) {
    for (const p of htmlProblems) console.error(`[html] ${p}`);
    console.error(`docs site HTML check failed (${htmlProblems.length})`);
    process.exit(1);
  }

  // Clean up staging copy so only the built site remains in dist/.
  rmSync(stageRoot, { recursive: true, force: true });
  console.log(`docs site built and verified: ${args.dest} (${navPaths.length} pages, offline/links ok)`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
