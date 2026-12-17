'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const read = (p) => JSON.parse(fs.readFileSync(path.join(__dirname, '..', p), 'utf8'));
const server = read('server.json');
const pkg = read('package.json');
const pkgEntry = server.packages[0];

test('server.json and package.json agree on name and version', () => {
  assert.equal(server.name, pkg.mcpName, 'the registry checks that the published npm package names this server');
  assert.equal(pkgEntry.identifier, pkg.name);
  assert.equal(pkgEntry.registryType, 'npm');
  assert.equal(server.version, pkg.version);
  assert.equal(pkgEntry.version, pkg.version);
  assert.equal(pkgEntry.transport.type, 'stdio');
});

test('the description fits the registry limit', () => {
  assert.ok(server.description.length <= 100, `${server.description.length} characters`);
});

test('the package is private until the owner publishes on purpose', () => {
  assert.equal(pkg.private, true);
});

test('the launcher package has no runtime dependencies', () => {
  assert.equal(pkg.dependencies, undefined);
  assert.equal(pkg.optionalDependencies, undefined);
});

test('every flag server.json offers is one the CLI parses', () => {
  const args = path.join(__dirname, '..', '..', 'crates', 'cli', 'src', 'args.rs');
  if (!fs.existsSync(args)) return; // the npm folder was copied out of the repository
  const src = fs.readFileSync(args, 'utf8');
  for (const a of pkgEntry.packageArguments.filter((x) => x.type === 'named')) {
    assert.ok(src.includes(`"${a.name}"`), `deskhand does not parse ${a.name}`);
  }
  const first = pkgEntry.packageArguments[0];
  assert.deepEqual([first.type, first.value], ['positional', 'mcp']);
  assert.ok(src.includes('Some("mcp")'));
});

test('clipboard choices are the ones the CLI accepts', () => {
  const clip = pkgEntry.packageArguments.find((a) => a.name === '--clipboard');
  assert.deepEqual(clip.choices, ['read', 'write', 'both']);
});
