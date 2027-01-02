// The Energy page's pictures and the power now (docs/development/ui.md,
// "Energy"): the Overview's "Where the energy went" from the answer alone, a
// node only for what the home has (no grid without `grid`, the three largest
// top-level parts, everything else only when something is left), what leaves
// the house adding up to what it used here, on Now and on the home's energy
// card, read out by its label
// and hidden list, its lines still under reduced motion and for a period
// before now, a tap on the grid or a part going where it leads; "What it cost"
// as a table with its caption and header cells, a credit with its minus sign,
// the fixed charges for their days and a net total below zero; Now from the
// live topic `energy`, its picture and list following a `state` and a
// `changed` message, a stale part greyed, a line when the topic is refused or
// nothing comes within 10 s, the meters waiting for their role in plural
// forms leading to Settings › Energy; Now drawn from the live topic alone,
// never waiting on or showing the period's answer, its loading block or its
// errors; a home use below zero not known, with a line that a source is not
// counted yet; the home's energy card with the home's power from the live
// topic, never parts added up, what goes to the grid, a stale value said for
// a screen reader too, and today from the live topic or the day's answer as
// given; nodes that are no button hidden from screen readers; a part an
// energy-from-power helper counts leading to the device it counts; no
// returned row when nothing was returned; a wall panel that starts on the page
// lists Now and gives the picture about 60 % of its height.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Route, Router, Switch } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, load, openNewest, refused, requests, settle, sockets } from './harness.mjs';

globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
document.documentElement.classList ??= { add() {}, remove() {} };

const Z = 'Europe/London';
const HOUR = 3600e3;
/** Tuesday 24 November 2026, 08:00 in London. */
const TUESDAY_8 = Date.parse('2026-11-24T08:00:00Z');
const TODAY = Date.parse('2026-11-24T00:00:00Z');
const realNow = Date.now;
let now = TUESDAY_8;

