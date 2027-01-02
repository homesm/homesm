// Pages an AI assistant drafted (docs/contracts/mcp.md, "Drafts of pages";
// docs/development/ui.md, "Pages an AI assistant drafted"): the home screen
// says that one waits, the page shows it with its cards, adding it puts it on
// the person's screen first and only then ends the draft, and the guide for
// assistants names icons there are.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { h, render } from 'preact';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { answers, done, draw, load, openNewest, refused, requests, settle, sockets } from './harness.mjs';

after(done);
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= clearTimeout;
globalThis.dispatchEvent ??= () => true;
document.documentElement.dataset = {};
const went = [];
globalThis.history = { state: null, pushState: (_s, _t, to) => went.push(to), replaceState: (_s, _t, to) => went.push(to) };

const GUIDE = readFileSync(new URL('../../contracts/mcp/page-format.md', import.meta.url), 'utf8');
const device = (id, name, kind, caps) => ({ id, module: 'sim', name, kind, place: 'p_home', availability: 'online', parts: [{ id: 'main', kind, capabilities: caps.map((capability) => ({ capability })) }] });
const garden = (more = {}) => ({
  id: 'garden',
  connection: 't_a',
  assistant: 'Claude on the laptop',
  why: 'What matters in the garden, on one page.',
  made: '2030-05-01T08:00:00Z',
  changed: '2030-05-01T08:00:00Z',
  document: {
    format: 1,
    type: 'page',
    id: 'garden',
    name: 'Garden',
    icon: 'droplet',
    cards: [
      { type: 'text', options: { text: 'Lights and water', style: 'heading' } },
      { type: 'device', device: 'd_lamp' },
      { type: 'button', name: 'Lamps', options: { routine: 'r_water' } },
      { type: 'text', options: { text: 'Bring the plants in' }, when: { screen: 'panel' } },
    ],
    ...more,
  },
});

let live, system, screen, home, drafts, page, waits, kept, stuck;
before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  screen = await load('/src/home/screen.ts');
  home = await load('/src/home/Home.tsx');
  drafts = await load('/src/home/Drafts.tsx');
});
beforeEach(async () => {
  waits = [garden()];
  kept = { format: 2 };
  stuck = false;
  answers((method, path, body) => {
    if (path === '/screen/drafts') return waits;
    if (path.startsWith('/screen/drafts/')) {
      waits = waits.filter((d) => !path.endsWith(`/${d.id}`));
      return undefined;
    }
    if (path.endsWith('/screen')) {
      if (method === 'PUT') return stuck ? refused(500, 'internal') : (kept = body);
      return { screen: kept, own: true, layers: [], ...(waits.length ? { drafts: waits.length } : {}) };
    }
    if (path === '/automation/routines') return [{ document: { id: 'r_water', name: 'Water the garden' }, state: {} }];
    return [];
  });
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'control' } };
  system.catalogue.value = { version: 1, kinds: [], units: [], capabilities: [] };
  live.places.value = [{ id: 'p_home', type: 'home', name: 'Home' }];
  live.devices.value = [device('d_lamp', 'Terrace lamp', 'light', ['onoff'])];
  screen.pageDrafts.value = false;
  await screen.loadScreen();
  requests.length = went.length = 0;
});
afterEach(async () => {
  if (page) render(null, page);
  page = undefined;
  live.stopEvents();
  screen.arranging.value = false;
  await settle(20);
});

const button = (text) => page.all((n) => n.localName === 'button' && n.textContent === text)[0];
const asked = (method, path) => requests.filter((r) => r.method === method && r.path === path);
const look = async (id = 'garden') => (page = await draw(h(drafts.DraftPage, { params: { id } })));

test('the home screen says that a page waits, who drafted it and why', async () => {
  page = await draw(h(home.Home));
  const note = page.all((n) => n.is('page-drafts'))[0];
  assert.match(note.textContent, /“Garden”: a page for your home screen/);
  assert.match(note.textContent, /What matters in the garden, on one page\./);
  assert.match(note.textContent, /Drafted by the AI assistant “Claude on the laptop”/);
  assert.equal(note.all((n) => n.localName === 'a')[0].getAttribute('href'), '/page-draft/garden');
  // Not while the screen is being arranged.
  screen.arranging.value = true;
  await settle();
  assert.equal(page.all((n) => n.is('page-drafts')).length, 0);
});

