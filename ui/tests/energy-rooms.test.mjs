// Energy per room on the Energy page (docs/contracts/api.md, "Energy"): the
// page asks for the rooms with its read; each place under the place it is in,
// the most costly first at each level and "Not in a room" last, with its
// energy, measured and estimated apart, and its cost beside it; a row opens
// to its parts, and a room whose parts are someone else's says how many are
// not shown; no card for a home with no room; every text in every language.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, everyLanguage, load, requests, settle } from './harness.mjs';

// The Overview's flow picture is drawn at its box's width; the test's page has none.
globalThis.ResizeObserver ??= class {
  observe() {}
  disconnect() {}
};

const read = (path) => JSON.parse(readFileSync(new URL(path, import.meta.url), 'utf8'));
let live, system, format, en;

const part = (id, caps) => ({ id, capabilities: caps.map((capability) => ({ capability })) });
const kettle = { id: 'd_kettle', name: 'Kettle', module: 'zigbee', kind: 'plug', place: 'p_kitchen', parts: [part('main', ['onoff', 'energy_meter'])] };
const lamp = { id: 'd_lamp', name: 'Landing lamp', module: 'zigbee', kind: 'light', place: 'p_up', parts: [part('main', ['onoff'])] };
const router = { id: 'd_router', name: 'Router', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter'])] };
const places = [
  { id: 'p_home', name: 'Home', type: 'home', order: 0 },
  { id: 'p_up', name: 'Upstairs', type: 'floor', parent: 'p_home', order: 0 },
  { id: 'p_kitchen', name: 'Kitchen', type: 'room', parent: 'p_up', order: 0 },
  { id: 'p_mia', name: 'Mia’s room', type: 'room', parent: 'p_up', order: 1 },
];
const kettlePart = { device: 'd_kettle', part: 'main', wh: 1200, cost: 0.36, estimated: false };
const lampPart = { device: 'd_lamp', part: 'main', wh: 20, cost: 0.01, estimated: true };
const rooms = [
  { place: 'p_up', parent: null, measured_wh: 1900, estimated_wh: 20, cost: 0.58, parts: [kettlePart, lampPart], hidden_parts: 2 },
  { place: 'p_kitchen', parent: 'p_up', measured_wh: 1200, estimated_wh: 0, cost: 0.36, parts: [kettlePart], hidden_parts: 0 },
  { place: null, parent: null, measured_wh: 300, estimated_wh: 0, cost: 0.09, parts: [{ device: 'd_router', part: 'main', wh: 300, cost: 0.09, estimated: false }], hidden_parts: 0 },
  { place: 'p_mia', parent: 'p_up', measured_wh: 700, estimated_wh: 0, cost: 0.21, parts: [], hidden_parts: 2 },
];

/** An answer of `GET /energy` for today with rooms. */
const use = (more) => ({
  from: '2026-11-26T23:00:00Z',
  to: '2026-11-27T23:00:00Z',
  currency: 'EUR',
  price: 'fixed',
  measured_wh: 2200,
  estimated_wh: 20,
  energy_cost: 0.67,
  cost: 0.67,
  days: [{ start: '2026-11-26T23:00:00Z', measured_wh: 2200, estimated_wh: 20, cost: 0.67 }],
  parts: [kettlePart, { device: 'd_router', part: 'main', wh: 300, cost: 0.09, estimated: false }, lampPart],
  unmetered: [],
  rooms,
  ...more,
});

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  en = (await load('/src/text/en.ts')).default;
  const unit = (symbol, quantity, factor) => ({ symbol, quantity, factor, offset: 0 });
  format.unitTable.value = { watt_hour: unit('Wh', 'energy', 1), kilowatt_hour: unit('kWh', 'energy', 1000) };
});
after(done);