let live, system, format, panelState, EnergyPage, EnergyCard;
const part = (id, caps, more) => ({ id, capabilities: caps.map((capability) => ({ capability })), ...more });
const mains = { id: 'd_mains', name: 'Mains meter', module: 'shelly', kind: 'energy_meter', parts: [part('main', ['energy_meter', 'power_measurement'], { energy: { role: 'grid' } })] };
const heat = { id: 'd_heat', name: 'Heat pump', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter', 'power_measurement'])] };
const circuit = { id: 'd_circuit', name: 'Kitchen circuit', module: 'shelly', kind: 'energy_meter', parts: [part('main', ['energy_meter'])] };
const plug = { id: 'd_plug', name: 'Kettle plug', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter', 'power_measurement'])] };
const lamp = { id: 'd_lamp', name: 'Hall lamp', module: 'zigbee', kind: 'light', parts: [part('main', ['onoff'])] };
const home = { name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'] };
const iso = (ms) => new Date(ms).toISOString();

/** An answer of `GET /energy` for today, with what a test says of it. */
const answer = (more) => ({
  from: iso(TODAY),
  to: iso(TODAY + 24 * HOUR),
  currency: 'EUR',
  price: 'fixed',
  measured_wh: 4000,
  estimated_wh: 0,
  energy_cost: 1.2,
  cost: 1.2,
  days: [{ start: iso(TODAY), measured_wh: 4000, estimated_wh: 0, cost: 1.2 }],
  hours: [{ start: iso(TODAY), measured_wh: 4000, estimated_wh: 0 }],
  parts: [{ device: 'd_heat', part: 'main', wh: 4000, cost: 1.2, estimated: false, role: 'consumer' }],
  unmetered: [],
  ...more,
});
/** A home with a grid meter: drawn and returned, a credit, the home's use, everything else, a circuit with a plug under it, the fixed charges. */
const withGrid = (more) =>
  answer({
    measured_wh: 5000,
    energy_cost: 1.8,
    fixed_cost: 4.5,
    days_charged: 30,
    cost: 1.8 + 4.5 - 0.08,
    grid: { drawn_wh: 6000, returned_wh: 1000, cost: 1.8, credit: 0.08, parts: [{ device: 'd_mains', part: 'main' }], netted: false },
    home: { wh: 5000 },
    rest: { wh: 1500, cost: 0.45 },
    parts: [
      { device: 'd_heat', part: 'main', wh: 2000, cost: 0.6, estimated: false, role: 'consumer' },
      { device: 'd_circuit', part: 'main', wh: 900, cost: 0.27, estimated: false, role: 'consumer', rest_wh: 100 },
      { device: 'd_plug', part: 'main', wh: 800, cost: 0.24, estimated: false, role: 'consumer', parent: { device: 'd_circuit', part: 'main' } },
      { device: 'd_tv', part: 'main', wh: 500, cost: 0.15, estimated: true, role: 'consumer' },
      { device: 'd_lamp', part: 'main', wh: 100, cost: 0.03, estimated: true, role: 'consumer' },
    ],
    ...more,
  });

/** The core: `/energy` as the test says, the devices; anything else empty. */
function core(energy) {
  answers((method, path) => {
    if (path.startsWith('/energy')) return energy(new URL(`http://x${path}`).searchParams);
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
const nodes = (at) => at.all((n) => n.localName === 'g' && n.is('eflow-node'));
const toneOf = (n) => ['grid', 'rest', 'device', 'estimated'].find((k) => n.is(`tone-${k}`));
const svgOf = (at) => at.all((n) => n.localName === 'svg' && n.is('eflow-svg'))[0];
const hidden = (at) => at.all((n) => n.localName === 'ul' && n.is('visually-hidden'))[0]?.all((n) => n.localName === 'li').map((n) => n.textContent) ?? [];
const button = (at, text) => at.all((n) => n.localName === 'button' && (n.textContent === text || n.attributes['aria-label'] === text))[0];
const moving = (at) => at.all((n) => n.is('is-moving')).length;

before(async () => {
  Date.now = () => now;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  panelState = await load('/src/state/panel.ts');
  ({ EnergyPage } = await load('/src/pages/Energy.tsx'));
  ({ EnergyCard } = await load('/src/home/cards/energy.tsx'));
  await load('/src/energy/Now.tsx');
  // The Overview's lazy cards, loaded here once so that each test draws them at once, not after a settle that may be short under load.
  await load('/src/energy/where.tsx');
  await load('/src/energy/costs.tsx');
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
  format.unitTable.value = {
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
    watt: { symbol: 'W', quantity: 'power', factor: 1, offset: 0 },
    kilowatt: { symbol: 'kW', quantity: 'power', factor: 1000, offset: 0 },
  };
  live.devices.value = [mains, heat, circuit, plug, lamp];
  panelState.panel.value = null;
  // Panel mode turned off opens the connection anew.
  openNewest();
  requests.length = 0;
  core(() => withGrid());
});

test('the picture has a node only for what the home has: the grid with `grid`, the three largest top-level parts, everything else while something is left', async () => {
  let { at } = await open('/energy');
  const card = at.all((n) => n.localName === 'section' && n.is('energy-where'))[0];
  assert.ok(card, 'a card of its own');
  assert.equal(card.all((n) => n.localName === 'h2')[0].textContent, 'Where the energy went');
  assert.deepEqual(nodes(at).map(toneOf), ['grid', 'device', 'device', 'estimated', 'rest']);
  // The largest by energy, not a plug whose circuit is listed, not the fourth.
  const names = nodes(at).slice(1, 4).map((n) => n.all((x) => x.localName === 'tspan' && x.is('eflow-name')).map((x) => x.textContent).join(' '));
  assert.deepEqual(names, ['Heat pump', 'Kitchen circuit', 'A device']);
  // No grid in the answer: no grid node; the one device is all the home used, or counted more than it: nothing is left.
  core(() => answer());
  ({ at } = await open('/energy'));
  assert.deepEqual(nodes(at).map(toneOf), ['device']);
  core(() => withGrid({ measured_wh: 3300, home: { wh: 3300 }, rest: { wh: -200, reason: 'meters_disagree' } }));
  ({ at } = await open('/energy'));
  assert.deepEqual(nodes(at).map(toneOf), ['grid', 'device', 'device', 'estimated']);
  // Nothing counted: no picture.
  core(() => answer({ measured_wh: 0, parts: [], energy_cost: 0, cost: 0 }));
  ({ at } = await open('/energy'));
  assert.equal(svgOf(at), undefined);
});

/** What leaves the house in the picture, each line's number as read out, "Heat pump 1.2 kWh". */
const leaves = (at) => hidden(at).filter((s) => s.startsWith('House to ')).map((s) => s.slice('House to '.length, -1).replace(': ', ' '));
const consumer = (device, wh, more) => ({ device, part: 'main', wh, estimated: false, role: 'consumer', ...more });

test('a device past the third is in everything else, so what leaves the house adds up to what it used: with a grid meter, without one, and with parts the person is not told of', async () => {
  // Seen on 13 December: 2.21 kWh used, the three largest and a rest of 480 Wh, and a TV of 75 Wh in neither.
  const parts = [consumer('d_heat', 1100), consumer('d_circuit', 350), consumer('d_plug', 205), consumer('d_tv', 75)];
  core(() => withGrid({ measured_wh: 2210, home: { wh: 2210 }, rest: { wh: 480 }, parts }));
  let { at } = await open('/energy');
  assert.deepEqual(leaves(at), ['Heat pump 1.1 kWh', 'Kitchen circuit 350 Wh', 'Kettle plug 205 Wh', 'Everything else 555 Wh']);
  // No grid or home meter, so no rest in the answer: the home used what its devices did, the fourth in everything else.
  core(() => answer({ measured_wh: 1730, parts }));
  ({ at } = await open('/energy'));
  assert.deepEqual(leaves(at), ['Heat pump 1.1 kWh', 'Kitchen circuit 350 Wh', 'Kettle plug 205 Wh', 'Everything else 75 Wh']);
  // A part in a room given to someone else counts in the home's use and is named nowhere (`hidden_parts`).
  core(() => withGrid({ measured_wh: 2210, home: { wh: 2210 }, rest: { wh: 480 }, parts: parts.filter((p) => p.device !== 'd_plug'), hidden_parts: 1 }));
  ({ at } = await open('/energy'));
  assert.deepEqual(leaves(at), ['Heat pump 1.1 kWh', 'Kitchen circuit 350 Wh', 'A device 75 Wh', 'Everything else 685 Wh']);
});

test('the circuit the car hangs on is no item, as its energy holds the car’s; what else hangs on it may be one', async () => {
  core(() =>
    withGrid({
      measured_wh: 9000,
      home: { wh: 9000 },
      rest: { wh: 500 },
      chargers: [{ device: 'd_wallbox', part: 'main', wh: 6000 }],
      parts: [
        consumer('d_circuit', 7000, { rest_wh: 200 }),
        consumer('d_wallbox', 6000, { role: 'charger', parent: { device: 'd_circuit', part: 'main' } }),
        consumer('d_heat', 1500),
        consumer('d_plug', 800, { parent: { device: 'd_circuit', part: 'main' } }),
      ],
    }),
  );
  const { at } = await open('/energy');
  assert.deepEqual(leaves(at), ['Car 6 kWh', 'Heat pump 1.5 kWh', 'Kettle plug 800 Wh', 'Everything else 700 Wh']);
});

test("the picture's label and its hidden list read the period's values; the house is the home's use, from the grid what was drawn", async () => {
  const { at } = await open('/energy');
  assert.equal(svgOf(at).attributes['aria-label'], 'The house used 5 kWh: 6 kWh from the grid. Grid: 6 kWh drawn and 1 kWh returned.');
  const said = hidden(at);
  for (const want of ['Grid: 6 kWh drawn and 1 kWh returned.', 'House: 5 kWh used and 6 kWh from the grid.', 'Heat pump: 2 kWh.', 'A device: 500 Wh and estimated.', 'Everything else: 1.6 kWh.', 'Grid to House: 6 kWh.'])
    assert.ok(said.includes(want), `${want}\n${said.join('\n')}`);
});

test("the lines move for today while it runs, stand still for a period before now and under reduced motion", async () => {
  let { at } = await open('/energy');
  assert.ok(moving(at) > 0, 'today');
  button(at, 'Previous period').click();
  await settle(300);
  assert.ok(svgOf(at), 'yesterday has its picture');
  assert.equal(moving(at), 0, 'yesterday');
  button(at, 'This week').click();
  await settle(300);
  assert.equal(moving(at), 0, 'a week, though it holds now');
  const real = globalThis.matchMedia;
  globalThis.matchMedia = (q) => ({ matches: /reduce/.test(q), addEventListener() {}, removeEventListener() {} });
  try {
    ({ at } = await open('/energy'));
    assert.ok(svgOf(at));
    assert.equal(moving(at), 0, 'less motion asked for');
  } finally {
    globalThis.matchMedia = real;
  }
});

test('a tap on the grid opens Electricity, on a part its device; a part the person does not see is no button, nor the grid on a wall panel', async () => {
  let { at, path } = await open('/energy');
  const node = (tone, i = 0) => nodes(at).filter((n) => toneOf(n) === tone)[i];
  assert.equal(node('estimated').attributes.role, undefined, 'd_tv is not a device the person sees');
  assert.equal(node('rest').attributes.role, undefined);
  node('device').fire('keydown', { key: 'Enter' });
  await settle(300);
  assert.equal(path(), '/device/d_heat');
  ({ at, path } = await open('/energy'));
  node('grid').click();
  await settle(300);
  assert.equal(path(), '/energy/electricity');
  panelState.panel.value = { page: '' };
  ({ at, path } = await open('/energy'));
  assert.equal(node('grid').attributes.role, undefined, 'Electricity is not let through on a panel');
  assert.equal(node('device').attributes.role, 'button');
});

test('"What it cost" is a table: its caption and header cells, a credit with its minus sign, the fixed charges for their days and a net total below zero', async () => {
  core(() => withGrid({ cost: -1.5 }));
  const { at } = await open('/energy');
  const table = at.all((n) => n.localName === 'table')[0];
  assert.ok(table);
  assert.equal(table.all((n) => n.localName === 'caption')[0].textContent, 'Energy and cost by source');
  assert.deepEqual(table.all((n) => n.localName === 'th' && n.attributes.scope === 'col').map((n) => n.textContent), ['Source', 'Energy', 'Cost']);
  const rows = table.all((n) => n.localName === 'tr').slice(1).map((tr) => tr.all((n) => n.localName === 'th' || n.localName === 'td').map((n) => n.textContent));
  const eur = (v) => format.money(v, 'EUR');
  assert.deepEqual(rows, [
    ['Drawn from the grid', '6 kWh', eur(1.8)],
    ['Returned to the grid', '1 kWh', eur(-0.08)],
    ['Fixed charges for 30 days', '', eur(4.5)],
    ['Net total', '', eur(-1.5)],
  ]);
  assert.match(eur(-0.08), /^[-−]/, 'the credit with its minus sign');
  assert.match(eur(-1.5), /^[-−]/);
  for (const n of table.all((x) => x.localName === 'td')) assert.ok(n.is('num'), 'numbers right-aligned');
  assert.equal(table.all((n) => n.localName === 'tfoot')[0].all((n) => n.localName === 'th')[0].attributes.scope, 'row');
  // The lines under it, the figures above it.
  assert.match(at.textContent, /Counted by Mains meter, which measures the whole home/);
  assert.deepEqual(at.all((n) => n.is('stat-value')).map((n) => n.textContent), [eur(-1.5), '5 kWh']);
  // One day's charge, and a home with no grid: the energy used with its cost.
  core(() => answer({ fixed_cost: 0.15, days_charged: 1, cost: 1.35 }));
  const one = (await open('/energy')).at.all((n) => n.localName === 'table')[0];
  assert.deepEqual(one.all((n) => n.localName === 'th' && n.attributes.scope === 'row').map((n) => n.textContent), ['Energy used', 'Fixed charges for 1 day', 'Net total']);
  // No price: energy only, and no money anywhere in the table.
  core(() => answer({ currency: undefined, cost: undefined, energy_cost: undefined, parts: [{ device: 'd_heat', part: 'main', wh: 4000, estimated: false }] }));
  const plain = (await open('/energy')).at.all((n) => n.localName === 'table')[0];
  assert.equal(plain.all((n) => n.localName === 'caption')[0].textContent, 'Energy by source');
  assert.deepEqual(plain.all((n) => n.localName === 'th' && n.attributes.scope === 'col').map((n) => n.textContent), ['Source', 'Energy']);
});

/** The power now, as the core sends it. */
const state = (more) => ({
  at: '2026-11-24T08:05:03Z',
  grid: { w: 1500 },
  home: { w: 1500 },
  devices: [
    { device: 'd_heat', part: 'main', w: 900, estimated: false },
    { device: 'd_lamp', part: 'main', w: 120, estimated: true },
    { device: 'd_plug', part: 'main', w: 60, estimated: false, stale: true },
    { device: 'd_tv', part: 'main', w: 10, estimated: true },
  ],
  measured_w: 960,
  estimated_w: 130,
  unknown_w: 410,
  ...more,
});
const say = (type, data) => sockets.at(-1).say({ type, topic: 'energy', data });
const listed = (at) =>
  at
    .all((n) => n.localName === 'section' && n.all((x) => x.localName === 'h2' && x.textContent === 'What draws power now').length)[0]
    ?.all((n) => n.is('row'))
    .map((r) => r.textContent);

test('Now follows the live topic: a state and then a change move the picture and the list; a stale part is greyed', async () => {
  const { at } = await open('/energy/now');
  assert.ok(sockets.at(-1).got.some((m) => m.op === 'sub' && m.topics.includes('energy')), 'the topic is asked for');
  assert.equal(at.all((n) => n.is('seg')).length, 0, 'no period above it');
  say('state', state({ questions: 1 }));
  await settle(200);
  assert.ok(at.textContent.includes(`As of ${format.time(Date.parse('2026-11-24T08:05:03Z'), true)}`), at.textContent);
  assert.match(svgOf(at).attributes['aria-label'], /^The house uses 1\.5 kW now: 1\.5 kW from the grid\. Grid: 1\.5 kW drawn\.$/);
  assert.deepEqual(nodes(at).map(toneOf), ['grid', 'device', 'estimated', 'device', 'rest']);
  assert.ok(nodes(at)[3].is('is-stale'), "the plug's node, its last value");
  assert.ok(hidden(at).includes('Kettle plug: 60 W and last known.'), hidden(at).join('\n'));
  assert.deepEqual(listed(at), ['Heat pump900 W', 'Hall lampEstimated120 W', 'Kettle plugLast known value60 W', 'A deviceEstimated10 W', 'Everything elsewhat the home uses beyond the parts above410 W']);
  const rows = at.all((n) => n.is('row'));
  const kettle = rows.find((r) => r.textContent.startsWith('Kettle plug'));
  assert.ok(kettle.parentNode.is('is-stale'), 'greyed');
  assert.equal(kettle.attributes.href, '/device/d_plug');
  assert.equal(rows.find((r) => r.textContent.startsWith('A device')).localName, 'div', 'a part the person does not see leads nowhere');
  // The whole object again on a change: the home returns energy.
  say('changed', state({ at: '2026-11-24T08:05:04Z', grid: { w: -800 }, home: { w: 400 }, devices: [{ device: 'd_lamp', part: 'main', w: 300, estimated: true }], unknown_w: 100 }));
  await settle(200);
  assert.equal(svgOf(at).attributes['aria-label'], 'The house uses 400 W now. Grid: 0 W drawn and 800 W returned.');
  assert.deepEqual(nodes(at).map(toneOf), ['grid', 'estimated', 'rest']);
  assert.deepEqual(listed(at), ['Hall lampEstimated300 W', 'Everything elsewhat the home uses beyond the parts above100 W']);
  assert.ok(moving(at) > 0, 'the lines move');
});

test('the picture of now adds up too, on Now and on the home’s energy card: the fourth device and what nothing measures in everything else, a plug inside the circuit that holds it', async () => {
  const { at } = await open('/energy/now');
  say('state', state());
  await settle(200);
  // 1,500 W used: the three drawing the most, and 420 W left, the 10 W of the fourth among them.
  assert.deepEqual(leaves(at), ['Heat pump 900 W', 'Hall lamp 120 W', 'Kettle plug 60 W', 'Everything else 420 W']);
  const card = await draw(h(Router, { hook: memoryLocation({ path: '/' }).hook }, h(EnergyCard, { card: { id: 'c9', type: 'energy' }, size: 'large' })));
  drawn.push(card);
  await settle(300);
  say('changed', state());
  await settle(200);
  assert.deepEqual(leaves(card), ['Heat pump 900 W', 'Hall lamp 120 W', 'Kettle plug 60 W', 'Everything else 420 W']);
  // The topic lists a circuit and the plug below it, which its device's settings name: the plug's power is inside the circuit's.
  live.devices.value = [mains, heat, circuit, { ...plug, parts: [{ ...plug.parts[0], energy: { parent: { device: 'd_circuit', part: 'main' } } }] }, lamp];
  const kitchen = { devices: [{ device: 'd_circuit', part: 'main', w: 1100, estimated: false }, { device: 'd_plug', part: 'main', w: 1000, estimated: false }, { device: 'd_lamp', part: 'main', w: 100, estimated: true }], measured_w: 1100, estimated_w: 100, unknown_w: 300 };
  say('changed', state(kitchen));
  await settle(200);
  assert.deepEqual(leaves(at), ['Kitchen circuit 1.1 kW', 'Hall lamp 100 W', 'Everything else 300 W']);
  assert.ok(listed(at).includes('Kettle plug1 kW'), 'the list still names it');
  // No grid or home meter: the home uses what its devices draw.
  say('changed', { ...state(), grid: undefined, home: undefined, unknown_w: undefined });
  await settle(200);
  assert.deepEqual(leaves(at), ['Heat pump 900 W', 'Hall lamp 120 W', 'Kettle plug 60 W', 'Everything else 10 W']);
});

test('Now says when live values are not there: the topic refused, or nothing within 10 s; never a blank page', async () => {
  // Nobody held the topic for a while: the store asks for it again, and nothing comes.
  now += 60_000;
  const real = { set: globalThis.setTimeout, clear: globalThis.clearTimeout };
  const held = [];
  globalThis.setTimeout = (f, ms, ...rest) => (ms >= 10_000 ? (held.push(f), held.length) : real.set(f, ms, ...rest));
  let at;
  try {
    ({ at } = await open('/energy/now'));
  } finally {
    Object.assign(globalThis, { setTimeout: real.set, clearTimeout: real.clear });
  }
  assert.ok(!at.textContent.includes('No live values are coming in right now.'));
  assert.equal(at.all((n) => n.is('energy-loading')).length, 1, 'waiting, not blank');
  held.forEach((f) => f());
  await settle(100);
  assert.ok(at.textContent.includes('No live values are coming in right now.'), at.textContent);
  // Refused: said at once.
  render(null, drawn.pop());
  ({ at } = await open('/energy/now'));
  sockets.at(-1).say({ type: 'error', topic: 'energy', error: { code: 'forbidden', message: 'forbidden' } });
  await settle(200);
  assert.ok(at.textContent.includes('No live values are coming in right now.'), at.textContent);
  assert.equal(svgOf(at), undefined);
  // A new connection asks again.
  live.stopEvents();
  live.startEvents();
  sockets.at(-1).open();
});

test('Now names the meters waiting for their role, in plural forms, leading to Settings › Energy', async () => {
  const { at } = await open('/energy/now');
  say('state', state({ questions: 1 }));
  await settle(200);
  const link = at.all((n) => n.localName === 'a' && n.textContent === '1 meter waits for its role')[0];
  assert.ok(link, at.textContent);
  assert.equal(link.attributes.href, '/settings/energy');
  say('changed', state({ questions: 3 }));
  await settle(200);
  assert.ok(at.textContent.includes('3 meters wait for their role'));
  say('changed', state({}));
  await settle(200);
  assert.ok(!at.textContent.includes('wait'), 'none for someone the core sends none');
});

test("the home's energy card: the home's power from the live topic, not added up from its parts, and what goes to the grid", async () => {
  // What adding up the parts would give: the grid meter's own reading.
  live.reading('d_mains', 'main', 'power_measurement', 'power').value = { device: 'd_mains', part: 'main', capability: 'power_measurement', value: 'power', data: 3000, at: iso(now), quality: 'fresh' };
  const at = await draw(h(Router, { hook: memoryLocation({ path: '/' }).hook }, h(EnergyCard, { card: { id: 'c1', type: 'energy' }, size: 'small' })));
  drawn.push(at);
  say('state', state({ grid: { w: -800 }, home: { w: 1200 } }));
  await settle(200);
  const value = () => at.all((n) => n.is('tile-state'))[0].textContent;
  assert.equal(value(), '1.2 kW');
  assert.ok(at.textContent.includes('800 W to the grid'), at.textContent);
  // Without `home`, what the parts draw, measured and estimated; drawing from the grid, no direction; the grid's last value greyed.
  assert.equal(at.all((n) => n.is('visually-hidden')).length, 0, 'nothing said of a fresh value');
  say('changed', state({ grid: { w: 500, stale: true }, home: undefined, measured_w: 900, estimated_w: 250 }));
  await settle(200);
  assert.equal(value(), '1.15 kW Last value, no reading for a while');
  assert.equal(at.all((n) => n.is('visually-hidden'))[0].textContent, ' Last value, no reading for a while', 'for a screen reader, beside the grey');
  assert.ok(!at.textContent.includes('to the grid'));
  assert.ok(at.all((n) => n.is('card-energy'))[0].is('is-stale'));
  // From large, the flow picture of now under it.
  const large = await draw(h(Router, { hook: memoryLocation({ path: '/' }).hook }, h(EnergyCard, { card: { id: 'c2', type: 'energy' }, size: 'large' })));
  drawn.push(large);
  await settle(200);
  assert.match(svgOf(large).attributes['aria-label'], /^The house uses 1\.15 kW now/);
  // A device's card is its own power, as it was.
  const own = await draw(h(Router, { hook: memoryLocation({ path: '/' }).hook }, h(EnergyCard, { card: { id: 'c3', type: 'energy', device: 'd_mains' }, size: 'small' })));
  drawn.push(own);
  assert.equal(own.all((n) => n.is('tile-state'))[0].textContent, '3 kW');
});

/** The timers of more than 5 s the page sets, to run by hand; shorter ones (the page's drawing) run as they are. */
function hourTimers() {
  const real = { set: globalThis.setTimeout, clear: globalThis.clearTimeout };
  const held = [];
  globalThis.setTimeout = (f, ms, ...rest) => {
    if (!(ms > 5_000)) return real.set(f, ms, ...rest);
    const timer = { f, ms };
    held.push(timer);
    return timer;
  };
  globalThis.clearTimeout = (x) => {
    const i = held.indexOf(x);
    if (i >= 0) held.splice(i, 1);
    else real.clear(x);
  };
  return { held, restore: () => Object.assign(globalThis, { setTimeout: real.set, clearTimeout: real.clear }) };
}
const tabNamed = (at, name) => at.all((n) => n.attributes.role === 'tab' && n.textContent === name)[0];
/** Now as it shows the power now: its picture of 1.5 kW. */
const showsNow = (at) => /^The house uses 1\.5 kW now/.test(svgOf(at)?.attributes['aria-label'] ?? '');

test('Now draws from the live topic alone: a chosen period not finished leaves it whole', async () => {
  // A chosen period whose last day is before its first: no answer is asked, and Now shows the power now.
  const { at } = await open('/energy');
  button(at, 'Chosen period').click();
  await settle(200);
  const dates = at.all((n) => n.localName === 'input' && n.attributes.type === 'date');
  dates[1].fire('input', { target: { value: '2026-01-01' } });
  await settle(200);
  assert.match(at.textContent, /Choose a last day after the first/);
  tabNamed(at, 'Now').click();
  await settle(300);
  say('changed', state());
  await settle(200);
  assert.ok(showsNow(at), 'not blank');
});

test("Now draws from the live topic alone: the period's answer failing is not said on it", async () => {
  core(() => refused(500, 'internal'));
  const { at } = await open('/energy/now');
  say('changed', state());
  await settle(200);
  assert.ok(showsNow(at));
  assert.ok(!at.textContent.includes('The energy figures could not be loaded.'), at.textContent);
});

test("Now draws from the live topic alone: a slow answer of the period holds no loading block over it", async () => {
  // A year on a small hub, still on its way.
  core(() => new Promise(() => {}));
  const { at } = await open('/energy/now');
  say('changed', state());
  await settle(200);
  assert.ok(showsNow(at));
  assert.equal(at.all((n) => n.is('energy-loading')).length, 0, "no period's loading block");
});

test("Now draws from the live topic alone: the hour's read again failing puts no \"As of\" on it", async () => {
  const timers = hourTimers();
  try {
    const { at } = await open('/energy/now');
    say('changed', state());
    await settle(200);
    core(() => refused(500, 'internal'));
    now += HOUR;
    requests.length = 0;
    timers.held.filter((x) => x.ms > 10_000).forEach((x) => x.f());
    await settle(300);
    assert.ok(requests.some((r) => r.path.startsWith('/energy?period=day')), 'read again');
    assert.ok(showsNow(at));
    assert.ok(!at.textContent.includes('the figures could not be read again'), at.textContent);
  } finally {
    timers.restore();
  }
});

/** A grid meter and a solar inverter waiting for its role: the core gives the home the grid's power, below zero. */
const unknownHome = () => state({ grid: { w: -800 }, home: { w: -800 }, unknown_w: -1890 });

test("Now's house is not known when the home's use is below zero, with a line that a source is not counted yet and Settings › Energy", async () => {
  const { at } = await open('/energy/now');
  say('changed', unknownHome());
  await settle(200);
  assert.equal(svgOf(at).attributes['aria-label'], 'What the house uses now is not known. Grid: 0 W drawn and 800 W returned.');
  assert.equal(at.all((n) => n.localName === 'text' && n.is('eflow-house-value'))[0].textContent, 'Not known');
  assert.ok(hidden(at).includes('House: Not known.'), hidden(at).join('\n'));
  assert.ok(at.textContent.includes('A source of energy is not counted yet.'), at.textContent);
  assert.equal(at.all((n) => n.localName === 'a' && n.textContent === 'Set it up')[0]?.attributes.href, '/settings/energy');
});

test("the home's card shows no figure when the home's use is below zero: Not known, the grid line kept, Settings › Energy for whoever may configure the home", async () => {
  const card = await draw(h(Router, { hook: memoryLocation({ path: '/' }).hook }, h(EnergyCard, { card: { id: 'c1', type: 'energy' }, size: 'small' })));
  drawn.push(card);
  say('changed', unknownHome());
  await settle(200);
  assert.equal(card.all((n) => n.is('tile-state'))[0].textContent, 'Not known');
  assert.ok(card.textContent.includes('800 W to the grid'), 'the grid line stays');
  assert.ok(card.textContent.includes('A source of energy is not counted yet.'));
  assert.equal(card.all((n) => n.localName === 'a' && n.textContent === 'Set it up')[0]?.attributes.href, '/settings/energy');
  // For a member, who may not configure the home: the line, no way to Settings.
  system.session.value = { person: { id: 'u_bo', name: 'Bo' }, rights: { home: 'control' } };
  await settle(100);
  assert.ok(card.textContent.includes('A source of energy is not counted yet.'));
  assert.equal(card.all((n) => n.localName === 'a').length, 0);
});

test("the home's card takes today from the live topic, else the day's answer as given; nothing added up on the card", async () => {
  // The last 24 hours' answer would give the card's own sum (100 Wh and its share of the fixed charges); the day's answer its figures.
  core((q) => (q.get('period') === 'day' ? answer({ measured_wh: 3000, estimated_wh: 500, cost: 1.5, fixed_cost: 0.15, days_charged: 1 }) : answer({ days: [{ start: iso(TODAY), measured_wh: 100, estimated_wh: 0, cost: 0.03 }], fixed_cost: 0.15, days_charged: 1 })));
  const at = await draw(h(Router, { hook: memoryLocation({ path: '/' }).hook }, h(EnergyCard, { card: { id: 'c1', type: 'energy' }, size: 'wide' })));
  drawn.push(at);
  await settle(300);
  const line = () => at.all((n) => n.is('energy-line') && !n.is('energy-dir'))[0].textContent;
  say('changed', state({ today: undefined }));
  await settle(200);
  assert.equal(line(), `Today3.5 kWh · ${format.money(1.5, 'EUR')}`);
  say('changed', state({ today: { home_wh: 3200, cost: 0.96, currency: 'EUR', at: iso(now) } }));
  await settle(200);
  assert.equal(line(), `Today3.2 kWh · ${format.money(0.96, 'EUR')}`);
});

test("the home's card from large: with the home's grid each of the 24 hours stands above zero for drawn, produced and discharged and below it for charged and returned, each in its colour, as Electricity's bars; without it, as before", async () => {
  const hourOf = (i, more) => ({ start: iso(TODAY + i * HOUR), measured_wh: 0, estimated_wh: 0, ...more });
  core(() =>
    withGrid({
      hours: [
        hourOf(0, { drawn_wh: 1500, charged_wh: 1000, home_wh: 500 }),
        hourOf(1, { drawn_wh: 200, discharged_wh: 800, home_wh: 1000 }),
        hourOf(2, { drawn_wh: 300, produced_wh: 4000, returned_wh: 800, home_wh: 3500 }),
        hourOf(3, {}),
      ],
    }),
  );
  const at = await draw(h(Router, { hook: memoryLocation({ path: '/' }).hook }, h(EnergyCard, { card: { id: 'c7', type: 'energy' }, size: 'large' })));
  drawn.push(at);
  await settle(300);
  const svg = at.all((n) => n.localName === 'svg' && n.is('energy-hours'))[0];
  const zero = Number(svg.all((n) => n.localName === 'line' && n.is('energy-zero'))[0].attributes.y1);
  const hours = svg.all((n) => n.localName === 'g' && n.is('energy-hour'));
  assert.equal(hours.length, 4);
  const num = (r, a) => Number(r.attributes[a]);
  /** Each bar of an hour: its colour and its side of zero. */
  const sides = (g) =>
    g
      .all((n) => n.localName === 'rect' && n.is('energy-bar'))
      .map((r) => `${['grid', 'sun', 'battery'].find((k) => r.is(`tone-${k}`)) ?? 'none'} ${num(r, 'y') + num(r, 'height') <= zero + 0.01 ? 'up' : num(r, 'y') >= zero - 0.01 ? 'down' : '?'}`);
  assert.deepEqual(sides(hours[0]), ['grid up', 'battery down']);
  assert.deepEqual(sides(hours[1]), ['grid up', 'battery up']);
  assert.deepEqual(sides(hours[2]), ['grid up', 'sun up', 'grid down']);
  assert.ok(hours[3].all((n) => n.localName === 'rect' && n.is('is-zero')).length === 1, 'an hour with nothing a thin rail');
  assert.ok(hours[3].is('is-now'), 'the hour now marked');
  // The largest reach above and below zero fills the height: 4.3 kWh up at 02:00, 1 kWh down at 00:00.
  const top = Math.min(...hours.flatMap((g) => g.all((n) => n.localName === 'rect' && n.is('energy-bar')).map((r) => num(r, 'y'))));
  assert.ok(Math.abs(top - 2) < 0.01 && Math.abs(zero - (2 + (46 * 4300) / 5300)) < 0.01, `${top} ${zero}`);
  // A screen reader reads each hour's streams by name with their amounts as given.
  const list = at.all((n) => n.localName === 'ul' && n.is('visually-hidden') && n.attributes['aria-label'] === 'Energy in each of the last 24 hours')[0].all((n) => n.localName === 'li').map((n) => n.textContent);
  assert.deepEqual(list.slice(0, 3), [
    `${format.time(TODAY)}: ${format.list(['Drawn from the grid 1.5 kWh', 'Into the battery 1 kWh'])}`,
    `${format.time(TODAY + HOUR)}: ${format.list(['Drawn from the grid 200 Wh', 'From the battery 800 Wh'])}`,
    `${format.time(TODAY + 2 * HOUR)}: ${format.list(['Drawn from the grid 300 Wh', 'Produced by the sun 4 kWh', 'Returned to the grid 800 Wh'])}`,
  ]);
  // Without the home's grid: one bar an hour, what was measured and estimated, from the foot, no colour of a stream.
  core(() => answer({ hours: [hourOf(0, { measured_wh: 400, estimated_wh: 100 }), hourOf(1, { measured_wh: 200 })] }));
  const plain = await draw(h(Router, { hook: memoryLocation({ path: '/' }).hook }, h(EnergyCard, { card: { id: 'c8', type: 'energy' }, size: 'large' })));
  drawn.push(plain);
  await settle(300);
  const rects = plain.all((n) => n.localName === 'rect' && n.is('energy-bar'));
  assert.equal(rects.length, 2);
  assert.ok(rects.every((r) => !['grid', 'sun', 'battery'].some((k) => r.is(`tone-${k}`))));
  assert.ok(rects.every((r) => Math.abs(num(r, 'y') + num(r, 'height') - 48) < 0.01), 'from the foot');
  assert.equal(plain.all((n) => n.is('energy-zero')).length, 0);
  const said = plain.all((n) => n.localName === 'ul' && n.attributes['aria-label'] === 'Energy in each of the last 24 hours')[0].all((n) => n.localName === 'li').map((n) => n.textContent);
  assert.deepEqual(said, [`${format.time(TODAY)}: 500 Wh`, `${format.time(TODAY + HOUR)}: 200 Wh`]);
});

test('in the picture with taps, a node that is no button is hidden from screen readers, the hidden list reading every value', async () => {
  const { at } = await open('/energy');
  const byTone = (tone) => nodes(at).filter((n) => toneOf(n) === tone);
  for (const n of [...byTone('estimated'), ...byTone('rest'), at.all((x) => x.is('eflow-house'))[0]]) {
    assert.equal(n.attributes['aria-hidden'], 'true');
    assert.equal(n.attributes.role, undefined);
  }
  for (const n of [...byTone('grid'), ...byTone('device')]) {
    assert.equal(n.attributes['aria-hidden'], undefined);
    assert.equal(n.attributes.role, 'button');
  }
  assert.ok(hidden(at).includes('A device: 500 Wh and estimated.'), 'its values in the hidden list');
});

test('a part an energy-from-power helper counts leads to the device whose power it counts, as what costs the most does', async () => {
  const helper = { id: 'd_helper', name: 'Lamp energy', module: 'helpers', kind: 'energy_meter', parts: [part('main', ['energy_meter'])] };
  live.devices.value = [...live.devices.value, helper];
  const [heatPart, , , tvPart] = withGrid().parts;
  core(() => withGrid({ parts: [heatPart, { device: 'd_helper', part: 'main', wh: 1500, cost: 0.45, estimated: false, role: 'consumer', counts: { device: 'd_lamp', part: 'main' } }, tvPart] }));
  const { at, path } = await open('/energy');
  nodes(at).filter((n) => toneOf(n) === 'device')[1].click();
  await settle(300);
  assert.equal(path(), '/device/d_lamp');
});

test('"What it cost" has no row for what was returned when nothing was', async () => {
  core(() => withGrid({ grid: { ...withGrid().grid, returned_wh: 0, credit: 0 }, cost: 6.3 }));
  const { at } = await open('/energy');
  const rows = at.all((n) => n.localName === 'th' && n.attributes.scope === 'row').map((n) => n.textContent);
  assert.deepEqual(rows, ['Drawn from the grid', 'Fixed charges for 30 days', 'Net total']);
});

/** A wall panel the hub knows, starting on the Energy page, at a route. */
async function panelAt(path) {
  answers((method, p) => {
    if (p === '/panels/pn_hall') return { id: 'pn_hall', name: 'Hall', start: 'energy', clock: false, pin: false };
    if (p.startsWith('/energy')) return withGrid();
    if (p === '/devices') return live.devices.value;
    if (p === '/places') return [];
    return {};
  });
  panelState.panel.value = { page: '', id: 'pn_hall' };
  const { Panel } = await load('/src/shell/Panel.tsx');
  const loc = memoryLocation({ path, record: true });
  const at = await draw(h(Router, { hook: loc.hook }, h(Panel, {})));
  drawn.push(at);
  await settle(500);
  return at;
}

test('a wall panel that starts on the page lists Now and gives the picture about 60 % of its height', async () => {
  globalThis.innerHeight = 800;
  try {
    const at = await panelAt('/');
    assert.deepEqual(
      at.all((n) => n.attributes.role === 'tab').map((n) => n.textContent),
      ['Overview', 'Now'],
    );
    const svg = svgOf(at);
    assert.ok(svg, 'the picture');
    const tall = Number(svg.attributes.height);
    assert.ok(tall > 0.55 * 800 && tall < 0.65 * 800, `${tall} px of 800`);
    assert.ok(Number(svg.attributes.width) <= 640 + 0.5, 'within its width');
  } finally {
    delete globalThis.innerHeight;
  }
});

test("the home's card reads Today's energy below zero as Not known, from the day's answer and from the live topic", async () => {
  core(() => answer({ measured_wh: -400, home: { wh: -400 }, cost: 0.1 }));
  const at = await draw(h(Router, { hook: memoryLocation({ path: '/' }).hook }, h(EnergyCard, { card: { id: 'c1', type: 'energy' }, size: 'wide' })));
  drawn.push(at);
  await settle(300);
  const line = () => at.all((n) => n.is('energy-line') && !n.is('energy-dir'))[0].textContent;
  say('changed', state({ today: undefined }));
  await settle(200);
  assert.equal(line(), `TodayNot known · ${format.money(0.1, 'EUR')}`);
  say('changed', state({ today: { home_wh: -400, cost: 0.1, currency: 'EUR', at: iso(now) } }));
  await settle(200);
  assert.equal(line(), `TodayNot known · ${format.money(0.1, 'EUR')}`);
});
