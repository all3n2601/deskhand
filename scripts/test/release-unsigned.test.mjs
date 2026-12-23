// Tests for the Windows half of scripts/release-unsigned.sh, in particular DESKHAND_WINDOWS_SIGNED:
//   node --test scripts/test/*.test.mjs
// The script is written for the GNU tools of a Linux runner (touch -d @epoch, tar --sort), so these run on Linux
// (CI's node-scripts job) and are skipped elsewhere. Each test makes a tiny git repository holding a copy of the script
// and fake PE32+ files, so the real tree and its dist/ are never touched. The fake .exe files are headers only:
// they are enough for `file` and for the certificate-table check, and nothing runs them.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync, copyFileSync, readdirSync, rmSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const here = dirname(fileURLToPath(import.meta.url));
const script = resolve(here, "../release-unsigned.sh");
// DESKHAND_ALLOW_NON_LINUX=1 runs them anyway, for a machine whose PATH has GNU tools (or shims for them).
const skip = process.platform === "linux" || process.env.DESKHAND_ALLOW_NON_LINUX === "1" ? false : "release-unsigned.sh needs the GNU tools of Linux";

// A minimal PE32+ x86-64 console executable header; `cert` gives it a non-empty certificate table, where
// Authenticode keeps its signature (data directory 4).
function fakePe({ cert = false } = {}) {
  const b = Buffer.alloc(1024);
  b.write("MZ", 0, "latin1");
  b.writeUInt32LE(0x80, 0x3c);
  b.write("PE\0\0", 0x80, "latin1");
  b.writeUInt16LE(0x8664, 0x84); // machine: x86-64
  b.writeUInt16LE(1, 0x86); // sections
  b.writeUInt16LE(240, 0x94); // size of the optional header
  b.writeUInt16LE(0x22, 0x96); // executable, large address aware
  const opt = 0x98;
  b.writeUInt16LE(0x20b, opt); // PE32+
  b.writeUInt16LE(3, opt + 68); // console subsystem
  b.writeUInt32LE(16, opt + 108); // data directories
  if (cert) { b.writeUInt32LE(0x300, opt + 112 + 32); b.writeUInt32LE(0x100, opt + 112 + 36); }
  b.write(".text", opt + 240, "latin1");
  return b;
}

function repo(files) {
  const dir = mkdtempSync(join(tmpdir(), "dh-relunsigned-"));
  mkdirSync(join(dir, "scripts"));
  copyFileSync(script, join(dir, "scripts/release-unsigned.sh"));
  mkdirSync(join(dir, "crates/cli"), { recursive: true });
  writeFileSync(join(dir, "crates/cli/Cargo.toml"), '[package]\nname = "deskhand-cli"\nversion = "1.2.3"\n');
  writeFileSync(join(dir, "LICENSE"), "licence\n");
  writeFileSync(join(dir, "NOTICE"), "notice\n");
  mkdirSync(join(dir, "dist/stage"), { recursive: true });
  for (const [name, buf] of Object.entries(files)) writeFileSync(join(dir, "dist/stage", name), buf);
  const git = (...a) => spawnSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.invalid", ...a], { cwd: dir });
  git("init", "-q"); git("add", "."); git("commit", "-q", "-m", "fixture");
  return dir;
}

const run = (dir, args, env = {}) => spawnSync("bash", ["scripts/release-unsigned.sh", ...args], { cwd: dir, encoding: "utf8", env: { ...process.env, DESKHAND_WINDOWS_SIGNED: "", ...env } });
const dist = (dir) => readdirSync(join(dir, "dist")).filter((f) => f !== "stage").sort();
const unzipList = (dir, zip) => spawnSync("unzip", ["-Z1", join(dir, "dist", zip)], { encoding: "utf8" }).stdout.trim().split("\n").sort();
const withRepo = (files, fn) => { const dir = repo(files); try { return fn(dir); } finally { rmSync(dir, { recursive: true, force: true }); } };
const exes = (opts) => ({ "deskhand.exe": fakePe(opts), "deskhand-browser-host.exe": fakePe(opts) });

