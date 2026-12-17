'use strict';
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { targetFor, assetName, assetUrl } = require('./targets');
const { verifyChecksum } = require('./checksum');

/** Where the launcher looks for the binary: <package>/vendor/<key>/deskhand. */
function binaryPath(root, platform = process.platform, arch = process.arch) {
  return path.join(root, 'vendor', targetFor(platform, arch).key, 'deskhand');
}

/** Unzip with the system tool. macOS ships `unzip`; this only runs after the checksum has matched. */
function systemUnzip(zipFile, destDir) {
  const r = spawnSync('unzip', ['-o', '-q', zipFile, '-d', destDir], { stdio: 'inherit' });
  if (r.status !== 0) throw new Error('unzip failed');
}

/** Find `deskhand` in the unpacked folder (the zip keeps one parent folder, `stage/`). */
function findBinary(dir) {
  for (const cand of [path.join(dir, 'deskhand'), path.join(dir, 'stage', 'deskhand')]) {
    if (fs.existsSync(cand) && fs.lstatSync(cand).isFile()) return cand;
  }
  throw new Error('the release zip does not contain a plain `deskhand` file');
}

/**
 * Download the release for this platform, verify it, and put the binary in place.
 *
 * The order is the point: the zip is fetched, the `.sha256` asset is fetched, the SHA-256 is compared, and
 * only if it matches is anything unpacked or made executable. On any mismatch (or a missing, empty or
 * mislabelled checksum) this throws and leaves no binary behind. `download(url) -> Promise<Buffer>` and
 * `extract(zipFile, dir)` are injected so tests run on local files with no network.
 */
async function install({ root, version, platform = process.platform, arch = process.arch, download, extract = systemUnzip, log = () => {} }) {
  const { key } = targetFor(platform, arch);
  const name = assetName(version, key);
  const zipUrl = assetUrl(version, name);
  const sumUrl = assetUrl(version, `${name}.sha256`);

  log(`downloading ${zipUrl}`);
  const zip = await download(zipUrl);
  log(`downloading ${sumUrl}`);
  const sumText = (await download(sumUrl)).toString('utf8');

  const hash = verifyChecksum(zip, sumText, name); // throws on mismatch: nothing below runs
  log(`SHA-256 ${hash} matches the release`);

  const dest = path.join(root, 'vendor', key);
  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'deskhand-'));
  try {
    const zipFile = path.join(work, name);
    fs.writeFileSync(zipFile, zip);
    const out = path.join(work, 'out');
    fs.mkdirSync(out);
    extract(zipFile, out);
    const bin = findBinary(out);
    fs.rmSync(dest, { recursive: true, force: true });
    fs.mkdirSync(dest, { recursive: true });
    const target = path.join(dest, 'deskhand');
    fs.copyFileSync(bin, target);
    fs.chmodSync(target, 0o755);
    return target;
  } finally {
    fs.rmSync(work, { recursive: true, force: true });
  }
}

module.exports = { install, binaryPath, findBinary };