test('without one that waits nothing of it is asked for', async () => {
  waits = [];
  screen.pageDrafts.value = false;
  await screen.loadScreen();
  requests.length = 0;
  page = await draw(h(home.Home));
  assert.equal(page.all((n) => n.is('page-drafts')).length, 0);
  assert.equal(asked('GET', '/screen/drafts').length, 0);
  // One is drafted while the screen is open: it says so, but not of another's.
  live.startEvents();
  openNewest();
  await settle();
  waits = [garden()];
  const say = (owner) => sockets.at(-1).say({ type: 'changed', topic: 'screens', data: { owner } });
  say('drafts:u_bo');
  await settle();
  assert.equal(page.all((n) => n.is('page-drafts')).length, 0);
  say('drafts:u_amy');
  await settle();
  assert.equal(page.all((n) => n.is('page-drafts')).length, 1);
});

test('the page shows its cards, and what a tap runs by its own name', async () => {
  await look();
  assert.match(page.textContent, /Terrace lamp/);
  assert.match(page.textContent, /Lights and water/);
  assert.match(page.textContent, /Tapping a card can run: Water the garden/);
  // The note whose time it is not is not drawn, and said.
  assert.doesNotMatch(page.textContent, /Bring the plants in/);
  assert.match(page.textContent, /1 card shows only at certain times, and not now\./);
  // A device that has gone since takes its card along.
  live.devices.value = [];
  await settle();
  assert.match(page.textContent, /1 card is left out/);
});

test('added, it is on the person’s screen, and the draft is gone', async () => {
  await look();
  button('Add to my home screen').click();
  await settle();
  const put = asked('PUT', '/people/u_amy/screen');
  assert.equal(put.length, 1);
  const added = kept.pages[0];
  assert.deepEqual([added.name, added.icon, added.add.length], ['Garden', 'droplet', 4]);
  assert.ok(added.add.every((c) => /^c_[a-z0-9]+$/.test(c.id)));
  assert.deepEqual(added.add[1].device, 'd_lamp');
  const order = requests.map((r) => `${r.method} ${r.path}`);
  assert.ok(order.indexOf('DELETE /screen/drafts/garden') > order.indexOf('PUT /people/u_amy/screen'));
  assert.equal(went.at(-1), `/page/${added.id}`);
});

test('a screen that could not be saved keeps the draft, and a second try adds one page', async () => {
  stuck = true;
  await look();
  button('Add to my home screen').click();
  await settle();
  assert.equal(asked('DELETE', '/screen/drafts/garden').length, 0);
  assert.equal(went.length, 0);
  assert.equal(screen.pages.value.length, 0);
  stuck = false;
  button('Add to my home screen').click();
  await settle();
  assert.equal(kept.pages.length, 1);
  assert.equal(waits.length, 0);
});

test('one that is gone says so, and what the assistant changes is followed', async () => {
  await look();
  live.startEvents();
  openNewest();
  await settle();
  const say = () => sockets.at(-1).say({ type: 'changed', topic: 'screens', data: { owner: 'drafts:u_amy' } });
  waits = [garden({ name: 'The garden' })];
  say();
  await settle();
  assert.match(page.textContent, /The garden/);
  waits = [];
  say();
  await settle();
  assert.match(page.textContent, /This page no longer waits for you\./);
});

test('the guide for assistants names icons there are', async () => {
  const { isIconName } = await load('/src/kit/icons.tsx');
  const names = [...GUIDE.match(/- `icon`:[^]*?\n\n/)[0].matchAll(/`([a-z]+)`/g)].map((m) => m[1]).slice(1);
  assert.ok(names.length > 30);
  assert.deepEqual(
    names.filter((n) => !isIconName(n)),
    [],
  );
});
