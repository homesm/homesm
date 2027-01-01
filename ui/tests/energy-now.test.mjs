// Now in full (docs/development/ui.md, "Energy"): the picture of the
// power now with the sun, the battery (signed from the home's side, its level)
// and the car, the house's sources from `home.from` and the lines between the
// grid, the sun and the battery from `flows` as the topic gives them, nothing
// split in the UI when it gives none; a sunny noon (the sun to the home, the
// battery and the grid) and a night (the battery into the home); one charger
// as the car, two as items, a charger's row saying it charges the car; what
// the grid carries per phase, with and without current and voltage, the
// largest phase the scale and no percentage while the contract has no fuse.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Route, Router, Switch } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, load, openNewest, requests, settle, sockets } from './harness.mjs';

globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
document.documentElement.classList ??= { add() {}, remove() {} };

const Z = 'Europe/London';
const NOW = Date.parse('2026-06-15T12:20:00Z');
const realNow = Date.now;
let now = NOW;

let live, system, format, panelState, EnergyPage;
const part = (id, caps, more) => ({ id, capabilities: caps.map((capability) => ({ capability })), ...more });
const mains = { id: 'd_mains', name: 'Mains meter', module: 'shelly', kind: 'energy_meter', parts: [part('main', ['energy_meter', 'power_measurement'], { energy: { role: 'grid' } })] };
const heat = { id: 'd_heat', name: 'Heat pump', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter', 'power_measurement'])] };
const wallbox = { id: 'd_wallbox', name: 'Wallbox', module: 'shelly', kind: 'ev_charger', parts: [part('main', ['ev_charger', 'energy_meter', 'power_measurement'], { energy: { role: 'charger' } })] };
const garage = { id: 'd_garage', name: 'Garage charger', module: 'shelly', kind: 'ev_charger', parts: [part('main', ['ev_charger', 'energy_meter', 'power_measurement'], { energy: { role: 'charger' } })] };
const home = { name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'] };

/** A sunny noon, as the contract's example: the sun 4,120 W to the grid 2,310, the battery 950 and the home 860. */
const noon = (more) => ({
  at: '2026-06-15T12:20:01Z',
  grid: { w: -2310 },
  solar: { w: 4120 },
  battery: { w: -950, level: 64 },
  home: { w: 860, from: { grid: 0, sun: 860, battery: 0, car: 0 } },
  flows: [
    { from: 'sun', to: 'grid', w: 2310 },
    { from: 'sun', to: 'battery', w: 950 },
    { from: 'sun', to: 'home', w: 860 },
  ],
  devices: [{ device: 'd_heat', part: 'main', w: 420, estimated: false }],
  measured_w: 420,
  estimated_w: 0,
  unknown_w: 440,
  ...more,
});

/** A day's answer of `GET /energy`, for the tab a tap opens. */
const day = { from: '2026-06-14T23:00:00Z', to: '2026-06-15T23:00:00Z', measured_wh: 0, estimated_wh: 0, days: [], hours: [], parts: [], unmetered: [] };
function core() {
  answers((method, path) => {
    if (path.startsWith('/energy/profile')) return { day: '2026-06-15', start: day.from, end: day.to, slot_minutes: 5, slots: 288, as_of: day.from, streams: {} };
    if (path.startsWith('/energy')) return day;
    if (path === '/devices') return live.devices.value;
    if (path === '/places') return [];
    return {};
  });
}
const drawn = [];
async function open(path) {
  const loc = memoryLocation({ path, record: true });
  const at = await draw(h(Router, { hook: loc.hook }, h(Switch, null, h(Route, { path: '/energy', component: EnergyPage }), h(Route, { path: '/energy/:tab', component: EnergyPage }), h(Route, { path: '/device/:id', component: () => h('p', null, 'device page') }))));
  drawn.push(at);
  await settle(400);
  return { at, path: () => loc.history.at(-1) };
}
const say = (data) => sockets.at(-1).say({ type: 'state', topic: 'energy', data });
const svgOf = (at) => at.all((n) => n.localName === 'svg' && n.is('eflow-svg'))[0];
const nodes = (at) => at.all((n) => n.localName === 'g' && n.is('eflow-node'));
const kinds = (at) => nodes(at).map((n) => ['grid', 'sun', 'battery', 'losses', 'car', 'rest', 'device', 'estimated'].find((k) => n.is(`tone-${k}`)));
const hidden = (at) => at.all((n) => n.localName === 'ul' && n.is('visually-hidden'))[0]?.all((n) => n.localName === 'li').map((n) => n.textContent) ?? [];
const card = (at, title) => at.all((n) => n.localName === 'section' && n.all((x) => x.localName === 'h2' && x.textContent === title).length)[0];

before(async () => {
  Date.now = () => now;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  panelState = await load('/src/state/panel.ts');
  ({ EnergyPage } = await load('/src/pages/Energy.tsx'));
  await load('/src/energy/Now.tsx');
  live.startEvents();
  sockets.at(-1).open();
});
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  Date.now = realNow;
  await done();
});
beforeEach(() => {
  now += 60_000;
  system.setSystem({ ...home, energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  format.formatPrefs.value = { timeZone: Z, temperature: 'celsius' };
  format.unitTable.value = {
    watt: { symbol: 'W', quantity: 'power', factor: 1, offset: 0 },
    kilowatt: { symbol: 'kW', quantity: 'power', factor: 1000, offset: 0 },
    ampere: { symbol: 'A', quantity: 'current', factor: 1, offset: 0 },
    volt: { symbol: 'V', quantity: 'voltage', factor: 1, offset: 0 },
  };
  live.devices.value = [mains, heat, wallbox, garage];
  panelState.panel.value = null;
  openNewest();
  requests.length = 0;
  core();
});

test('a sunny noon: the sun to the home, the battery and the grid as the topic gives the flows, the battery charging at its level', async () => {
  const { at, path } = await open('/energy/now');
  say(noon());
  await settle(200);
  assert.deepEqual(kinds(at), ['grid', 'sun', 'battery', 'device', 'rest']);
  assert.equal(svgOf(at).attributes['aria-label'], `The house uses 860 W now: 860 W from the sun. Grid: ${format.list(['0 W drawn', '2.31 kW returned'])}. Sun: 4.12 kW produced. Battery: ${format.list(['950 W charged', 'at 64%'])}.`);
  const said = hidden(at);
  for (const want of ['Sun to Grid: 2.31 kW.', 'Sun to Battery: 950 W.', 'Sun to House: 860 W.', `House: ${format.list(['860 W used', '860 W from the sun'])}.`])
    assert.ok(said.includes(want), `${want}\n${said.join('\n')}`);
  assert.ok(!said.some((s) => s.startsWith('Grid to')), 'nothing from the grid');
  // The ring is the sun's alone.
  assert.deepEqual(at.all((n) => n.is('eflow-ring')).map((n) => ['sun', 'grid', 'battery'].find((k) => n.is(`tone-${k}`))), ['sun']);
  // The sun leads to Electricity.
  nodes(at).find((n) => n.is('tone-sun')).click();
  await settle(300);
  assert.equal(path(), '/energy/electricity');
});

test('a night: the battery discharging into the home, signed from the home’s side, and the grid for the rest; a stale battery greyed', async () => {
  const { at } = await open('/energy/now');
  say(
    noon({
      grid: { w: 100 },
      solar: { w: 0 },
      battery: { w: 600, level: 40, stale: true },
      home: { w: 700, from: { grid: 100, sun: 0, battery: 600, car: 0 } },
      flows: [
        { from: 'battery', to: 'home', w: 600 },
        { from: 'grid', to: 'home', w: 100 },
      ],
    }),
  );
  await settle(200);
  const said = hidden(at);
  for (const want of ['Battery to House: 600 W.', 'Grid to House: 100 W.', `Battery: ${format.list(['600 W discharged', 'at 40%', 'last known'])}.`])
    assert.ok(said.includes(want), `${want}\n${said.join('\n')}`);
  assert.ok(nodes(at).find((n) => n.is('tone-battery')).is('is-stale'));
  assert.match(svgOf(at).attributes['aria-label'], /^The house uses 700 W now: 600 W from the battery and 100 W from the grid\./);
});

test('one charger is the car under the house, its row saying it charges the car; two stay items', async () => {
  const { at, path } = await open('/energy/now');
  say(
    noon({
      home: { w: 8260, from: { grid: 4140, sun: 4120, battery: 0, car: 0 } },
      chargers: [{ device: 'd_wallbox', part: 'main', w: 7400 }],
      devices: [
        { device: 'd_wallbox', part: 'main', w: 7400, estimated: false },
        { device: 'd_heat', part: 'main', w: 420, estimated: false },
      ],
    }),
  );
  await settle(200);
  assert.deepEqual(kinds(at), ['grid', 'sun', 'battery', 'car', 'device', 'rest']);
  const said = hidden(at);
  assert.ok(said.includes('Car: 7.4 kW charged.') && said.includes('House to Car: 7.4 kW.'), said.join('\n'));
  assert.ok(said.includes('Everything else: 440 W.'), said.join('\n'));
  assert.ok(!said.some((s) => s.startsWith('Wallbox')), 'not an item too');
  const rows = at.all((n) => n.is('row')).map((r) => r.textContent);
  assert.ok(rows.includes('WallboxCharging the car7.4 kW'), rows.join(' | '));
  assert.ok(rows.includes('Heat pump420 W'));
  nodes(at).find((n) => n.is('tone-car')).click();
  await settle(300);
  assert.equal(path(), '/device/d_wallbox');
  // Two chargers: no car, each an item.
  const two = await open('/energy/now');
  say(
    noon({
      chargers: [
        { device: 'd_wallbox', part: 'main', w: 7400 },
        { device: 'd_garage', part: 'main', w: 3700 },
      ],
      devices: [
        { device: 'd_wallbox', part: 'main', w: 7400, estimated: false },
        { device: 'd_garage', part: 'main', w: 3700, estimated: false },
      ],
    }),
  );
  await settle(200);
  assert.ok(!kinds(two.at).includes('car'));
  const items = hidden(two.at);
  assert.ok(items.includes('Wallbox: 7.4 kW.') && items.includes('Garage charger: 3.7 kW.'), items.join('\n'));
});

test('what the grid carries per phase: a bar each against the largest, with current and voltage where measured, and no percentage without a fuse', async () => {
  const { at } = await open('/energy/now');
  say(
    noon({
      phases: [
        { phase: 1, w: -900, a: 4.1, v: 231 },
        { phase: 2, w: -1500 },
        { phase: 3, w: 90 },
      ],
    }),
  );
  await settle(200);
  const c = card(at, 'What the grid carries per phase');
  assert.ok(c);
  assert.deepEqual(
    c.all((n) => n.is('row')).map((r) => r.textContent),
    ['Phase 14.1 A · 231 V900 W returned', 'Phase 21.5 kW returned', 'Phase 390 W drawn'],
  );
  const meters = c.all((n) => n.attributes.role === 'meter');
  assert.deepEqual(
    meters.map((m) => [Number(m.attributes['aria-valuenow']), Number(m.attributes['aria-valuemax'])]),
    [
      [900, 1500],
      [1500, 1500],
      [90, 1500],
    ],
  );
  assert.ok(!c.textContent.includes('%'), 'no share of a fuse');
  // No phases: no card.
  const plain = await open('/energy/now');
  say(noon());
  await settle(200);
  assert.equal(card(plain.at, 'What the grid carries per phase'), undefined);
});

test('nothing is split in the UI: with the sun and the battery but no home.from and no flows, no line into the house and none between them', async () => {
  const { at } = await open('/energy/now');
  // Drawing 500 W, the sun 3 kW, the battery charging 1 kW: which of them feeds the house is the core's to say.
  say(noon({ grid: { w: 500 }, solar: { w: 3000 }, battery: { w: -1000, level: 50 }, home: { w: 2500 }, flows: undefined }));
  await settle(200);
  assert.deepEqual(kinds(at).slice(0, 3), ['grid', 'sun', 'battery']);
  const said = hidden(at);
  assert.ok(!said.some((s) => /^(Grid|Sun|Battery) to (House|Grid|Sun|Battery): /.test(s)), said.join('\n'));
  assert.equal(svgOf(at).attributes['aria-label'].split('. ')[0], 'The house uses 2.5 kW now');
  assert.equal(at.all((n) => n.is('eflow-ring') && n.is('is-empty')).length, 1, 'an empty ring');
  // A home with only the grid: what it draws is all the house's, which needs no split.
  const plain = await open('/energy/now');
  say({ at: '2026-06-15T12:20:05Z', grid: { w: 500 }, home: { w: 500 }, devices: [], measured_w: 0, estimated_w: 0, unknown_w: 500 });
  await settle(200);
  assert.ok(hidden(plain.at).includes('Grid to House: 500 W.'), hidden(plain.at).join('\n'));
});

test('the grid’s low-carbon share now stands under the grid node with its device’s name, the green arc as long as the share; while it is not known nothing of it, never 0%', async () => {
  const em = { id: 'd_em', name: 'Electricity Maps', module: 'online', kind: 'power_grid', parts: [part('main', ['grid_mix'])] };
  live.devices.value = [mains, heat, em];
  const { at } = await open('/energy/now');
  say(noon({ grid: { w: -2310, low_carbon: { share: 62, kind: 'fossil_free', source: 'd_em' } } }));
  await settle(200);
  assert.ok(hidden(at).includes(`Grid: ${format.list(['0 W drawn', '2.31 kW returned', '62% fossil-free · Electricity Maps'])}.`), hidden(at).join('\n'));
  const arc = at.all((n) => n.localName === 'circle' && n.is('eflow-low-carbon'));
  assert.equal(arc.length, 1);
  const [on, all] = arc[0].attributes['stroke-dasharray'].split(' ').map(Number);
  assert.ok(Math.abs(on / all - 0.62) < 0.001, `${on} of ${all}`);
  // The renewable share, of a device the person does not see: no name.
  live.devices.value = [mains, heat];
  say(noon({ grid: { w: 400, low_carbon: { share: 31, kind: 'renewable', source: 'd_em' } } }));
  await settle(200);
  assert.ok(hidden(at).includes(`Grid: ${format.list(['400 W drawn', '31% renewable'])}.`), hidden(at).join('\n'));
  // Not known now: no line, no arc.
  say(noon({ grid: { w: 400, low_carbon: null } }));
  await settle(200);
  assert.ok(hidden(at).includes('Grid: 400 W drawn.'), hidden(at).join('\n'));
  assert.equal(at.all((n) => n.is('eflow-low-carbon')).length, 0);
  assert.ok(!nodes(at).find((n) => n.is('tone-grid')).textContent.includes('%'));
});
