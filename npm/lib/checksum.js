'use strict';
const crypto = require('node:crypto');

/**
 * Parse a `.sha256` file as `shasum -a 256 <file>` writes it: `<64 hex>  <file name>` (a lone hash is
 * accepted too). Returns the lowercase hash and the name it was made for (or null).
 */
function parseChecksumFile(text) {
  const line = String(text).split(/\r?\n/).map((l) => l.trim()).find((l) => l.length > 0);
  if (!line) throw new Error('the checksum file is empty');
  const m = /^([0-9a-fA-F]{64})(?:\s+\*?(.+))?$/.exec(line);
  if (!m) throw new Error('the checksum file is not a SHA-256 line');
  return { hash: m[1].toLowerCase(), name: m[2] ? m[2].trim() : null };
}

function sha256Hex(buf) {
  return crypto.createHash('sha256').update(buf).digest('hex');
}

/**
 * Refuse unless `data` is exactly what the checksum file lists for `expectedName`.
 * Throws; returns the hash when it matches. Constant-time comparison is not needed (the hash is public),
 * but the comparison is on normalised lowercase hex, never on a prefix.
 */
function verifyChecksum(data, checksumText, expectedName) {
  const { hash, name } = parseChecksumFile(checksumText);
  if (name !== null && name !== expectedName) {
    throw new Error(`the checksum file is for ${JSON.stringify(name)}, not ${JSON.stringify(expectedName)}`);
  }
  const actual = sha256Hex(data);
  if (actual !== hash) {
    throw new Error(`SHA-256 mismatch for ${expectedName}: the release lists ${hash} but the download is ${actual}; refusing to install it`);
  }
  return hash;
}

module.exports = { parseChecksumFile, sha256Hex, verifyChecksum };
