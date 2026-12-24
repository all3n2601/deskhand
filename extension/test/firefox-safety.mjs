// The Firefox end-to-end test (firefox.mjs) must never start the person's own browser by itself, and never put the native-messaging
// manifest in the person's real home unless told to. This checks firefox-home.mjs, which makes those decisions, with no browser and
// no daemon: plain Node, temporary directories only, and a fake `deskhand` that records how it was run.
//   node extension/test/firefox-safety.mjs   -> exit 0 pass, 1 fail
import { chmodSync, existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { REAL_HOME_FLAG, MANIFEST, planHome, assertWritable, isInside, manifestDirsFor, resolveReal, browserCandidates, processEnvs, installManifests } from "./firefox-home.mjs";

const here = dirname(fileURLToPath(import.meta.url));
let bad = 0;
const check = (n, ok, extra = "") => { console.log(`${ok ? "ok  " : "FAIL"} ${n}${ok ? "" : "  " + extra}`); if (!ok) bad++; };
const throws = (f, re) => { try { f(); return false; } catch (e) { return re.test(e.message); } };

// a pretend real home and a work directory beside it (not inside), both under a fresh temporary directory
const t = resolveReal(mkdtempSync(join(tmpdir(), "dhffsafe-")));
const home = join(t, "RealHome");
const work = join(t, "work");
mkdirSync(home); mkdirSync(work);
const env0 = { HOME: home, PATH: "/bin" };

// ---- 1. the browser is only ever one the person names ----
check("macOS with no argument and no variable: no browser at all (never an installed app)", browserCandidates({ platform: "darwin", env: {} }).length === 0);
check("macOS ignores what is on the PATH too", browserCandidates({ platform: "darwin", env: {}, onPath: () => "/usr/local/bin/firefox" }).length === 0);
const every = [browserCandidates({ platform: "darwin", env: {} }), browserCandidates({ platform: "linux", env: {}, onPath: () => "/usr/bin/firefox" })].flat();
check("no default candidate is a .app bundle", every.every((p) => !/\.app(\/|$)/.test(p)), JSON.stringify(every));
check("an argument, FIREFOX_BIN and DESKHAND_FIREFOX are tried, in that order", JSON.stringify(browserCandidates({ platform: "darwin", arg: "/a/zen", env: { FIREFOX_BIN: "/b/ff", DESKHAND_FIREFOX: "/c/ff" } })) === JSON.stringify(["/a/zen", "/b/ff", "/c/ff"]));
check("Linux (CI) adds `firefox` from the PATH after what was named", JSON.stringify(browserCandidates({ platform: "linux", env: { FIREFOX_BIN: "/b/ff" }, onPath: (n) => (n === "firefox" ? "/usr/bin/firefox" : "") })) === JSON.stringify(["/b/ff", "/usr/bin/firefox"]));

// ---- 2. the default plan: a throwaway HOME ----
for (const platform of ["linux", "darwin"]) {
  const p = planHome({ platform, work, home, env: env0 });
  check(`${platform}: by default HOME is a throwaway one inside the work directory`, p.real === false && p.home === join(work, "home") && p.env.HOME === p.home, JSON.stringify(p));
  check(`${platform}: every manifest directory is inside the throwaway HOME and none inside the real one`, p.manifestDirs.length > 0 && p.manifestDirs.every((d) => isInside(d, p.home) && !isInside(d, home)), JSON.stringify(p.manifestDirs));
  check(`${platform}: the rest of the environment is kept`, p.env.PATH === "/bin");
  // every process firefox.mjs starts gets its environment from processEnvs: each must be in the throwaway HOME
  const envs = processEnvs(p, { bridge: join(work, "b.sock") });
  const inHome = (e) => e.HOME === p.home && ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME"].every((k) => isInside(e[k], p.home)) && (platform !== "darwin" || e.CFFIXED_USER_HOME === p.home);
  check(`${platform}: the install, daemon, browser, MCP client and doctor all run in the throwaway HOME`, ["install", "daemon", "browser", "mcp", "doctor"].every((k) => envs[k] && inHome(envs[k])), JSON.stringify(envs));
  check(`${platform}: the browser is told the private bridge and runs headless`, envs.browser.DESKHAND_BRIDGE === join(work, "b.sock") && envs.browser.MOZ_HEADLESS === "1");
  check(`${platform}: writing to a plan directory is allowed`, !throws(() => assertWritable(p, p.manifestDirs[0]), /./));
  check(`${platform}: writing to the real home's Mozilla directory is refused`, throws(() => assertWritable(p, manifestDirsFor(platform, home)[0]), /refusing/));
}
check("linux: Firefox's ~/.mozilla and the XDG ~/.config/mozilla directories are both covered", JSON.stringify(manifestDirsFor("linux", "/h")) === JSON.stringify(["/h/.mozilla/native-messaging-hosts", "/h/.config/mozilla/native-messaging-hosts"]));
check("darwin: the macOS Mozilla directory", JSON.stringify(manifestDirsFor("darwin", "/h")) === JSON.stringify(["/h/Library/Application Support/Mozilla/NativeMessagingHosts"]));
check("windows is refused (a registry key, not a directory)", throws(() => manifestDirsFor("win32", "/h"), /unsupported/));

// ---- 3. a work directory that reaches a home, however it is written, is refused ----
const inside = join(home, "tmp", "w");
mkdirSync(inside, { recursive: true });
check("a work directory inside the real home is refused", throws(() => planHome({ platform: "linux", work: inside, home, env: {} }), /refusing to run/));
const link = join(t, "link");
symlinkSync(join(home, "tmp"), link);
check("... through a symlink", throws(() => planHome({ platform: "linux", work: join(link, "w"), home, env: {} }), /refusing to run/));
check("... written with `..`", throws(() => planHome({ platform: "darwin", work: join(work, "..", "RealHome", "x"), home, env: {} }), /refusing to run/));
const dangling = join(t, "dangling");
symlinkSync(join(home, "not-yet", "deeper"), dangling); // its target does not exist: a write through it would still land in the home
check("... through a dangling symlink (its target does not exist yet)", throws(() => planHome({ platform: "linux", work: join(dangling, "w"), home, env: {} }), /refusing to run/));
check("a dangling symlink resolves to where it points", resolveReal(join(dangling, "x")) === join(resolveReal(home), "not-yet", "deeper", "x"), resolveReal(join(dangling, "x")));
const loopA = join(t, "loopA"), loopB = join(t, "loopB");
symlinkSync(loopB, loopA); symlinkSync(loopA, loopB);
check("a loop of symlinks fails closed", throws(() => planHome({ platform: "linux", work: join(loopA, "w"), home, env: {} }), /too many symlinks/));
check("macOS: a path that differs from the home only in letter case is refused", throws(() => planHome({ platform: "darwin", work: join(t, "realhome", "w"), home, env: {} }), /refusing to run/));
const other = join(t, "envhome");
mkdirSync(join(other, "w"), { recursive: true });
check("a work directory inside the $HOME the test was started with (when it differs from the user database's) is refused", throws(() => planHome({ platform: "linux", work: join(other, "w"), home, env: { HOME: other } }), /refusing to run/));
check("a relative work directory is refused", throws(() => planHome({ platform: "linux", work: "rel/w", home, env: {} }), /absolute/));
check("an empty real home fails closed (the guard does not stand down)", throws(() => planHome({ platform: "linux", work, home: "", env: {} }), /cannot tell the real home/));
check("a relative real home fails closed", throws(() => planHome({ platform: "linux", work, home: "relhome", env: {} }), /cannot tell the real home/));

// ---- 4. installing, with a fake deskhand that records its environment and arguments ----
const fakeDir = join(t, "fakebin");
mkdirSync(fakeDir);
const record = join(t, "record.txt");
const fake = join(fakeDir, "deskhand");
writeFileSync(fake, `#!/bin/sh
printf 'HOME=%s ARGS=%s\\n' "$HOME" "$*" >> '${record}'
dir=""; prev=""
for a in "$@"; do [ "$prev" = "--dir" ] && dir="$a"; prev="$a"; done
case "$2" in
  install) mkdir -p "$dir" && echo '{}' > "$dir/${MANIFEST}" ;;
  uninstall) rm -f "$dir/${MANIFEST}" ;;
esac
`);
chmodSync(fake, 0o755);
const runs = () => (existsSync(record) ? readFileSync(record, "utf8").trim().split("\n").filter(Boolean) : []);
const realMoz = manifestDirsFor("linux", home);
{
  const p = planHome({ platform: "linux", work, home, env: env0 });
  const envs = processEnvs(p, { bridge: join(work, "b.sock") });
  const done = installManifests(p, { deskhand: fake, hostDir: join(work, "host"), env: envs.install });
  check("throwaway: deskhand browser install ran once, with the throwaway HOME, into the plan's first directory", runs().length === 1 && runs()[0].startsWith(`HOME=${p.home} `) && runs()[0].includes(`--dir ${p.manifestDirs[0]}`), runs().join(" | "));
  check("throwaway: the manifest is in every plan directory", p.manifestDirs.every((d) => existsSync(join(d, MANIFEST))));
  check("throwaway: nothing was written in the real home", realMoz.every((d) => !existsSync(d)) && !existsSync(join(home, ".mozilla")));
  check("throwaway: nothing to undo but the work directory", done.usedExisting === false && (done.cleanup(), runs().length === 1));
  // a plan someone broke (a manifest directory pointed into the real home) is refused before anything runs
  const broken = { ...p, manifestDirs: [realMoz[0], ...p.manifestDirs.slice(1)] };
  check("a plan whose manifest directory is in the real home is refused before deskhand runs", throws(() => installManifests(broken, { deskhand: fake, hostDir: join(work, "host"), env: envs.install }), /refusing to write/) && runs().length === 1 && !existsSync(realMoz[0]));
}
{
  const r = planHome({ platform: "linux", work, home, useRealHome: true, env: env0 });
  check(`with ${REAL_HOME_FLAG} the real home is used, on purpose`, r.real === true && r.manifestDirs[0] === realMoz[0] && r.env.HOME === home, JSON.stringify(r));
  const before = runs().length;
  const done = installManifests(r, { deskhand: fake, hostDir: join(work, "host"), env: processEnvs(r, { bridge: "/x" }).install });
  check(`with ${REAL_HOME_FLAG} and no manifest there: installed in the real directory`, existsSync(join(realMoz[0], MANIFEST)) && done.usedExisting === false && runs().length === before + 1);
  done.cleanup();
  check(`with ${REAL_HOME_FLAG}: removed again at the end`, !existsSync(join(realMoz[0], MANIFEST)) && runs().at(-1).includes("uninstall"));
  mkdirSync(realMoz[0], { recursive: true }); writeFileSync(join(realMoz[0], MANIFEST), "mine");
  const n = runs().length;
  const kept = installManifests(r, { deskhand: fake, hostDir: join(work, "host"), env: r.env });
  kept.cleanup();
  check(`with ${REAL_HOME_FLAG} and a manifest already there: used and left as it was, deskhand not run`, kept.usedExisting === true && runs().length === n && readFileSync(join(realMoz[0], MANIFEST), "utf8") === "mine");
  check(`with ${REAL_HOME_FLAG} a directory outside the plan is still refused`, throws(() => assertWritable(r, join(t, "elsewhere")), /not a directory of this test's plan/));
}

// ---- 5. secondary: firefox.mjs takes all of the above from firefox-home.mjs rather than deciding for itself ----
const src = readFileSync(resolve(here, "firefox.mjs"), "utf8");
check("(source) firefox.mjs never calls homedir(), and names no .app bundle as a candidate", !/\bhomedir\s*\(/.test(src) && !/["']\/Applications\/[^"']*\.app\/Contents/.test(src));
check("(source) firefox.mjs uses browserCandidates, planHome, processEnvs and installManifests", ["browserCandidates(", "planHome(", "processEnvs(", "installManifests("].every((f) => src.includes(f)));
check("(source) every process firefox.mjs starts takes its env from processEnvs", !/env: plan\.env/.test(src) && (src.match(/env: envs\.(daemon|browser|mcp|doctor|install)/g) ?? []).length >= 5);

rmSync(t, { recursive: true, force: true });
process.exit(bad ? 1 : 0);
