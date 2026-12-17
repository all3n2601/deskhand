'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { resolveBinary } = require('../lib/launch');
const { binaryPath } = require('../lib/install');

const launcher = path.join(__dirname, '..', 'bin', 'deskhand.js');
const tmp = () => fs.mkdtempSync(path.join(os.tmpdir(), 'dh-npm-launch-'));

test('the downloaded binary is found by platform and arch', () => {
  const root = tmp();
  const bin = binaryPath(root, 'darwin', 'arm64');
  assert.throws(() => resolveBinary(root, {}, 'darwin', 'arm64'), /npm rebuild deskhand/);
  fs.mkdirSync(path.dirname(bin), { recursive: true });
  fs.writeFileSync(bin, '');
  assert.equal(resolveBinary(root, {}, 'darwin', 'arm64'), bin);
});

test('DESKHAND_BIN wins over the downloaded binary', () => {
  assert.equal(resolveBinary('/nowhere', { DESKHAND_BIN: '/my/build' }, 'linux', 'x64'), '/my/build');
});

test('an unsupported platform is an error that says how to build from source', () => {
  assert.throws(() => resolveBinary('/nowhere', {}, 'linux', 'x64'), /from source/i);
});

test('the launcher runs the binary with the same arguments and exit code', () => {
  const dir = tmp();
  const fake = path.join(dir, 'fake-deskhand');
  fs.writeFileSync(fake, '#!/bin/sh\necho "args: $@"\nexit 7\n', { mode: 0o755 });
  const r = spawnSync(process.execPath, [launcher, 'mcp', '--allow', 'TextEdit'], { env: { ...process.env, DESKHAND_BIN: fake }, encoding: 'utf8' });
  assert.equal(r.status, 7);
  assert.equal(r.stdout.trim(), 'args: mcp --allow TextEdit');
});

test('the launcher passes stdin through (an MCP server reads it)', () => {
  const dir = tmp();
  const fake = path.join(dir, 'fake-deskhand');
  fs.writeFileSync(fake, '#!/bin/sh\nread line\necho "got: $line"\n', { mode: 0o755 });
  const r = spawnSync(process.execPath, [launcher, 'mcp'], { env: { ...process.env, DESKHAND_BIN: fake }, input: 'hello\n', encoding: 'utf8' });
  assert.equal(r.stdout.trim(), 'got: hello');
});

test('with no binary the launcher exits 127 and explains', (t) => {
  let present = false;
  try { present = fs.existsSync(binaryPath(path.join(__dirname, '..'))); } catch { /* unsupported platform: no binary can exist */ }
  if (present) return t.skip('a downloaded binary is installed in this checkout');
  const r = spawnSync(process.execPath, [launcher, 'doctor'], { env: { ...process.env, DESKHAND_BIN: '' }, encoding: 'utf8' });
  // on a supported platform the vendor folder is empty in a fresh checkout; elsewhere the platform error shows
  assert.equal(r.status, 127);
  assert.match(r.stderr, /deskhand: /);
});
