'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { parseChecksumFile, sha256Hex, verifyChecksum } = require('../lib/checksum');

const data = Buffer.from('pretend this is a zip');
const hash = sha256Hex(data);
const NAME = 'deskhand-0.0.1-macos.zip';

test('sha256Hex matches a known vector', () => {
  assert.equal(sha256Hex(Buffer.from('abc')), 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');
});

test('parses the line shasum writes, with or without the file name', () => {
  assert.deepEqual(parseChecksumFile(`${hash}  ${NAME}\n`), { hash, name: NAME });
  assert.deepEqual(parseChecksumFile(`${hash.toUpperCase()}\r\n`), { hash, name: null });
  assert.deepEqual(parseChecksumFile(`${hash} *${NAME}`), { hash, name: NAME });
});

test('rejects empty and malformed checksum files', () => {
  assert.throws(() => parseChecksumFile(''), /empty/);
  assert.throws(() => parseChecksumFile('\n\n'), /empty/);
  assert.throws(() => parseChecksumFile('not a hash'), /not a SHA-256/);
  assert.throws(() => parseChecksumFile(hash.slice(0, 63)), /not a SHA-256/);
});

test('accepts a matching checksum', () => {
  assert.equal(verifyChecksum(data, `${hash}  ${NAME}\n`, NAME), hash);
});

test('refuses on a mismatch', () => {
  const tampered = Buffer.from('pretend this is a zip!');
  assert.throws(() => verifyChecksum(tampered, `${hash}  ${NAME}\n`, NAME), /SHA-256 mismatch/);
});

test('refuses a checksum that was made for another file', () => {
  assert.throws(() => verifyChecksum(data, `${hash}  other.zip\n`, NAME), /is for "other.zip"/);
});
