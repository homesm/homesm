// The start (app.tsx): what it needs is asked for as the page opens, side by
// side, and the event connection opens while the menu and the catalogue are
// on their way. A home without a person yet, someone not signed in, a person
// refused now, a wall panel, a demo and a hub that does not answer start as
// they are, and an answer the start has no use for says nothing.
// A linked home's start is in start-away.test.mjs.
import assert from 'node:assert/strict';
import { h } from 'preact';
import { after, before, beforeEach, test } from 'node:test';
import { answers, done, draw, load, refused, requests, settle, sockets } from './harness.mjs';

after(done);
document.getElementById = () => null;
document.documentElement.classList = { add() {}, remove() {} };
globalThis.scrollTo = () => {};
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= clearTimeout;
globalThis.dispatchEvent ??= () => true;

const START = ['/system', '/session', '/menu', '/catalogue'];
const system = { name: 'Home by the lake', home: 'p_home', version: '0', time_zone: 'UTC', setup_needed: false, build: { commit: 'abcdef1', built: '2026-01-01' } };
const good = {
  '/system': system,
  '/session': { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' }, region: {} },
  '/menu': { hidden: [], order: [], screens: {}, left_out: [], not_shown: { menu: [], settings: [], home_screen: [] } },
  '/catalogue': { capabilities: [{ id: 'onoff' }], kinds: [], units: { units: [] } },
  '/presence': { people: [] },
};
const stranger = { '/session': refused(401, 'unauthorized'), '/menu': refused(401, 'unauthorized') };
/** The core answers `said`, else as to an administrator; `wait` holds back the answer of a path until it is let go. */
const core = (said = {}, wait = {}) => answers(async (_method, path) => (await wait[path], said[path] ?? good[path] ?? (path.includes('/screen') ? { screen: { format: 1 }, own: false, layers: [] } : [])));
const asked = (path) => requests.filter((r) => r.path === path).length;
const held = () => {
  let go;
  const gate = new Promise((yes) => (go = yes));
  return Object.assign(gate, { go });
};

let app;
let state;
let live;
let toasts;
let page;
let notice;
before(async () => {
  app = await load('/src/app.tsx');
  state = await load('/src/state/system.ts');
  live = await load('/src/state/live.ts');
  toasts = await load('/src/state/toasts.ts');
  notice = (await load('/src/shell/SignIn.tsx')).signInNotice;
  answers(() => new Promise(() => {}));
  // Drawn while nothing answers: its own start waits for ever, and each test begins another.
  page = await draw(h(app.App, {}));
});
beforeEach(() => {
  live.stopEvents();
  state.session.value = null;
  toasts.toasts.value = [];
  notice.value = null;
  requests.length = 0;
});
const start = async () => {
  app.askAhead();
  await app.boot();
  await settle();
};

test('everything the start needs is asked for at once, before any answer and once', async () => {
  const answer = held();
  core({}, Object.fromEntries(START.map((p) => [p, answer])));
  app.askAhead();
  await settle(20);
  assert.deepEqual(requests.map((r) => r.path), START);
  const booted = app.boot();
  answer.go();
  await booted;
  await settle();
  for (const p of START) assert.equal(asked(p), 1, p);
  assert.match(page.textContent, /Home by the lake/);
  assert.ok(state.capabilities.value.has('onoff'));
});

test('the event connection opens while the menu is on its way, and nothing of the home shows before it', async () => {
  const menu = held();
  core({}, { '/menu': menu });
  const before_ = sockets.length;
  app.askAhead();
  const booted = app.boot();
  await settle();
  assert.equal(sockets.length, before_ + 1);
  menu.go();
  await booted;
  await settle();
  assert.match(page.textContent, /Home by the lake/);
});

test('a session that the event connection ends before the home shows leads to the sign-in page', async () => {
  const menu = held();
  core({}, { '/menu': menu });
  app.askAhead();
  const booted = app.boot();
  await settle();
  sockets.at(-1).open();
  sockets.at(-1).say({ type: 'refused', error: { code: 'outside_hours', message: 'outside_hours', opens: '2030-01-01T07:00:00Z' } });
  menu.go();
  await booted;
  await settle();
  assert.ok(page.all((n) => n.attributes.type === 'password').length, page.textContent);
  assert.equal(state.session.value, null);
});

test('someone not signed in gets the sign-in page and no word of what was asked too early; signed in, only the menu is asked again', async () => {
  const connections = sockets.length;
  core(stranger);
  await start();
  assert.equal(page.all((n) => n.attributes.type === 'password').length, 1, page.textContent);
  assert.equal(page.all((n) => n.attributes.role === 'alert' || n.is('banner')).length, 0, page.textContent);
  assert.deepEqual(toasts.toasts.value, []);
  assert.equal(sockets.length, connections, 'no event connection for a stranger');
  requests.length = 0;
  core();
  state.session.value = good['/session'];
  await app.enter();
  await settle();
  assert.match(page.textContent, /Home by the lake/);
  assert.equal(asked('/menu'), 1);
  assert.equal(asked('/session'), 0);
  assert.equal(asked('/catalogue'), 0, 'the catalogue is there already');
});

test('a home nobody has set up yet starts with the first run', async () => {
  const connections = sockets.length;
  core({ ...stranger, '/system': { ...system, setup_needed: true } });
  await start();
  assert.deepEqual(toasts.toasts.value, []);
  assert.equal(page.all((n) => n.attributes.role === 'alert').length, 0, page.textContent);
  assert.equal(sockets.length, connections);
  assert.ok(page.all((n) => n.is('setup-title') || n.is('setup')).length, page.textContent);
  assert.ok(!page.all((n) => n.attributes.autocomplete === 'current-password').length, 'not the sign-in page');
});

test('a person refused now gets the sign-in page with why, and no event connection', async () => {
  const connections = sockets.length;
  const no = refused(403, 'home_network_only');
  core({ '/session': no, '/menu': no });
  await start();
  assert.equal(page.all((n) => n.attributes.type === 'password').length, 1, page.textContent);
  assert.equal(page.all((n) => n.is('banner')).length, 1, page.textContent);
  assert.equal(sockets.length, connections);
});

test('a hub that does not answer is said, and Try again asks for everything anew', async () => {
  const fetches = globalThis.fetch;
  globalThis.fetch = async () => {
    throw new TypeError('network');
  };
  await start();
  globalThis.fetch = fetches;
  const again = page.all((n) => n.localName === 'button' && n.textContent.trim() === 'Try again');
  assert.equal(again.length, 1, page.textContent);
  core();
  again[0].click();
  await settle();
  assert.match(page.textContent, /Home by the lake/);
  assert.equal(asked('/session'), 1);
});

test('a demo starts in the home, with its banner', async () => {
  core({ '/system': { ...system, demo: true } });
  await start();
  assert.match(page.textContent, /demo/i);
  assert.match(page.textContent, /Home by the lake/);
  assert.equal(asked('/session'), 1);
});

test('a wall panel starts as the panel it is', async () => {
  const { panel } = await load('/src/state/panel.ts');
  panel.value = { page: '', id: 'pn_kitchen' };
  core({ '/panels/pn_kitchen': { id: 'pn_kitchen', name: 'Kitchen', start: 'home', clock: false } });
  await start();
  for (let i = 0; i < 100 && !page.all((n) => n.is('panel-shell')).length; i++) await settle(100);
  assert.equal(page.all((n) => n.is('panel-shell')).length, 1, page.textContent);
  assert.match(sockets.at(-1).url, /\?panel=pn_kitchen$/);
  for (const p of START) assert.equal(asked(p), p === '/catalogue' ? 0 : 1, p);
  panel.value = null;
});
