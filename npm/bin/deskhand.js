#!/usr/bin/env node
'use strict';
// Finds the downloaded release binary for this platform and runs it with the same arguments, stdio and exit code.
const { spawn } = require('node:child_process');
const { resolveBinary, defaultRoot } = require('../lib/launch');

let bin;
try {
  bin = resolveBinary(defaultRoot);
} catch (e) {
  console.error(`deskhand: ${e.message}`);
  process.exit(127);
}

const child = spawn(bin, process.argv.slice(2), { stdio: 'inherit' });
for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.on(sig, () => child.kill(sig));
child.on('error', (e) => { console.error(`deskhand: cannot run ${bin}: ${e.message}`); process.exit(126); });
child.on('exit', (code, signal) => {
  if (signal) process.kill(process.pid, signal);
  else process.exit(code === null ? 1 : code);
});
