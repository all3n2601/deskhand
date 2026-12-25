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

// ---- the OCI entry (roadmap R8.3): the headless sandbox image, docker/Dockerfile ----
// Nothing publishes the image or the entry. These checks hold what the registry's schema
// (https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json) requires of a package, as far as
// it can be checked offline and without dependencies, and tie the entry to the files that make the image.
const oci = server.packages.find((p) => p.registryType === 'oci');
const repoFile = (...p) => {
  const f = path.join(__dirname, '..', '..', ...p);
  return fs.existsSync(f) ? fs.readFileSync(f, 'utf8') : null; // null: the npm folder was copied out of the repository
};

test('the server entry has the fields the registry schema requires', () => {
  for (const k of ['name', 'description', 'version']) assert.ok(typeof server[k] === 'string' && server[k].length > 0, k);
  assert.match(server.name, /^[a-zA-Z0-9.-]+\/[a-zA-Z0-9._-]+$/);
  assert.ok(server.name.length >= 3 && server.name.length <= 200);
  assert.ok(server.version.length <= 255);
  assert.match(server.version, /^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$/, 'a specific version, never a range or "latest"');
  for (const p of server.packages) {
    for (const k of ['registryType', 'identifier']) assert.ok(typeof p[k] === 'string' && p[k].length > 0, `${p.registryType}: ${k}`);
    assert.deepEqual(Object.keys(p.transport), ['type']);
    assert.equal(p.transport.type, 'stdio');
    assert.notEqual(p.version, 'latest');
    for (const a of [...(p.packageArguments ?? []), ...(p.runtimeArguments ?? [])]) {
      assert.ok(a.type === 'named' || a.type === 'positional', JSON.stringify(a));
      if (a.type === 'named') assert.match(a.name, /^-/);
      else assert.ok(a.value !== undefined || a.valueHint !== undefined, 'a positional argument needs a value or a valueHint');
    }
    for (const e of p.environmentVariables ?? []) assert.match(e.name, /^[A-Z_][A-Z0-9_]*$/);
  }
});

test('there is an OCI entry for the sandbox image, pinned to this version', () => {
  assert.ok(oci, 'no registryType "oci" package in server.json');
  // An OCI package has no version field: the registry reads the version from the image reference.
  assert.equal(oci.version, undefined);
  const m = /^((?:[a-z0-9.-]+(?::[0-9]+)?)\/[a-z0-9._/-]+):([A-Za-z0-9_][A-Za-z0-9_.-]{0,127})$/.exec(oci.identifier);
  assert.ok(m, `not a registry/name:tag reference: ${oci.identifier}`);
  assert.equal(m[2], server.version, 'the image tag is the release version');
  assert.notEqual(m[2], 'latest');
  // The registry refuses an OCI package that has registryBaseUrl (or fileSha256): the registry is the identifier's
  // first part. The registry's own validator (scripts/validate-mcp-registry.sh) refused the entry while it had one.
  assert.equal(oci.registryBaseUrl, undefined, 'an OCI package must not have registryBaseUrl');
  assert.equal(oci.fileSha256, undefined, 'an OCI package must not have fileSha256');
  assert.equal(m[1].split('/')[0], 'ghcr.io');
  assert.ok(m[1].startsWith(`ghcr.io/${server.name.split('/')[0].replace('io.github.', '')}/`), 'the image lives under the repository owner');
  assert.equal(oci.runtimeHint, 'docker', 'runtimeArguments need a runtime hint');
  assert.equal(oci.transport.type, 'stdio');
});

test('the OCI entry runs the container the way docs/sandbox.md says to, and starts the MCP server mode', () => {
  const named = Object.fromEntries(oci.runtimeArguments.filter((a) => a.type === 'named').map((a) => [a.name, a.value ?? true]));
  assert.equal(named['--interactive'], true, 'stdio needs stdin open');
  assert.equal(named['--rm'], true);
  assert.equal(named['--network'], 'none');
  assert.equal(named['--read-only'], true);
  assert.equal(named['--cap-drop'], 'ALL');
  assert.equal(named['--security-opt'], 'no-new-privileges');
  assert.equal(named['--tmpfs'], '/tmp:rw,noexec,nosuid,nodev,mode=1777');
  assert.deepEqual(oci.packageArguments.map((a) => [a.type, a.value]), [['positional', 'mcp']]);
  assert.equal(oci.runtimeArguments.some((a) => ['--privileged', '--cap-add'].includes(a.name)), false);
  const entry = repoFile('docker', 'entrypoint.sh');
  if (entry === null) return;
  assert.match(entry, /^\s+mcp\)/m, 'the entrypoint has an mcp mode');
  for (const e of oci.environmentVariables) assert.ok(entry.includes(e.name), `${e.name} is read by docker/entrypoint.sh`);
  assert.equal(oci.environmentVariables.find((e) => e.name === 'DESKHAND_SANDBOX_ALLOW').default, 'deskhand-fixture');
});

test('the image carries the label the registry uses to tie it to the entry, and the release workflow builds the same name', () => {
  const dockerfile = repoFile('docker', 'Dockerfile');
  if (dockerfile === null) return;
  assert.ok(dockerfile.includes(`io.modelcontextprotocol.server.name="${server.name}"`), 'the Dockerfile label must equal server.json "name"');
  assert.match(dockerfile, /ENTRYPOINT \[.*deskhand-sandbox"\]/);
  assert.match(dockerfile, /^CMD \["mcp"\]/m);
  const image = oci.identifier.replace(/:[^:/]*$/, '').split('/').pop();
  const wf = repoFile('.github', 'workflows', 'release.yml');
  assert.ok(wf.includes(`/${image}:`), `release.yml pushes ${image} under the version tag, the one server.json names`);
  assert.match(wf, /DESKHAND_PUSH_IMAGE/, 'pushing is behind a repository variable');
});