test("without DESKHAND_WINDOWS_SIGNED the Windows zip is named unsigned and says so", { skip }, () => {
  withRepo(exes(), (dir) => {
    const r = run(dir, ["windows", "package"]);
    assert.equal(r.status, 0, r.stderr);
    assert.deepEqual(dist(dir), ["deskhand-1.2.3-windows-x86_64-unsigned.zip", "deskhand-1.2.3-windows-x86_64-unsigned.zip.sha256"]);
    const files = unzipList(dir, "deskhand-1.2.3-windows-x86_64-unsigned.zip");
    assert.ok(files.includes("deskhand-1.2.3-windows-x86_64-unsigned/UNSIGNED.txt"), files.join("\n"));
    assert.ok(!files.some((f) => f.endsWith("SIGNED.txt") && !f.endsWith("UNSIGNED.txt")));
  });
});

test("signed .exe files are packed under the signed name with SIGNED.txt, and the checksum file matches", { skip }, () => {
  withRepo(exes({ cert: true }), (dir) => {
    const r = run(dir, ["windows", "package"], { DESKHAND_WINDOWS_SIGNED: "1" });
    assert.equal(r.status, 0, r.stderr);
    assert.deepEqual(dist(dir), ["deskhand-1.2.3-windows-x86_64.zip", "deskhand-1.2.3-windows-x86_64.zip.sha256"]);
    const files = unzipList(dir, "deskhand-1.2.3-windows-x86_64.zip");
    assert.deepEqual(files, ["deskhand-1.2.3-windows-x86_64/LICENSE", "deskhand-1.2.3-windows-x86_64/NOTICE", "deskhand-1.2.3-windows-x86_64/SIGNED.txt", "deskhand-1.2.3-windows-x86_64/deskhand-browser-host.exe", "deskhand-1.2.3-windows-x86_64/deskhand.exe"]);
    const sum = spawnSync("sha256sum", ["-c", "deskhand-1.2.3-windows-x86_64.zip.sha256"], { cwd: join(dir, "dist"), encoding: "utf8" });
    assert.equal(sum.status, 0, sum.stderr);
  });
});

test("DESKHAND_WINDOWS_SIGNED=1 refuses .exe files that carry no certificate table, naming the file", { skip }, () => {
  withRepo({ "deskhand.exe": fakePe({ cert: true }), "deskhand-browser-host.exe": fakePe() }, (dir) => {
    const r = run(dir, ["windows", "package"], { DESKHAND_WINDOWS_SIGNED: "1" });
    assert.notEqual(r.status, 0);
    assert.match(r.stderr, /deskhand-browser-host\.exe carries no Authenticode signature/);
    assert.deepEqual(dist(dir), []);
  });
});

test("signed files are not mistaken for unsigned ones: without the variable a signed pair is still packed unsigned", { skip }, () => {
  withRepo(exes({ cert: true }), (dir) => {
    const r = run(dir, ["windows", "package"]);
    assert.equal(r.status, 0, r.stderr);
    assert.ok(existsSync(join(dir, "dist/deskhand-1.2.3-windows-x86_64-unsigned.zip")));
  });
});

test("a later run removes the other name's stale zip", { skip }, () => {
  withRepo(exes({ cert: true }), (dir) => {
    assert.equal(run(dir, ["windows", "package"]).status, 0);
    assert.equal(run(dir, ["windows", "package"], { DESKHAND_WINDOWS_SIGNED: "1" }).status, 0);
    assert.deepEqual(dist(dir), ["deskhand-1.2.3-windows-x86_64.zip", "deskhand-1.2.3-windows-x86_64.zip.sha256"]);
  });
});

test("DESKHAND_WINDOWS_SIGNED is refused for linux and for any value but 1", { skip }, () => {
  withRepo(exes(), (dir) => {
    for (const [args, value, why] of [[["linux", "package"], "1", /windows package only/], [["windows", "package"], "yes", /must be 1 or unset/]]) {
      const r = run(dir, args, { DESKHAND_WINDOWS_SIGNED: value });
      assert.equal(r.status, 2, r.stderr);
      assert.match(r.stderr, why);
    }
  });
});
