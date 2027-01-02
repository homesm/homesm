// A linked home shown through this hub starts one after another (app.tsx):
// this home's own session first, and nothing is asked of the other before it.
import assert from 'node:assert/strict';
import { h } from 'preact';
import { after, test } from 'node:test';
import { answers, done, draw, load, refused, requests, settle, sockets } from './harness.mjs';

after(done);
document.getElementById = () => null;
globalThis.scrollTo = () => {};
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= clearTimeout;
globalThis.dispatchEvent ??= () => true;

const KEY = 'homesm.home';
const kept = new Map([[KEY, JSON.stringify({ id: 'l_abcdefgh12', name: 'Cabin' })]]);
Object.defineProperty(globalThis, 'sessionStorage', { value: { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v), removeItem: (k) => kept.delete(k) }, configurable: true });
const OTHER = '/homes/l_abcdefgh12/api';
const ok = {
  '/session': { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } },
  [`${OTHER}/system`]: { name: 'Cabin', home: 'p_home', version: '0', time_zone: 'UTC' },
  [`${OTHER}/session`]: { person: { id: 'u_guest', name: 'Amy' }, rights: { home: 'control' } },
  [`${OTHER}/menu`]: { hidden: [], order: [], screens: {}, left_out: [], not_shown: { menu: [], settings: [], home_screen: [] } },
  [`${OTHER}/catalogue`]: { capabilities: [], kinds: [], units: { units: [] } },
};

test('a linked home: this home’s session first, then the other’s, and the page says why it could not be opened', async () => {
  const app = await load('/src/app.tsx');
  answers((_method, path) => ok[path] ?? (path.includes('/screen') ? { screen: { format: 1 }, own: false, layers: [] } : []));
  app.askAhead();
  assert.equal(requests.length, 0, 'nothing ahead of its own session');
  const page = await draw(h(app.App, {}));
  await settle();
  assert.deepEqual(requests.slice(0, 3).map((r) => r.path), ['/session', `${OTHER}/system`, `${OTHER}/session`]);
  assert.match(page.textContent, /Cabin/);
  assert.match(sockets.at(-1).url, /\/homes\/l_abcdefgh12\/events/);
  answers((_method, path) => (path === '/session' ? ok[path] : refused(502, 'home_unreachable')));
  await app.boot();
  await settle();
  assert.equal(page.all((n) => n.is('center-page')).length, 1, page.textContent);
});
