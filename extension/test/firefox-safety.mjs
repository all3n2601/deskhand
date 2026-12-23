// The Firefox end-to-end test (firefox.mjs) must never put the native-messaging manifest in the person's real home unless told
// to. This checks the plan it makes (firefox-home.mjs) with no browser and no daemon: plain Node, temporary directories only.
//   node extension/test/firefox-safety.mjs   -> exit 0 pass, 1 fail
import { mkdtempSync, mkdirSync, readFileSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { REAL_HOME_FLAG, planHome, assertWritable, isInside, manifestDirsFor, resolveReal } from "./firefox-home.mjs";

const here = dirname(fileURLToPath(import.meta.url));
let bad = 0;
const check = (n, ok, extra = "") => { console.log(`${ok ? "ok  " : "FAIL"} ${n}${ok ? "" : "  " + extra}`); if (!ok) bad++; };
const throws = (f, re) => { try { f(); return false; } catch (e) { return re.test(e.message); } };

// a pretend real home and a work directory beside it (not inside), both under a fresh temporary directory
const t = resolveReal(mkdtempSync(join(tmpdir(), "dhffsafe-")));
const home = join(t, "realhome");
const work = join(t, "work");
mkdirSync(home); mkdirSync(work);

for (const platform of ["linux", "darwin"]) {
  const p = planHome({ platform, work, home, env: { HOME: home, PATH: "/bin" } });
  check(`${platform}: by default HOME is a throwaway one inside the work directory`, p.real === false && p.home === join(work, "home") && p.env.HOME === p.home, JSON.stringify(p));
  check(`${platform}: every manifest directory is inside the throwaway HOME and none inside the real one`, p.manifestDirs.length > 0 && p.manifestDirs.every((d) => isInside(d, p.home) && !isInside(d, home)), JSON.stringify(p.manifestDirs));
  check(`${platform}: the XDG directories follow the throwaway HOME`, ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME"].every((k) => isInside(p.env[k], p.home)), JSON.stringify(p.env));
  check(`${platform}: the rest of the environment is kept`, p.env.PATH === "/bin");
  check(`${platform}: writing to a plan directory is allowed`, !throws(() => assertWritable(p, p.manifestDirs[0], home), /./));
  check(`${platform}: writing to the real home's Mozilla directory is refused`, throws(() => assertWritable(p, manifestDirsFor(platform, home)[0], home), /refusing/));
}
check("darwin: CFFIXED_USER_HOME is set to the throwaway HOME too", planHome({ platform: "darwin", work, home, env: {} }).env.CFFIXED_USER_HOME === join(work, "home"));
check("linux: Firefox's ~/.mozilla and the XDG ~/.config/mozilla directories are both covered", JSON.stringify(manifestDirsFor("linux", "/h")) === JSON.stringify(["/h/.mozilla/native-messaging-hosts", "/h/.config/mozilla/native-messaging-hosts"]));
check("darwin: the macOS Mozilla directory", JSON.stringify(manifestDirsFor("darwin", "/h")) === JSON.stringify(["/h/Library/Application Support/Mozilla/NativeMessagingHosts"]));
check("windows is refused (a registry key, not a directory)", throws(() => manifestDirsFor("win32", "/h"), /unsupported/));

// a work directory inside the real home would put the throwaway manifest there too: refused without the flag
const inside = join(home, "tmp", "w");
mkdirSync(inside, { recursive: true });
check("a work directory inside the real home is refused", throws(() => planHome({ platform: "linux", work: inside, home }), /refusing to run/));
// ... and so is one that only reaches it through a symlink, or a `..`
const link = join(t, "link");
symlinkSync(join(home, "tmp"), link);
check("a work directory that is a symlink into the real home is refused", throws(() => planHome({ platform: "linux", work: join(link, "w"), home }), /refusing to run/));
check("a work directory written with `..` into the real home is refused", throws(() => planHome({ platform: "darwin", work: join(work, "..", "realhome", "x"), home }), /refusing to run/));
check("a relative work directory is refused", throws(() => planHome({ platform: "linux", work: "rel/w", home }), /absolute/));

// the explicit flag is the only way to use the real home
const r = planHome({ platform: "darwin", work, home, useRealHome: true, env: { HOME: home } });
check(`with ${REAL_HOME_FLAG} the real home is used, on purpose`, r.real === true && r.manifestDirs[0] === join(home, "Library/Application Support/Mozilla/NativeMessagingHosts") && r.env.HOME === home && !("CFFIXED_USER_HOME" in r.env), JSON.stringify(r));
check(`with ${REAL_HOME_FLAG} writing the real directory is allowed`, !throws(() => assertWritable(r, r.manifestDirs[0], home), /./));
check(`with ${REAL_HOME_FLAG} a directory outside the plan is still refused`, throws(() => assertWritable(r, join(t, "elsewhere"), home), /not a directory of this test's plan/));

// firefox.mjs itself: it must take its home from the plan, never from os.homedir(), and must name the flag it documents
const src = readFileSync(resolve(here, "firefox.mjs"), "utf8");
check("firefox.mjs never calls homedir() (the real home comes only from firefox-home.mjs)", !/\bhomedir\s*\(/.test(src));
check("firefox.mjs plans its HOME and checks every manifest directory before writing it", /planHome\(/.test(src) && (src.match(/assertWritable\(/g) ?? []).length >= 3);
check("firefox.mjs runs the browser, daemon, host install and MCP client with the plan's environment", (src.match(/env: plan\.env|env: \{ \.\.\.plan\.env|env: installEnv/g) ?? []).length >= 5);

rmSync(t, { recursive: true, force: true });
process.exit(bad ? 1 : 0);
