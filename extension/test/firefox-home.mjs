// Where the Firefox end-to-end test (firefox.mjs) finds its browser, where it puts the native-messaging host manifest, the
// environment every process it starts gets, and the guard that keeps the manifest out of the person's real home. Nothing runs on
// import: firefox.mjs uses it, and firefox-safety.mjs tests it with no browser and no daemon.
//
// Firefox and Firefox-based browsers (Zen) find a native-messaging host through a JSON manifest in a per-user directory:
//   macOS  <home>/Library/Application Support/Mozilla/NativeMessagingHosts
//   Linux  <home>/.mozilla/native-messaging-hosts   (and, for a profile that uses the XDG layout, <XDG_CONFIG_HOME>/mozilla/...)
// On Linux Firefox takes <home> from $HOME, so a throwaway HOME is a throwaway manifest directory. The default here is always a
// throwaway HOME inside the test's own work directory; the person's real home is used only when the caller says so explicitly
// (`--i-know-real-home` in firefox.mjs). Any other plan whose work or manifest directory resolves inside the real home (the one in
// the user database, or the $HOME the test was started with) is refused: symlinks (dangling ones too), `..` and, on macOS, a
// difference only in letter case included. When the real home cannot be told, the guard refuses rather than standing down.
import { copyFileSync, existsSync, lstatSync, mkdirSync, readlinkSync, realpathSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { userInfo } from "node:os";
import { dirname, isAbsolute, join, relative, resolve, sep, basename } from "node:path";

export const REAL_HOME_FLAG = "--i-know-real-home";
export const MANIFEST = "dev.deskhand.engine.json";

// The person's real home, from the user database: not $HOME, which a caller (or this test) may have changed. No answer is an error:
// a guard with nothing to compare against would allow everything.
export function realHome() {
  let h = "";
  try { h = userInfo().homedir ?? ""; } catch { /* no entry */ }
  if (!h || !isAbsolute(h)) throw new Error("refusing to run: cannot tell the real home directory from the user database");
  return h;
}

// Which browser binaries to try, in order. Only what the person names: an argument, FIREFOX_BIN, DESKHAND_FIREFOX; and, on Linux
// (CI), `firefox` on the PATH. Never an installed macOS app by default: a bare run must not start the person's own Firefox or Zen.
export function browserCandidates({ platform, arg, env = process.env, onPath = () => "" }) {
  const named = [arg, env.FIREFOX_BIN, env.DESKHAND_FIREFOX].filter(Boolean);
  if (platform === "linux") { const p = onPath("firefox"); if (p) named.push(p); }
  return named;
}

// The directories Firefox reads user-level host manifests from, for a given home.
export function manifestDirsFor(platform, home) {
  if (platform === "darwin") return [join(home, "Library/Application Support/Mozilla/NativeMessagingHosts")];
  if (platform === "linux") return [join(home, ".mozilla/native-messaging-hosts"), join(home, ".config/mozilla/native-messaging-hosts")];
  throw new Error(`unsupported platform ${platform}: Firefox on Windows reads a registry key, which this test does not write`);
}

const MAX_LINKS = 40;
// `p` made absolute with every symlink on it followed, dangling ones included (a link whose target does not exist yet still says
// where a write through it would land), with the OS's own spelling of every part that exists (realpathSync.native: on a
// case-insensitive volume /users/x becomes /Users/x). A loop of links, or one that cannot be read, is an error: fail closed.
export function resolveReal(p, depth = 0) {
  if (depth > MAX_LINKS) throw new Error(`refusing to run: too many symlinks resolving ${p}`);
  const abs = resolve(p);
  // the longest prefix that is really there (lstat: a dangling link is there, as a link)
  let cur = abs;
  const rest = [];
  for (;;) {
    let st = null;
    try { st = lstatSync(cur); } catch { /* not there */ }
    if (st) {
      if (st.isSymbolicLink() && !existsSync(cur)) {
        // dangling: follow its target by hand, then the rest of the path from there
        let target;
        try { target = readlinkSync(cur); } catch (e) { throw new Error(`refusing to run: cannot read the symlink ${cur}: ${e.message}`); }
        return resolveReal(join(resolve(dirname(cur), target), ...rest), depth + 1);
      }
      break;
    }
    const up = dirname(cur);
    if (up === cur) break;
    rest.unshift(basename(cur));
    cur = up;
  }
  let real;
  try { real = realpathSync.native(cur); } catch (e) { throw new Error(`refusing to run: cannot resolve ${cur}: ${e.message}`); }
  return rest.length ? join(real, ...rest) : real;
}

// Whether `child` is `parent` or inside it, after both are resolved. `fold`: compare ignoring letter case (macOS volumes are
// case-insensitive by default, and the parts that do not exist yet have no spelling of the OS's to take).
export function isInside(child, parent, fold = false) {
  if (!parent) throw new Error("refusing to run: no directory to compare against");
  let c = resolveReal(child), p = resolveReal(parent);
  if (fold) { c = c.toLowerCase(); p = p.toLowerCase(); }
  const rel = relative(p, c);
  return rel === "" || (!rel.startsWith(".." + sep) && rel !== ".." && !isAbsolute(rel));
}

// The homes a throwaway plan must keep out of: the user database's, and the $HOME this test was started with if it differs.
function guardedHomes(home, envHome) {
  return [...new Set([home, envHome].filter((h) => typeof h === "string" && h !== "" && isAbsolute(h)))];
}

// The plan: which HOME the browser (and the daemon, the host and `deskhand browser install`) run with, where the manifest goes,
// and the environment to give them. Throws if a work or manifest directory would land inside a guarded home without `useRealHome`.
//   work          the test's private work directory (the throwaway HOME is <work>/home)
//   useRealHome   the caller passed REAL_HOME_FLAG: the manifest goes into the real home (the old behaviour, for Zen on macOS)
//   home          the real home (default: the user database's; empty or relative is refused)
//   env           the environment the test was started with (its HOME is guarded too)
export function planHome({ platform, work, useRealHome = false, home, env = process.env }) {
  if (home === undefined) home = realHome();
  if (!home || !isAbsolute(home)) throw new Error("refusing to run: cannot tell the real home directory");
  if (!work || !isAbsolute(work)) throw new Error("the work directory must be an absolute path");
  const fold = platform === "darwin";
  const guarded = guardedHomes(home, env.HOME);
  if (useRealHome) return { home, real: true, fold, guarded, manifestDirs: manifestDirsFor(platform, home), env: { ...env } };
  for (const g of guarded) {
    if (isInside(work, g, fold)) {
      throw new Error(`refusing to run: the work directory ${work} is inside the home ${g}, so the throwaway native-messaging manifest would be too; ` +
        `set TMPDIR outside your home, or pass ${REAL_HOME_FLAG} to use the real home on purpose`);
    }
  }
  const throwaway = join(work, "home");
  const manifestDirs = manifestDirsFor(platform, throwaway);
  for (const d of manifestDirs) for (const g of guarded) {
    if (isInside(d, g, fold)) throw new Error(`refusing to run: the manifest directory ${d} resolves inside the home ${g}; pass ${REAL_HOME_FLAG} to allow that`);
  }
  const fake = {
    HOME: throwaway,
    XDG_CONFIG_HOME: join(throwaway, ".config"),
    XDG_DATA_HOME: join(throwaway, ".local/share"),
    XDG_CACHE_HOME: join(throwaway, ".cache"),
    XDG_STATE_HOME: join(throwaway, ".local/state"),
  };
  // macOS Cocoa reads its home from the user database, not $HOME; CFFIXED_USER_HOME is how one process is given another.
  // Whether a given Firefox build honours it for the manifest directory is not known here: if it does not, the extension never
  // connects (or the own-host check fails) and the test says so. The script itself writes nothing in the real home either way.
  if (platform === "darwin") fake.CFFIXED_USER_HOME = throwaway;
  return { home: throwaway, real: false, fold, guarded, manifestDirs, env: { ...env, ...fake } };
}

// The environment of each process firefox.mjs starts. One place, so the test can check every one of them runs in the plan's HOME.
export function processEnvs(plan, { bridge }) {
  return {
    install: { ...plan.env },
    daemon: { ...plan.env },
    browser: { ...plan.env, MOZ_HEADLESS: "1", DESKHAND_BRIDGE: bridge },
    mcp: { ...plan.env },
    doctor: { ...plan.env },
  };
}

// The last line of defence, run just before writing: the directory about to receive a manifest must be one of the plan's, and
// (unless the plan is the real home, on purpose) outside every guarded home.
export function assertWritable(plan, dir) {
  const same = (a, b) => (plan.fold ? resolveReal(a).toLowerCase() === resolveReal(b).toLowerCase() : resolveReal(a) === resolveReal(b));
  if (!plan.manifestDirs.some((d) => same(d, dir))) throw new Error(`refusing to write ${dir}: not a directory of this test's plan`);
  if (!plan.real) for (const g of plan.guarded) if (isInside(dir, g, plan.fold)) throw new Error(`refusing to write ${dir}: inside the home ${g} (pass ${REAL_HOME_FLAG})`);
}

// Put the manifest where the plan says, with `deskhand browser install` run in the plan's environment. Returns what was done and a
// cleanup for the end of the run. With the real home: installed only if missing (and then removed at the end), else left alone.
//   deskhand   the deskhand binary          hostDir   where the host copy goes          env   processEnvs(...).install
export function installManifests(plan, { deskhand, hostDir, env, log = () => {} }) {
  const first = plan.manifestDirs[0];
  const firstFile = join(first, MANIFEST);
  const install = () => {
    assertWritable(plan, first);
    const r = spawnSync(deskhand, ["browser", "install", "--browser", "firefox", "--host-dir", hostDir, "--dir", first], { encoding: "utf8", env });
    if (r.status !== 0) throw new Error("cannot install the native host manifest: " + (r.stderr || r.stdout || r.error?.message));
  };
  if (plan.real) {
    if (existsSync(firstFile)) { log(`${REAL_HOME_FLAG}: using the existing ${firstFile} (left in place)`); return { usedExisting: true, cleanup: () => {} }; }
    install();
    log(`${REAL_HOME_FLAG}: installed ${firstFile} (removed again at the end)`);
    return { usedExisting: false, cleanup: () => spawnSync(deskhand, ["browser", "uninstall", "--browser", "firefox", "--dir", first], { env }) };
  }
  install();
  // the same file wherever this Firefox may look for it (the XDG layout on Linux): all inside the throwaway HOME
  for (const d of plan.manifestDirs.slice(1)) { assertWritable(plan, d); mkdirSync(d, { recursive: true }); copyFileSync(firstFile, join(d, MANIFEST)); }
  log(`native host manifest in a throwaway HOME: ${plan.manifestDirs.join(", ")}`);
  return { usedExisting: false, cleanup: () => {} }; // the work directory, and the throwaway HOME in it, is removed at the end
}