beforeEach(() => {
  system.session.value = { person: { id: 'u_leo', name: 'Leo' }, rights: { home: 'control' } };
  system.setSystem({ name: 'Home', energy_on: true, version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'], energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  live.devices.value = [kettle, lamp, router];
  live.places.value = places;
});

/** The Rooms card drawn for this answer: its rows' buttons, in order. */
async function card(answer) {
  const { Rooms } = await load('/src/pages/energy/Rooms.tsx');
  const at = await draw(h(Rooms, { use: answer }));
  const rows = () => at.all((n) => n.localName === 'button' && n.is('row'));
  return { at, rows };
}

test('the Rooms tab at /energy/rooms asks for the period again with its rooms, the page’s own read as it was', async () => {
  answers((method, path) => {
    if (path.startsWith('/energy?') && path.includes('include=rooms')) return use({});
    if (path.startsWith('/energy')) return use({ rooms: undefined });
    if (path === '/devices') return [kettle, lamp, router];
    if (path === '/places') return places;
    return {};
  });
  const { TABS, routeOf, tabOf } = await load('/src/energy/slots.tsx');
  const tab = TABS.find((x) => x.id === 'rooms');
  assert.ok(tab && !tab.panel, 'a tab of its own, not on a wall panel');
  assert.equal(routeOf('rooms'), '/energy/rooms');
  assert.equal(tabOf('/energy/rooms'), 'rooms');
  assert.ok(tab.shows(use({})) && !tab.shows(use({ parts: [], hidden_parts: 0 })), 'listed only with counted parts');
  requests.length = 0;
  location.pathname = '/energy/rooms';
  try {
    const { EnergyPage } = await load('/src/pages/Energy.tsx');
    const at = await draw(h(EnergyPage, {}));
    await settle();
    const reads = requests.filter((r) => r.path.startsWith('/energy?')).map((r) => new URLSearchParams(r.path.split('?')[1]));
    // The page's own read, as it is (for a day with the morning's forecast: `include=forecast`).
    assert.ok(reads.some((q) => !(q.get('include') ?? '').split(',').includes('rooms')), 'the page’s own read: ' + JSON.stringify(requests));
    assert.ok(reads.some((q) => q.get('include') === 'rooms' && q.get('period') === 'day'), 'the tab’s, of the same period: ' + JSON.stringify(requests));
    assert.ok(at.textContent.includes('By room') && at.textContent.includes('Upstairs'), at.textContent);
    assert.ok(at.all((n) => n.attributes.role === 'tab').some((n) => n.textContent === 'Rooms' && [true, 'true'].includes(n.attributes['aria-selected'])), 'its tab is the one shown');
  } finally {
    location.pathname = '/';
  }
});

test('each place under the place it is in, the most costly first, Not in a room last', async () => {
  const { rows } = await card(use({}));
  const list = rows();
  const title = (b) => b.all((n) => n.is('row-title'))[0].textContent;
  assert.deepEqual(list.map(title), ['Upstairs', 'Kitchen', 'Mia’s room', 'Not in a room']);
  assert.deepEqual(
    list.map((b) => Number(b.parentNode.style['--depth'])),
    [0, 1, 1, 0],
    'nested by parent',
  );
  const up = list[0].textContent;
  assert.ok(up.includes('Measured 1.9 kWh, estimated 20 Wh'), up);
  assert.ok(up.includes(format.money(0.58, 'EUR')), 'money beside energy: ' + up);
  assert.ok(list.every((b) => b.getAttribute('aria-expanded') === false || b.getAttribute('aria-expanded') === 'false'), 'closed at first');
});

test('a row opens to its parts, and a room of someone else’s says how many are not shown', async () => {
  const { at, rows } = await card(use({}));
  const [up, kitchen, mia] = rows();
  kitchen.click();
  await settle();
  const parts = at.all((n) => n.is('energy-room-parts'));
  assert.equal(parts.length, 1);
  assert.ok(parts[0].textContent.includes('Kettle') && parts[0].textContent.includes('1.2 kWh'), parts[0].textContent);
  assert.ok([true, 'true'].includes(kitchen.getAttribute('aria-expanded')));
  assert.equal(kitchen.getAttribute('aria-controls'), parts[0].getAttribute('id'));
  assert.ok(mia.getAttribute('aria-controls') == null, 'only while open');
  mia.click();
  up.click();
  await settle();
  const text = at.textContent;
  assert.ok(text.includes('2 more not named'), text);
  assert.ok(text.includes('Landing lamp') && text.includes('Estimated'), text);
  // Pressed again, it closes.
  kitchen.click();
  await settle();
  assert.equal(at.all((n) => n.is('energy-room-parts')).length, 2);
});

test('a helper’s part leads to the device it counts, and a part not found takes its device’s name', async () => {
  const heater = { id: 'd_heater', name: 'Heater', module: 'zigbee', kind: 'plug', place: 'p_kitchen', parts: [part('main', ['onoff', 'power_measurement'])] };
  const helper = { id: 'd_heater_energy', name: 'Heater energy', module: 'helpers', kind: 'energy_meter', parts: [part('main', ['energy_meter'])] };
  live.devices.value = [kettle, lamp, router, heater, helper];
  const kitchen = { ...rooms[1], parts: [{ device: 'd_heater_energy', part: 'main', wh: 500, cost: 0.15, estimated: false, counts: { device: 'd_heater', part: 'main' } }, { ...kettlePart, part: 'gone' }] };
  const { at, rows } = await card(use({ rooms: [rooms[0], kitchen] }));
  rows()[1].click();
  await settle();
  const links = at.all((n) => n.is('energy-room-parts'))[0].all((n) => n.localName === 'a');
  assert.equal(links[0].getAttribute('href'), '/device/d_heater');
  assert.ok(links[0].textContent.includes('Counted from the power of Heater'), links[0].textContent);
  assert.ok(links[1].textContent.includes('Kettle') && !links[1].textContent.includes('d_kettle'), links[1].textContent);
});

/** The Overview's Always on card, beside the ranked list: nothing known. */
const alwaysOn = { watts: null, source: 'parts', measured_watts: 0, estimated_watts: 0, days: 0, from: '2026-11-20T23:00:00Z', to: '2026-11-27T23:00:00Z', parts: [], hidden_parts: 0 };

test('the ranked list says how many parts it does not name', async () => {
  answers((method, path) => {
    if (path.startsWith('/energy/always-on')) return alwaysOn;
    if (path.startsWith('/energy')) return use({ hidden_parts: 2, parts: [kettlePart] });
    if (path === '/devices') return [kettle, lamp, router];
    if (path === '/places') return places;
    return {};
  });
  const { EnergyPage } = await load('/src/pages/Energy.tsx');
  const at = await draw(h(EnergyPage, {}));
  await settle();
  const card = at.all((n) => n.is('card')).find((n) => n.textContent.startsWith('What costs the most'));
  assert.ok(card.textContent.includes('2 more not named'), card.textContent);
  answers((method, path) => (path.startsWith('/energy/always-on') ? alwaysOn : path.startsWith('/energy') ? use({ hidden_parts: 0 }) : path === '/places' ? places : [kettle, lamp, router]));
  const none = await draw(h(EnergyPage, {}));
  await settle();
  assert.ok(!none.textContent.includes('not named'), none.textContent);
});

test('no card for a home with no room', async () => {
  const { at } = await card(use({ rooms: [rooms[2]] }));
  assert.equal(at.textContent, '');
  const none = await card(use({ rooms: undefined }));
  assert.equal(none.at.textContent, '');
});

test('the tab takes an answer not of its shape as a read that failed, never drawn', async () => {
  const { RoomsTab } = await load('/src/pages/energy/Rooms.tsx');
  answers((method, path) => (path.startsWith('/energy?') ? { rooms: 'nonsense' } : {}));
  const ctx = { use: use({}), period: 'day', query: { period: 'day' }, current: true, reload() {}, wall: false };
  const at = await draw(h(RoomsTab, { ctx }));
  await settle();
  assert.equal(at.textContent, en['energy.failed']);
});

test('every text in every language, with its plural forms', () => {
  const langs = { en, ...everyLanguage() };
  for (const [l, d] of Object.entries(langs)) {
    for (const k of ['energy.rooms', 'energy.no_room']) assert.equal(typeof d[k], 'string', `${l}: ${k}`);
    assert.deepEqual(Object.keys(d['energy.not_named']).sort(), [...new Intl.PluralRules(l).resolvedOptions().pluralCategories].sort(), l);
  }
});
