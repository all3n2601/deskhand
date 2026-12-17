'use strict';
const https = require('node:https');

const MAX_BYTES = 200 * 1024 * 1024;

/** GET a URL over HTTPS (following up to 5 redirects, each of which must also be HTTPS). Returns a Buffer. */
function httpsGet(url, redirects = 5) {
  return new Promise((resolve, reject) => {
    if (!/^https:\/\//i.test(url)) return reject(new Error(`refusing a non-HTTPS URL: ${url}`));
    https.get(url, { headers: { 'user-agent': 'deskhand-npm-launcher' } }, (res) => {
      const code = res.statusCode || 0;
      if (code >= 300 && code < 400 && res.headers.location) {
        res.resume();
        if (redirects <= 0) return reject(new Error('too many redirects'));
        return resolve(httpsGet(new URL(res.headers.location, url).toString(), redirects - 1));
      }
      if (code !== 200) { res.resume(); return reject(new Error(`GET ${url} answered ${code}`)); }
      const chunks = [];
      let size = 0;
      res.on('data', (c) => {
        size += c.length;
        if (size > MAX_BYTES) { res.destroy(new Error('download is too large')); return; }
        chunks.push(c);
      });
      res.on('end', () => resolve(Buffer.concat(chunks)));
      res.on('error', reject);
    }).on('error', reject);
  });
}

module.exports = { httpsGet };
