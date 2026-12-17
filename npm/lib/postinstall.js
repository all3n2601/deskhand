'use strict';
// Runs after `npm install`: fetch the release binary for this machine, verified against its published SHA-256.
const path = require('node:path');
const { install } = require('./install');
const { httpsGet } = require('./download');
const { targetFor } = require('./targets');

async function main() {
  if (process.env.DESKHAND_SKIP_DOWNLOAD) {
    console.error('deskhand: DESKHAND_SKIP_DOWNLOAD is set, not downloading (set DESKHAND_BIN to a binary to use)');
    return;
  }
  const root = path.join(__dirname, '..');
  const { version } = require(path.join(root, 'package.json'));
  try {
    targetFor(process.platform, process.arch);
  } catch (e) {
    // not an install failure: the launcher explains it when it is run
    console.error(`deskhand: ${e.message}`);
    return;
  }
  try {
    const bin = await install({ root, version, download: httpsGet, log: (m) => console.error(`deskhand: ${m}`) });
    console.error(`deskhand: installed ${bin}`);
  } catch (e) {
    console.error(`deskhand: install failed: ${e.message}`);
    process.exit(1);
  }
}

main();
