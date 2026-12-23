import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { checkBuiltHtml, checkNav, checkSourceLinks } from "../check-docs-site.mjs";
import { MDBOOK_SHA256, MDBOOK_VERSION, rewriteOutsideDocsLinks } from "../build-docs-site.mjs";

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

function makeTempTree(files) {
  const dir = mkdtempSync(join(tmpdir(), "deskhand-docs-site-"));
  for (const [rel, content] of Object.entries(files)) {
    const full = join(dir, rel);
    mkdirSync(dirname(full), { recursive: true });
    writeFileSync(full, content, "utf8");
  }
  return dir;
}

describe("docs site checks on the repository", () => {
  it("every docs/**/*.md is in SUMMARY.md or explicitly excluded, and source links pass", () => {
    const nav = checkNav(REPO_ROOT);
    assert.deepEqual(nav.problems, []);
    assert.ok(nav.navPaths.includes("tools.md"), "docs/tools.md must remain in nav");
    assert.ok(nav.navPaths.includes("site.md"), "docs/site.md must be in nav");
    const linkProblems = checkSourceLinks(REPO_ROOT, nav.navPaths);
    assert.deepEqual(linkProblems, []);
  });

  it("pins mdBook release version and SHA-256 checksums", () => {
    assert.match(MDBOOK_VERSION, /^\d+\.\d+\.\d+$/);
    const linuxMusl = `mdbook-v${MDBOOK_VERSION}-x86_64-unknown-linux-musl.tar.gz`;
    assert.match(MDBOOK_SHA256[linuxMusl] ?? "", /^[0-9a-f]{64}$/);
  });
});

