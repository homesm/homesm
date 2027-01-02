// The Energy page in the shell (docs/development/ui.md, "Energy"): the shell
// holds the devices topic on every page, so that the menu's Energy is there
// after a reload on a page that reads no devices; and a tab chosen on the
// page's tablist keeps the focus on the tab and the page where it is, while
// any other move, Back and Forward among them, moves the focus to the page
// and scrolls it to its top. The shell runs at the browser's own address
// here, its history played by the test.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { answers, done, draw, load, settle, sockets } from './harness.mjs';

// The window's events, which the router listens to, and its history, played here.
const heard = new Map();
globalThis.addEventListener = (type, f) => heard.set(type, [...(heard.get(type) ?? []), f]);
globalThis.removeEventListener = (type, f) => heard.set(type, (heard.get(type) ?? []).filter((x) => x !== f));
globalThis.dispatchEvent = (e) => {
  for (const f of heard.get(e.type) ?? []) f(e);
  return true;
};
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= (id) => clearTimeout(id);
globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
/** The entries of the tab's history, the one shown last. */
const entries = [];
const go = (path, state) => {
  location.pathname = path;
  history.state = state ?? null;
};
// Before the router wraps them, so that it tells its pages of each move as in a browser.
history.pushState = (state, _title, path) => {
  entries.push({ path, state });
  go(path, state);
};
history.replaceState = (state, _title, path) => {
  entries[entries.length - 1] = { path, state };
  go(path, state);
};
/** Back, as the browser's button: the entry before, with the state it was left with. */
function back() {
  entries.pop();
  const e = entries.at(-1);
  go(e.path, e.state);
  dispatchEvent(new Event('popstate'));
}
// The page's own: the element the shell puts the focus on, and its scrolling.
document.getElementById = (id) => document.body.all((n) => n.attributes.id === id)[0] ?? null;
let scrolled = 0;
globalThis.scrollTo = () => void scrolled++;

let app, system, menu, live, energyParts;
const part = (id, caps) => ({ id, capabilities: caps.map((capability) => ({ capability })) });
const plug = { id: 'd_plug', name: 'Fridge plug', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter'])] };
const DAY = Date.parse('2026-11-24T00:00:00Z');
const today = {
  from: new Date(DAY).toISOString(),
  to: new Date(DAY + 864e5).toISOString(),
  measured_wh: 4000,
  estimated_wh: 0,
  days: [{ start: new Date(DAY).toISOString(), measured_wh: 4000, estimated_wh: 0 }],
  hours: [{ start: new Date(DAY).toISOString(), measured_wh: 4000, estimated_wh: 0 }],
  parts: [],
  unmetered: [],
};

before(async () => {
  system = await load('/src/state/system.ts');
  menu = await load('/src/state/menu.ts');
  app = await load('/src/app.tsx');
  live = await load('/src/state/live.ts');
  await load('/src/pages/Energy.tsx');
  await load('/src/energy/Electricity.tsx');
  energyParts = await load('/src/pages/energyParts.ts');
  live.startEvents();
  sockets.at(-1).open();
});
const drawn = [];
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  live.stopEvents();
  await done();
});
/** What `GET /devices` gives. */
let listed = [plug];
beforeEach(() => {
  listed = [plug];
  system.setSystem({ name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  menu.menu.value = { hidden: [], order: [], folded: false, more_options: false, technical: false, screens: {}, presets: [], left_out: [], not_shown: { menu: [], settings: [], home_screen: [] } };
  answers((method, path) => {
    if (path.startsWith('/energy')) return today;
    if (path === '/devices') return listed;
    // What the pages read: lists, here empty.
    if (path.endsWith('/channels')) return { channels: [] };
    if (path.endsWith('/commands')) return { commands: [] };
    if (path.startsWith('/notifications') || path.startsWith('/automation/') || path.startsWith('/people') || path === '/places') return [];
    return {};
  });
});

/** The shell at an address, as a reload draws it. */
async function shellAt(path) {
  entries.length = 0;
  entries.push({ path, state: null });
  go(path, null);
  const at = await draw(h(app.Shell, {}));
  drawn.push(at);
  await settle(500);
  return at;
}
const subscribed = () => sockets.at(-1).got.filter((m) => m.op === 'sub').flatMap((m) => m.topics);
const menuLinks = (at) => at.all((n) => n.localName === 'nav' && n.is('sidebar'))[0].all((n) => n.localName === 'a' && n.is('nav-link')).map((n) => n.attributes.href);

test("after a reload on a page that reads no devices, the menu's Energy is there once the devices topic's state comes", async () => {
  live.devices.value = null;
  // Automation reads its rules, not the devices.
  const at = await shellAt('/automation');
  assert.ok(!menuLinks(at).includes('/energy'), 'no devices known yet');
  // The core sends the state of a topic the page subscribed to.
  assert.ok(subscribed().includes('devices'), `the shell holds the devices topic: ${subscribed().join(', ')}`);
  sockets.at(-1).say({ type: 'state', topic: 'devices', data: [plug] });
  await settle();
  const links = menuLinks(at);
  assert.deepEqual(links.slice(links.indexOf('/plan'), links.indexOf('/plan') + 2), ['/plan', '/energy']);
});

test("someone who sees only a gas, water or heat meter has the menu's Energy and the Energy page, not that nothing counts energy; those meters' own pages no energy card", async () => {
  const meter = (cap) => ({ id: `d_${cap}`, name: cap, module: 'esphome', kind: cap, parts: [part('main', [cap])] });
  for (const cap of ['gas_meter', 'water_meter', 'heat_meter']) {
    live.devices.value = null;
    listed = [meter(cap)];
    const at = await shellAt('/energy');
    sockets.at(-1).say({ type: 'state', topic: 'devices', data: [meter(cap)] });
    await settle(300);
    assert.ok(menuLinks(at).includes('/energy'), `${cap}: the menu's Energy`);
    assert.ok(!at.textContent.includes('Nothing counts energy yet'), `${cap}: ${at.textContent}`);
    // A device's energy card is electricity's: a gas, water or heat meter alone has none.
    assert.equal(energyParts.energyCard(meter(cap)), false, cap);
  }
  assert.equal(energyParts.energyCard(plug), true);
});

test('a tab chosen on the tablist keeps the focus on it; Back to it moves the focus to the page and scrolls it to its top', async () => {
  live.devices.value = [plug];
  const at = await shellAt('/energy');
  const main = document.getElementById('main');
  const tab = (name) => at.all((n) => n.attributes.role === 'tab' && n.textContent === name)[0];
  tab('Overview').fire('keydown', { key: 'ArrowRight' });
  await settle(400);
  assert.equal(location.pathname, '/energy/electricity');
  assert.equal(document.activeElement, tab('Electricity'), 'the focus on the tab');
  const before = scrolled;
  // Another page, then Back to the tab's route.
  history.pushState(null, '', '/notifications');
  await settle(400);
  assert.equal(document.activeElement, main, 'another page: the focus to the page');
  assert.equal(scrolled, before + 1);
  back();
  await settle(400);
  assert.equal(location.pathname, '/energy/electricity');
  assert.equal(document.activeElement, main, 'Back: the focus to the page, as for any other move');
  assert.equal(scrolled, before + 2, 'and to its top');
});
