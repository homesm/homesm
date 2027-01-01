// The stand-in of tools/ddns-run: it answers under the real host names of the echo services
// (api.ipify.org, ipv4.icanhazip.com), of DuckDNS (www.duckdns.org) and of Cloudflare's API
// (api.cloudflare.com), over HTTPS with a certificate of the test's own authority, on the test's
// own Docker network, which reaches nothing else. A second port, plain HTTP, is the test's own:
// it sets what the stand-in answers and tells what it was asked.
//   node stand.mjs <certificate> <key>
//   GET  :8000/seen                      every request, by host, method, path, query, Authorization and body
//   POST :8000/set {"ip": ..., "duck": [status, body]}
import fs from 'node:fs';
import http from 'node:http';
import https from 'node:https';

const [cert, key] = process.argv.slice(2);
let ip = '203.0.113.10';
let duck = [200, 'OK'];
const seen = [];
// Cloudflare: one zone, example.org, and its records.
const records = [];

const json = (res, status, v) => {
  const b = JSON.stringify(v);
  res.writeHead(status, { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(b) }).end(b);
};
const text = (res, status, t) => res.writeHead(status, { 'Content-Type': 'text/plain', 'Content-Length': Buffer.byteLength(t) }).end(t);

function cloudflare(req, res, url, body) {
  if (req.headers.authorization !== 'Bearer made-up-cloudflare-token') {
    return json(res, 403, { success: false, errors: [{ code: 9109, message: 'Invalid access token' }], result: null });
  }
  const ok = (result) => json(res, 200, { success: true, errors: [], result });
  const p = url.pathname;
  if (p === '/client/v4/zones') return ok(url.searchParams.get('name') === 'example.org' ? [{ id: 'zone1', name: 'example.org' }] : []);
  if (req.method === 'GET' && p === '/client/v4/zones/zone1/dns_records') {
    return ok(records.filter((r) => r.type === url.searchParams.get('type') && r.name === url.searchParams.get('name.exact')));
  }
  if (req.method === 'POST' && p === '/client/v4/zones/zone1/dns_records') {
    const r = { ...JSON.parse(body), id: `rec${records.length + 1}` };
    records.push(r);
    return ok(r);
  }
  const m = p.match(/^\/client\/v4\/zones\/zone1\/dns_records\/(\w+)$/);
  if (req.method === 'PATCH' && m) {
    const r = records.find((x) => x.id === m[1]);
    if (!r) return json(res, 404, { success: false, errors: [{ code: 81044, message: 'Record does not exist.' }] });
    Object.assign(r, JSON.parse(body));
    return ok(r);
  }
  json(res, 404, { success: false, errors: [{ code: 7003, message: 'No route for that URI' }] });
}

https
  .createServer({ cert: fs.readFileSync(cert), key: fs.readFileSync(key) }, (req, res) => {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      const host = (req.headers.host || '').split(':')[0];
      const url = new URL(req.url, `https://${host}`);
      seen.push({
        host,
        method: req.method,
        path: url.pathname,
        query: Object.fromEntries(url.searchParams),
        agent: req.headers['user-agent'] || '',
        auth: req.headers.authorization || '',
        body,
      });
      if (host === 'api.ipify.org' || host === 'ipv4.icanhazip.com') return text(res, 200, `${ip}\n`);
      if (host === 'www.duckdns.org' && url.pathname === '/update') return text(res, duck[0], duck[1]);
      if (host === 'api.cloudflare.com') return cloudflare(req, res, url, body);
      text(res, 404, 'not here');
    });
  })
  .listen(443, () => console.log('stand-in: https on 443'));

http
  .createServer((req, res) => {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      if (req.url === '/seen') return json(res, 200, { seen, records });
      if (req.method === 'POST' && req.url === '/set') {
        const v = JSON.parse(body || '{}');
        if (v.ip) ip = v.ip;
        if (v.duck) duck = v.duck;
        return json(res, 200, { ip, duck });
      }
      text(res, 404, '');
    });
  })
  .listen(8000, () => console.log('stand-in: control on 8000'));