describe("nav coverage and orphan detection", () => {
  it("passes on a valid minimal tree", () => {
    const dir = makeTempTree({
      "docs/SUMMARY.md": "- [Quick](quickstart.md)\n- [Tools](tools.md)\n",
      "docs/quickstart.md": "# Quick\n\nSee [tools](tools.md#press).\n",
      "docs/tools.md": "# Tools\n\n## press\n",
      "docs/internal.md": "# Internal\n",
      "ci/docs-site-exclude.json": JSON.stringify({
        exclude: [{ path: "internal.md", reason: "Working note." }],
      }),
    });
    try {
      const nav = checkNav(dir);
      assert.deepEqual(nav.problems, []);
      assert.deepEqual(checkSourceLinks(dir, nav.navPaths), []);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("fails on an orphan doc", () => {
    const dir = makeTempTree({
      "docs/SUMMARY.md": "- [Tools](tools.md)\n",
      "docs/tools.md": "# Tools\n",
      "docs/orphan.md": "# Forgotten\n",
      "ci/docs-site-exclude.json": JSON.stringify({ exclude: [] }),
    });
    try {
      const nav = checkNav(dir);
      assert.ok(nav.problems.some((p) => p.includes("orphan.md")));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("fails on stale exclusions, overlaps, empty reasons, and missing tools.md", () => {
    const dir = makeTempTree({
      "docs/SUMMARY.md": "- [Guide](guide.md)\n",
      "docs/guide.md": "# Guide\n",
      "ci/docs-site-exclude.json": JSON.stringify({
        exclude: [
          { path: "ghost.md", reason: "Gone" },
          { path: "guide.md", reason: "  " },
        ],
      }),
    });
    try {
      const nav = checkNav(dir);
      assert.ok(nav.problems.some((p) => p.includes("ghost.md")));
      assert.ok(nav.problems.some((p) => p.includes("both")));
      assert.ok(nav.problems.some((p) => p.includes('missing non-empty "reason"')));
      assert.ok(nav.problems.some((p) => p.includes("tools.md")));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("source link and anchor checks", () => {
  it("catches broken relative links and anchors while ignoring code blocks", () => {
    const dir = makeTempTree({
      "docs/SUMMARY.md": "- [A](a.md)\n- [Tools](tools.md)\n",
      "docs/a.md": [
        "# Page A",
        "```md",
        "[ignored](does-not-exist.md#nope)",
        "```",
        "Inline `[also-ignored](nope.md)` is fine.",
        "Real broken file: [missing](missing.md).",
        "Real broken anchor: [bad](#no-such-heading).",
        "Real ok anchor: [ok](tools.md#real-heading).",
      ].join("\n"),
      "docs/tools.md": "# Tools\n\n## Real heading\n",
      "ci/docs-site-exclude.json": JSON.stringify({ exclude: [] }),
    });
    try {
      const problems = checkSourceLinks(dir, ["a.md", "tools.md"]);
      assert.equal(problems.length, 2, `expected 2 problems, got: ${JSON.stringify(problems)}`);
      assert.ok(problems.some((p) => p.includes("missing.md")));
      assert.ok(problems.some((p) => p.includes("#no-such-heading")));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("rewriteOutsideDocsLinks", () => {
  it("rewrites ../ links leaving docs/ to GitHub blob/tree URLs and preserves code", () => {
    const dir = makeTempTree({
      "docs/benchmark.md": "# Bench\n",
      "bench/results.json": "{}\n",
      "recipes/README.md": "# Recipes\n",
    });
    try {
      const md = [
        "See [`bench/results.json`](../bench/results.json) and [dir](../recipes).",
        "Keep [local](benchmark.md#bench) and [ext](https://example.com).",
        "```md",
        "Keep code [x](../bench/results.json).",
        "```",
      ].join("\n");
      const out = rewriteOutsideDocsLinks(md, {
        repoRoot: dir,
        fileDir: join(dir, "docs"),
        repoUrl: "https://github.com/example/repo",
        ref: "main",
      });
      assert.ok(out.includes("[`bench/results.json`](https://github.com/example/repo/blob/main/bench/results.json)"));
      assert.ok(out.includes("[dir](https://github.com/example/repo/tree/main/recipes)"));
      assert.ok(out.includes("[local](benchmark.md#bench)"));
      assert.ok(out.includes("[ext](https://example.com)"));
      assert.ok(out.includes("Keep code [x](../bench/results.json)."));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("built HTML offline and link checks", () => {
  it("passes on clean self-contained HTML", () => {
    const dir = makeTempTree({
      "index.html": '<html><head><link rel="stylesheet" href="css/site.css"></head><body><h1 id="hi">Hi</h1><a href="tools.html#press">press</a><img src="assets/logo.svg"></body></html>',
      "tools.html": '<html><body><h2 id="press">press</h2><a href="https://example.com">external plain link ok</a></body></html>',
      "css/site.css": '@font-face { font-family: "Local"; src: url("../fonts/local.woff2"); }',
      "fonts/local.woff2": "fake",
      "assets/logo.svg": '<svg xmlns="http://www.w3.org/2000/svg"></svg>',
    });
    try {
      assert.deepEqual(checkBuiltHtml(dir), []);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("rejects external JS, CSS, fonts, images, analytics, broken anchors, and ../ escapes", () => {
    const dir = makeTempTree({
      "index.html": [
        "<html><head>",
        '<link rel="stylesheet" href="https://fonts.googleapis.com/css?family=Inter">',
        '<script src="https://cdn.example/app.js"></script>',
        '<script>gtag("config", "G-123");</script>',
        "</head><body>",
        '<img src="https://cdn.example/pic.png">',
        '<a href="../outside.html">escape</a>',
        '<a href="tools.html#missing">bad anchor</a>',
        "</body></html>",
      ].join("\n"),
      "tools.html": "<html><body><h2 id=\"ok\">ok</h2></body></html>",
      "css/bad.css": '@import url("https://fonts.googleapis.com/css2?family=Roboto");',
    });
    try {
      const problems = checkBuiltHtml(dir);
      assert.ok(problems.some((p) => p.includes("fonts.googleapis.com") && p.includes("link")));
      assert.ok(problems.some((p) => p.includes("script") && p.includes("cdn.example")));
      assert.ok(problems.some((p) => p.includes("analytics snippet")));
      assert.ok(problems.some((p) => p.includes("img") && p.includes("cdn.example")));
      assert.ok(problems.some((p) => p.includes("escapes built site directory")));
      assert.ok(problems.some((p) => p.includes("#missing")));
      assert.ok(problems.some((p) => p.includes("@import")));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("deploy workflow safety", () => {
  it("docs-deploy.yml is workflow_dispatch only and requires confirm == 'deploy'", () => {
    const yml = readFileSync(join(REPO_ROOT, ".github/workflows/docs-deploy.yml"), "utf8");
    assert.match(yml, /\bworkflow_dispatch:/);
    assert.doesNotMatch(yml, /^\s*(?:push|pull_request|schedule):/m);
    assert.match(yml, /\bconfirm:/);
    assert.match(yml, /inputs\.confirm == 'deploy'/);
  });
});
