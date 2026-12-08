import https from 'node:https';
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';

const OUT = 'D:/dsh-01/跨设备笔记软件/tools/downloads';

const targets = [
  {
    name: 'nsis-3.13.zip',
    url: 'https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.13/nsis-3.13.zip',
    algo: 'sha1',
    hash: 'DB14F8AF2EA346B786C6AE19343F61AAF5E09B8E',
  },
  {
    name: 'nsis_tauri_utils.dll',
    url: 'https://github.com/tauri-apps/nsis-tauri-utils/releases/download/nsis_tauri_utils-v0.5.3/nsis_tauri_utils.dll',
    algo: 'sha1',
    hash: '75197FEE3C6A814FE035788D1C34EAD39349B860',
  },
  {
    name: 'wix314-binaries.zip',
    url: 'https://github.com/wixtoolset/wix3/releases/download/wix3141rtm/wix314-binaries.zip',
    algo: 'sha256',
    hash: '6ac824e1642d6f7277d0ed7ea09411a508f6116ba6fae0aa5f2c7daa2ff43d31',
  },
];

function fetchWithRedirect(url, redirects = 0) {
  return new Promise((resolve, reject) => {
    if (redirects > 10) return reject(new Error('too many redirects'));
    const lib = url.startsWith('https:') ? https : http;
    lib.get(url, { headers: { 'User-Agent': 'tauri-bundler-downloader' } }, (res) => {
      if (res.statusCode >= 300 && res.statusCode < 400 && res.headers.location) {
        res.resume();
        const next = new URL(res.headers.location, url).toString();
        return resolve(fetchWithRedirect(next, redirects + 1));
      }
      if (res.statusCode !== 200) {
        res.resume();
        return reject(new Error(`${url} -> HTTP ${res.statusCode}`));
      }
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('end', () => resolve(Buffer.concat(chunks)));
      res.on('error', reject);
    }).on('error', reject);
  });
}

function hashBuf(buf, algo) {
  return crypto.createHash(algo).update(buf).digest('hex').toUpperCase();
}

for (const t of targets) {
  const dest = path.join(OUT, t.name);
  const want = t.hash;
  console.log(`downloading ${t.name} from ${t.url} ...`);
  const buf = await fetchWithRedirect(t.url);
  const got = hashBuf(buf, t.algo);
  if (got !== want) {
    console.error(`  HASH MISMATCH ${t.name}: want ${want} got ${got} (${buf.length} bytes)`);
    process.exitCode = 1;
    continue;
  }
  fs.writeFileSync(dest, buf);
  console.log(`  OK ${t.name}: ${buf.length} bytes, ${t.algo}=${got}`);
}
console.log('done');
