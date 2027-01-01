// GitHub for tools/update-run, on one machine: the branch `updates` of HomeSM's repository and
// its releases, from a folder, over HTTPS with a certificate of the test's own authority. As
// GitHub does, it answers a list as packed plain text, and sends a release's file on to a host
// of its own.
//   node serve.mjs <folder> <certificate> <key>
//     <folder>/updates/<channel>.json, <folder>/releases/v<version>/<file>
import fs from 'node:fs';
import https from 'node:https';
import path from 'node:path';
import zlib from 'node:zlib';

const [folder, cert, key] = process.argv.slice(2);
const FILES = 'release-assets.githubusercontent.com';
// GitHub's address of a stored file is signed, and longer than 900 characters.
const SIGNED = `?signed=${'0'.repeat(900)}`;
const read = (...parts) => {
  const file = path.join(folder, ...parts.map((p) => path.basename(p)));
  return fs.existsSync(file) ? fs.readFileSync(file) : null;
};

https
  .createServer({ cert: fs.readFileSync(cert), key: fs.readFileSync(key) }, (req, res) => {
    const { host } = req.headers;
    const end = (status, body = '', headers = {}) => {
      res.writeHead(status, { 'Content-Length': Buffer.byteLength(body), ...headers }).end(body);
      console.log(`${host}${req.url.replace(SIGNED, '')} ${status}`);
    };
    const list = host === 'raw.githubusercontent.com' && /^\/homesm\/homesm\/updates\/([a-z]+\.json)$/.exec(req.url);
    const file = /^\/homesm\/homesm\/releases\/download\/([^/]+)\/([^/]+)$/.exec(host === FILES ? req.url.replace(SIGNED, '') : req.url);
    const bytes = list ? read('updates', list[1]) : file && [FILES, 'github.com'].includes(host) ? read('releases', file[1], file[2]) : null;
    if (!bytes) return end(404);
    if (list) return end(200, zlib.gzipSync(bytes), { 'Content-Type': 'text/plain; charset=utf-8', 'Content-Encoding': 'gzip' });
    if (host === 'github.com') return end(302, '', { Location: `https://${FILES}${req.url}${SIGNED}` });
    return end(200, bytes, { 'Content-Type': 'application/octet-stream' });
  })
  .listen(443, () => console.log('ready'));
