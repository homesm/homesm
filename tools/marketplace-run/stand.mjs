// The internet of tools/marketplace-run, on one machine: the marketplace's repository with its
// own workflows (tools/local of a homesm-marketplace checkout), GitHub's four addresses over
// HTTPS, two plugs, and a port that drive.mjs asks for what people and maintainers do. Everything is the checkout's own code but GitHub and the plugs.
//   node stand.mjs <marketplace checkout> <certificate> <its key> <app's release> [home:port]
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createServer as createTls } from 'node:https';
import { connect, createServer as createTcp } from 'node:net';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const [checkout, cert, key, app, home] = process.argv.slice(2);
const from = (path) => import(pathToFileURL(resolve(checkout, path)).href);
const { openMarket, shareBody, appBody, MAINTAINER } = await from('tools/local/market.mjs');
const { release } = await from('tools/local/app.mjs');
const { readArchive } = await from('tools/lib/archive.mjs');
const FILES = 'release-assets.githubusercontent.com';
// GitHub's address of a stored file is signed, and longer than 900 characters.
const SIGNED = `?signed=${'0'.repeat(900)}`;
// Where GitHub answers a file of a branch, and the branch homes read.
const RAW = 'raw.githubusercontent.com';
const PUBLISHED = '/homesm/homesm-marketplace/published/';

const market = await openMarket({ dir: '/tmp/market' });
const { github } = market;
const people = { ann: { id: 583231, login: 'Ann-Example' }, octo: { id: 583232, login: 'Octo-Cat' }, buyer: { id: 583233, login: 'new-owner' } };
for (const user of Object.values(people)) github.addUser(user);

/** A file as the branch `published` holds it. */
const published = (path) => {
  try {
    return execFileSync('git', ['-C', market.origin, 'show', `refs/heads/published:${path}`], { maxBuffer: 1 << 26, stdio: ['ignore', 'pipe', 'ignore'] });
  } catch {
    return null;
  }
};

const seen = [];
createTls({ cert: readFileSync(cert), key: readFileSync(key) }, async (request, response) => {
  const host = request.headers.host;
  seen.push({ host, path: request.url });
  const end = (status, body, headers = {}) => response.writeHead(status, headers).end(body);
  try {
    if (host === RAW) {
      const path = decodeURIComponent(new URL(request.url, 'https://here').pathname);
      const bytes = path.startsWith(PUBLISHED) ? published(path.slice(PUBLISHED.length)) : null;
      return bytes ? end(200, bytes, { 'content-type': 'text/plain; charset=utf-8' }) : end(404);
    }
    const inside = { 'github.com': '', [FILES]: '', 'api.github.com': '/api' }[host];
    if (inside === undefined || request.method !== 'GET') return end(404);
    const asked = host === FILES ? request.url.replace(SIGNED, '') : request.url;
    const answer = await fetch(`${github.address}${inside}${asked}`, { redirect: 'manual' });
    const to = answer.headers.get('location');
    // GitHub keeps a release's files at a host of their own.
    if (to) return end(302, undefined, { location: to.startsWith('/stored/') ? `https://${FILES}${to}${SIGNED}` : `https://${host}${to}` });
    return end(answer.status, Buffer.from(await answer.arrayBuffer()));
  } catch (e) {
    return end(500, String(e));
  }
}).listen(443);

// Two plugs: the app's on port 8080 (`/state`), the description's on port 80 (`/relay/0`).
const plugs = { desk: false, shelf: false };
const answers = (response, doc) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(doc));
createServer((request, response) => {
  let body = '';
  request.on('data', (d) => (body += d));
  request.on('end', () => {
    if (request.method === 'POST') plugs.desk = JSON.parse(body).on;
    answers(response, { id: 'a1b2c3', name: 'Desk plug', on: plugs.desk, power: plugs.desk ? 12.5 : 0 });
  });
}).listen(8080);
createServer((request, response) => {
  const turn = new URL(request.url, 'http://here').searchParams.get('turn');
  if (turn) plugs.shelf = turn === 'on';
  answers(response, { ison: plugs.shelf });
}).listen(80);

// What a person sees on GitHub after sending a form or a pull request.
const said = (done) => ({ results: done.results, answer: done.answer, state: done.issue?.state, published: done.published?.results, log: done.log?.slice(-4000) });
const repositories = {};
// The app as its author's release workflow made it: the two files, and what is in the second.
const built = Object.fromEntries(['homesm-app.json', 'homesm-app.tar'].map((name) => [name, readFileSync(join(app, name))]));
const manifest0 = JSON.parse(built['homesm-app.json']).manifest;
const programs = Object.fromEntries(readArchive(built['homesm-app.tar']).entries.filter((e) => e.name !== 'manifest.json').map((e) => [e.name, e.data]));
const issues = {};
const acts = {
  first: async () => (await market.publish()).results,
  // The form as GitHub's page makes it from the address Share opened.
  share: async ({ who, address }) => {
    const q = new URL(address).searchParams;
    const done = await market.send(people[who], q.get('title'), shareBody({ file: q.get('file'), text: q.get('text') }));
    return { template: q.get('template'), ...said(done) };
  },
  link: async ({ who, repository }) => {
    const done = await market.send(people[who], 'An app', appBody({ repository }));
    issues[repository] = done.issue;
    return said(done);
  },
  repository: ({ name, who }) => {
    repositories[name] = github.addRepository(name, people[who]);
    return { id: repositories[name].id };
  },
  /** A release: the author's two files as they are, or the same program with another manifest. */
  release: ({ name, manifest }) => {
    const made = manifest ? release({ ...manifest0, ...manifest }, programs) : { tag: `v${manifest0.version}`, files: built };
    repositories[name].releases.push(made);
    return { releases: repositories[name].releases.length };
  },
  /** The repository gets another owner, under the same name. */
  sold: ({ name, who }) => Object.assign(repositories[name], { owner: people[who].id }) && {},
  robot: async () => said(await market.releases()),
  maintain: async ({ message, files }) => (await market.maintain(message, files)).results,
  maintainer: () => MAINTAINER,
  plugs: (set) => Object.assign(plugs, set),
  seen: () => seen.splice(0),
};
createServer((request, response) => {
  let body = '';
  request.on('data', (d) => (body += d));
  request.on('end', async () => {
    try {
      const { act, ...rest } = JSON.parse(body);
      answers(response, (await acts[act](rest)) ?? null);
    } catch (e) {
      response.writeHead(500).end(e.stack ?? String(e));
    }
  });
}).listen(8000);

// A browser on this PC reaches a home of the closed network through this port.
if (home) {
  const [host, port] = home.split(':');
  createTcp((s) => {
    const to = connect(Number(port), host);
    s.pipe(to).pipe(s);
    for (const end of [s, to]) end.on('error', () => (s.destroy(), to.destroy()));
  }).listen(9000);
}
console.log('ready');
