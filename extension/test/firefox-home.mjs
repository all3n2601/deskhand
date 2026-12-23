// Where the Firefox end-to-end test (firefox.mjs) puts the native-messaging host manifest, and the guard that keeps it out of
// the person's real home. No side effects on import: firefox.mjs uses it, and firefox-safety.mjs tests it with no browser.
//
// Firefox and Firefox-based browsers (Zen) find a native-messaging host through a JSON manifest in a per-user directory:
//   macOS  <home>/Library/Application Support/Mozilla/NativeMessagingHosts
//   Linux  <home>/.mozilla/native-messaging-hosts   (and, for a profile that uses the XDG layout, <XDG_CONFIG_HOME>/mozilla/...)
// On Linux Firefox takes <home> from $HOME, so a throwaway HOME is a throwaway manifest directory. The default here is always a
// throwaway HOME inside the test's own work directory; the person's real home is used only when the caller says so explicitly
// (`--i-know-real-home` in firefox.mjs), and any plan whose manifest directory resolves inside the real home is refused otherwise,
// symlinks and `..` included.
import { existsSync, realpathSync } from "node:fs";
import { userInfo } from "node:os";
import { dirname, isAbsolute, join, relative, resolve, sep, basename } from "node:path";

export const REAL_HOME_FLAG = "--i-know-real-home";

// The person's real home, from the password database: not $HOME, which a caller (or this test) may have changed.
export function realHome() {
  try { return userInfo().homedir; } catch { return process.env.HOME ?? ""; }
}

// The directories Firefox reads user-level host manifests from, for a given home.
export function manifestDirsFor(platform, home) {
  if (platform === "darwin") return [join(home, "Library/Application Support/Mozilla/NativeMessagingHosts")];
  if (platform === "linux") return [join(home, ".mozilla/native-messaging-hosts"), join(home, ".config/mozilla/native-messaging-hosts")];
  throw new Error(`unsupported platform ${platform}: Firefox on Windows reads a registry key, which this test does not write`);
}

// `p` made absolute with every symlink of its longest existing prefix followed, so a path cannot hide where it really is.
export function resolveReal(p) {
  let cur = resolve(p);
  const rest = [];
  while (!existsSync(cur)) {
    const up = dirname(cur);
    if (up === cur) break;
    rest.unshift(basename(cur));
    cur = up;
  }
  let real = cur;
  try { real = realpathSync(cur); } catch { /* unreadable: keep it as written */ }
  return rest.length ? join(real, ...rest) : real;
}

// Whether `child` is `parent` or inside it, after both are resolved.
export function isInside(child, parent) {
  if (!parent) return false;
  const c = resolveReal(child), p = resolveReal(parent);
  const rel = relative(p, c);
  return rel === "" || (!rel.startsWith(".." + sep) && rel !== ".." && !isAbsolute(rel));
}

// The plan: which HOME the browser (and the daemon, the host and `deskhand browser install`) run with, where the manifest goes,
// and the environment to give them. Throws if a manifest directory would land inside the real home without `useRealHome`.
//   work          the test's private work directory (the throwaway HOME is <work>/home)
//   useRealHome   the caller passed REAL_HOME_FLAG: the manifest goes into the real home (the old behaviour, for Zen on macOS)
export function planHome({ platform, work, useRealHome = false, home: real = realHome(), env = process.env }) {
  if (!work || !isAbsolute(work)) throw new Error("the work directory must be an absolute path");
  if (useRealHome) {
    if (!real) throw new Error("cannot tell the real home directory");
    return { home: real, real: true, manifestDirs: manifestDirsFor(platform, real), env: { ...env } };
  }
  if (isInside(work, real)) {
    throw new Error(`refusing to run: the work directory ${work} is inside the real home ${real}, so the throwaway native-messaging manifest would be too; ` +
      `set TMPDIR outside your home, or pass ${REAL_HOME_FLAG} to use the real home on purpose`);
  }
  const home = join(work, "home");
  const manifestDirs = manifestDirsFor(platform, home);
  for (const d of manifestDirs) {
    if (isInside(d, real)) throw new Error(`refusing to run: the manifest directory ${d} resolves inside the real home ${real}; pass ${REAL_HOME_FLAG} to allow that`);
  }
  const fake = {
    HOME: home,
    XDG_CONFIG_HOME: join(home, ".config"),
    XDG_DATA_HOME: join(home, ".local/share"),
    XDG_CACHE_HOME: join(home, ".cache"),
    XDG_STATE_HOME: join(home, ".local/state"),
  };
  // macOS Cocoa reads its home from the password database, not $HOME; CFFIXED_USER_HOME is how one process is given another.
  // Whether a given Firefox build honours it for the manifest directory is not known here: if it does not, the extension never
  // connects and the test fails saying so (it does not quietly use the real directory, and it writes nothing there).
  if (platform === "darwin") fake.CFFIXED_USER_HOME = home;
  return { home, real: false, manifestDirs, env: { ...env, ...fake } };
}

// The last line of defence, run just before writing: the directory about to receive a manifest must be one of the plan's.
export function assertWritable(plan, dir, real = realHome()) {
  if (!plan.manifestDirs.some((d) => resolveReal(d) === resolveReal(dir))) throw new Error(`refusing to write ${dir}: not a directory of this test's plan`);
  if (!plan.real && isInside(dir, real)) throw new Error(`refusing to write ${dir}: inside the real home ${real} (pass ${REAL_HOME_FLAG})`);
}
