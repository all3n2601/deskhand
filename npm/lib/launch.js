'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { binaryPath } = require('./install');

/** The binary to run: $DESKHAND_BIN if set (for a build you made yourself), else the downloaded one. */
function resolveBinary(root, env = process.env, platform = process.platform, arch = process.arch) {
  if (env.DESKHAND_BIN) return env.DESKHAND_BIN;
  const bin = binaryPath(root, platform, arch);
  if (!fs.existsSync(bin)) {
    throw new Error(`no deskhand binary at ${bin}. Run \`npm rebuild deskhand\` to download it (npm 11 and later skip a package's install scripts unless you allow them: \`npm install -g deskhand --allow-scripts=deskhand\`), or set DESKHAND_BIN to one you built (cargo build --release -p deskhand-cli).`);
  }
  return bin;
}

module.exports = { resolveBinary, defaultRoot: path.join(__dirname, '..') };
