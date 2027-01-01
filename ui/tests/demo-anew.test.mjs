// A demo starts itself anew at times (docs/development/ui.md, "A demo"): the page that meets it says so and
// loads again when it answers, at the start, while it is open and after it slept through it; and a home that
// is no demo says nothing of the kind. A start that is tried again tells the story once.
import assert from 'node:assert/strict';
import { h } from 'preact';
import { after, beforeEach, test } from 'node:test';
import { answers, done, draw, load, openNewest, refused, requests, settle, sockets } from './harness.mjs';

after(done);
document.getElementById = () => null;
globalThis.scrollTo = () => {};
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= clearTimeout;
globalThis.dispatchEvent ??= () => true;
let loaded = [];
location.reload = () => loaded.push('again');
location.assign = (to) => loaded.push(to);

const ANEW = 'The demo starts anew, a moment please';
const SYSTEM = { name: 'Our house', home: 'p_home', version: '0', time_zone: 'UTC', setup_needed: false, build: {} };
const DEMO = { ...SYSTEM, demo: true, demo_since: '2026-12-30T10:00:00.000Z' };
const home = (system) => (_method, path) =>
  ({
    '/system': system,
    '/session': { person: { id: 'u_eva', name: 'Eva' }, rights: { home: 'administer' } },
    '/menu': { hidden: [], order: [], screens: {}, left_out: [], not_shown: { menu: [], settings: [], home_screen: [] } },
    '/catalogue': { capabilities: [], kinds: [], units: { units: [] } },
  })[path] ?? (path.includes('/screen') ? { screen: { format: 1 }, own: false, layers: [] } : []);
/** While the home is being made. */
const making = () => refused(503, 'service_unavailable');
/** Made: it answers again. */
const there = (method, path) => (path === '/health' ? { status: 'ok' } : home(DEMO)(method, path));
/** While the program is down, the proxy before it answers without the core's JSON. */
const proxy = () => new Response('Service Unavailable', { status: 503 });
const until = async (f) => {
  for (let i = 0; i < 60 && !f(); i++) await settle(50);
};

let app;
beforeEach(() => {
  requests.length = 0;
  loaded = [];
  location.pathname = '/';
});

test('a home that does not answer is tried again, and is not called a demo', async () => {
  app = await load('/src/app.tsx');
  answers(proxy);
  const page = await draw(h(app.App, {}));
  assert.match(page.textContent, /Your home does not answer/);
  assert.equal(app.restarting.value, false);
  // Its answer comes: the home shows, and a connection that is lost later says nothing of a demo.
  answers(home(SYSTEM));
  await app.boot();
  await settle();
  answers(proxy);
  sockets.at(-1).close();
  await settle();
  assert.equal(app.restarting.value, false);
  page.remove();
});

test('at the start, a demo that is being made says so, and the page loads again once it is there', async () => {
  answers(making);
  await app.boot();
  assert.equal(app.restarting.value, 'demo');
  const page = await draw(h(app.App, {}));
  assert.match(page.textContent, new RegExp(ANEW));
  assert.doesNotMatch(page.textContent, /does not answer|to load what changed/);
  await until(() => requests.some((r) => r.path === '/health'));
  assert.deepEqual(loaded, []);
  answers(there);
  await until(() => loaded.length);
  assert.deepEqual(loaded, ['again']);
  app.restarting.value = false;
  page.remove();
});

test('an open page of a demo waits for it when it goes, and not when only the visitor’s own network does', async () => {
  answers(home(DEMO));
  await app.boot();
  openNewest();
  await settle();
  answers(() => {
    throw new TypeError('no network');
  });
  sockets.at(-1).close();
  await until(() => sockets.at(-1).readyState === 0);
  sockets.at(-1).close();
  await settle();
  assert.equal(app.restarting.value, false);
  answers(proxy);
  await until(() => sockets.at(-1).readyState === 0);
  sockets.at(-1).close();
  await until(() => app.restarting.value);
  assert.equal(app.restarting.value, 'demo');
  // A device of the demo before is in no other: its page gives way to the home screen.
  location.pathname = '/device/d_5sseaxg5ur';
  answers(there);
  await until(() => loaded.length);
  assert.deepEqual(loaded, ['/']);
  app.restarting.value = false;
});

test('a page that slept through it finds another demo when its connection opens again, and loads again', async () => {
  const live = await load('/src/state/live.ts');
  answers(home(DEMO));
  live.startEvents();
  openNewest();
  await settle();
  assert.deepEqual(loaded, [], 'the same demo stays');
  answers(home({ ...DEMO, demo_since: '2026-12-30T11:00:00.000Z' }));
  sockets.at(-1).close();
  await until(() => sockets.at(-1).readyState === 0);
  openNewest();
  await until(() => loaded.length);
  assert.deepEqual(loaded, ['again']);
  live.stopEvents();
});

test('a start that is tried again tells the story once: its words and its city', async () => {
  const [client, system, texts] = await Promise.all(['/src/api/client.ts', '/src/state/system.ts', '/src/text/t.ts'].map(load));
  const city = JSON.stringify({ name: 'Vienna', country: 'AT', latitude: 48.21, longitude: 16.37 });
  globalThis.localStorage = { ...globalThis.localStorage, getItem: (k) => (k === 'homesm.demo.city' ? city : null) };
  const HOME = { latitude: 51.51, longitude: -0.13 };
  const told = { ...DEMO, name: 'Eva', location: HOME, demo_cities: HOME, demo_texts: { version: 'a', languages: ['de'] } };
  let down = true;
  // Told twice, a name would be another one's.
  answers((method, path) => (path.startsWith('/demo/texts/') ? { format: 1, texts: { Eva: 'Ewa', Ewa: 'Twice' } } : path === '/session' && down ? proxy() : home(told)(method, path)));
  await texts.setLanguage('de');
  const shown = () => [system.system.value.name, system.system.value.location.latitude, system.session.value?.person.name];
  system.demo.value = system.session.value = null;
  client.useDoor(undefined);
  app.askAhead();
  await app.boot();
  assert.deepEqual(shown(), ['Ewa', 48.21, undefined]);
  down = false;
  await app.boot();
  assert.deepEqual(shown(), ['Ewa', 48.21, 'Ewa']);
  // And a start that goes well at once tells what was asked for before the door was there.
  system.demo.value = null;
  client.useDoor(undefined);
  app.askAhead();
  await app.boot();
  assert.deepEqual(shown(), ['Ewa', 48.21, 'Ewa']);
});
