// Always on and constant power (docs/development/ui.md, "Energy"): the
// Always on card's sentence, money beside the energy, and where the figure
// comes from in each case (the mains meter's quietest moments or night
// hours, the devices' own figures, estimated or measured and estimated
// apart), with fewer days said and nothing known said; its parts with their
// bars and what no device explains; the device's estimate switch "Draws this
// power all the time", which hides the power when off and saves `constant`;
// a load helper adds nothing to the home card's power now.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, requests, settle } from './harness.mjs';

// The Overview's flow picture is drawn at its box's width; the test's page has none.
globalThis.ResizeObserver ??= class {
  observe() {}
  disconnect() {}
};

let live, system, format;

const part = (id, caps, more = {}) => ({ id, capabilities: caps.map((capability) => ({ capability })), ...more });
const mains = { id: 'd_mains', name: 'Mains meter', module: 'zigbee', kind: 'energy_meter', parts: [part('main', ['power_measurement', 'energy_meter'], { energy: { role: 'grid' } })] };
const fridge = { id: 'd_fridge', name: 'Fridge plug', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'power_measurement'])] };
const router = { id: 'd_router', name: 'Router', module: 'zigbee', kind: 'router', parts: [part('main', ['temperature_measurement'], { estimate: { watts: 12, constant: true } })] };
const tv = { id: 'd_tv', name: 'Television', module: 'zigbee', kind: 'tv', parts: [part('main', ['onoff'])] };
const pump = { id: 'd_pump', name: 'Boiler pump', module: 'helpers', kind: 'helper', helper: { type: 'load', watts: 40 }, parts: [part('main', [])] };

/** What a device's energy card reads beside its figures (its calibration, its parts' roles): none here. */
const beside = (path) => (path.startsWith('/energy/calibrate') ? { jobs: [], meters: [] } : path.startsWith('/energy/roles') ? { parts: [] } : undefined);

/** An answer of `GET /energy/always-on`, with what a test says of it. */
const answer = (more) => ({
  watts: 84,
  source: 'meter',
  method: 'power',
  measured_watts: 84,
  estimated_watts: 0,
  days: 7,
  from: '2026-11-20T23:00:00Z',
  to: '2026-11-27T23:00:00Z',
  year_wh: 735840,
  year_cost: 183.96,
  currency: 'EUR',
  price: 0.25,
  rest_watts: 31,
  parts: [
    { device: 'd_fridge', part: 'main', watts: 41, estimated: false, how: 'power' },
    { device: 'd_router', part: 'main', watts: 12, estimated: true, how: 'constant' },
  ],
  ...more,
});

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  const unit = (symbol, quantity, factor) => ({ symbol, quantity, factor, offset: 0 });
  format.unitTable.value = { watt: unit('W', 'power', 1), kilowatt: unit('kW', 'power', 1000), watt_hour: unit('Wh', 'energy', 1), kilowatt_hour: unit('kWh', 'energy', 1000) };
});
after(done);

beforeEach(() => {
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', energy_on: true, version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'], energy: { price_per_kwh: 0.25, currency: 'EUR' } });
  live.devices.value = [mains, fridge, router, tv, pump];
});

/** The card's sentence and the lines under it. */
async function text(a) {
  const { alwaysOnText } = await load('/src/pages/energy/AlwaysOn.tsx');
  return alwaysOnText(answer(a));
}

test('from the mains meter’s power: the watts, money beside them, where it comes from', async () => {
  assert.deepEqual(await text({}), { headline: '84 W always on, about €184 a year', source: 'From the mains meter’s quietest moments', days: null });
});

test('from the mains meter’s energy only: its quietest night hours', async () => {
  assert.equal((await text({ method: 'quiet_hours' })).source, 'From the mains meter’s quietest night hours');
});

test('from the devices, all estimated', async () => {
  const t = await text({ source: 'parts', method: undefined, measured_watts: 0, estimated_watts: 52, watts: 52, year_cost: 113.88, rest_watts: undefined });
  assert.equal(t.headline, '52 W always on, about €114 a year');
  assert.equal(t.source, 'From your devices’ own figures (estimated)');
});

test('from the devices, measured and estimated apart', async () => {
  const t = await text({ source: 'parts', method: undefined, measured_watts: 52, estimated_watts: 32, rest_watts: undefined });
  assert.equal(t.source, 'From your devices’ own figures: measured 52 W, estimated 32 W');
});

test('from the devices, all measured; without a price, the watts alone; fewer days said', async () => {
  const t = await text({ source: 'parts', method: undefined, year_cost: undefined, currency: undefined, price: undefined, days: 3, rest_watts: undefined });
  assert.deepEqual(t, { headline: '84 W always on', source: 'From your devices’ own figures', days: 'So far from 3 days of readings.' });
  assert.equal((await text({ days: 1 })).days, 'So far from 1 day of readings.');
});

test('nothing known', async () => {
  assert.equal(await text({ watts: null, days: 0, parts: [], year_wh: undefined, year_cost: undefined }), null);
});

test('the card: the sentence, its parts with a bar each, estimates marked, what no device explains', async () => {
  answers((method, path) => (path === '/energy/always-on' ? answer({}) : {}));
  const { AlwaysOn } = await load('/src/pages/energy/AlwaysOn.tsx');
  const at = await draw(h(AlwaysOn, {}));
  await settle();
  const all = at.textContent;
  assert.ok(all.includes('84 W always on, about €184 a year'), all);
  assert.ok(all.includes('Fridge plug') && all.includes('41 W') && all.includes('Its lowest power'), all);
  assert.ok(all.includes('Router') && all.includes('Draws it all the time') && all.includes('Estimated'), all);
  assert.ok(all.includes('Not explained by a device: 31 W'), all);
  assert.equal(at.all((n) => n.attributes.role === 'meter').length, 3, 'a bar each, and the rest');
  assert.ok(!all.includes('not named'), all);
  // A part in a room given to someone else: counted, not named.
  live.devices.value = [...live.devices.value];
  answers((method, path) => (path === '/energy/always-on' ? answer({ hidden_parts: 1 }) : {}));
  const hidden = await draw(h(AlwaysOn, {}));
  await settle();
  assert.ok(hidden.textContent.includes('1 more not named'), hidden.textContent);
  // The devices named say more than the meter: said, no bar below zero. (A change of the devices reads it again.)
  live.devices.value = [...live.devices.value];
  answers((method, path) => (path === '/energy/always-on' ? answer({ rest_watts: -5 }) : {}));
  const over = await draw(h(AlwaysOn, {}));
  await settle();
  assert.ok(over.textContent.includes('The devices named say 5 W more than the mains meter.'), over.textContent);
  assert.equal(over.all((n) => n.attributes.role === 'meter').length, 2);
  // Nothing known yet.
  live.devices.value = [...live.devices.value];
  answers((method, path) => (path === '/energy/always-on' ? answer({ watts: null, days: 0, parts: [] }) : {}));
  const none = await draw(h(AlwaysOn, {}));
  await settle();
  assert.ok(none.textContent.includes('Not known yet'), none.textContent);
});

test('the estimate switch: drawn all the time hides the power when off and saves constant', async () => {
  const empty = { from: '2026-11-26T23:00:00Z', to: '2026-11-27T23:00:00Z', measured_wh: 0, estimated_wh: 0, days: [], parts: [], unmetered: [{ device: 'd_tv', part: 'main', kind: 'tv', suggested_watts: 80 }] };
  answers((method, path, body) => {
    if (method === 'PATCH' && path === '/devices/d_tv') return { ...tv, parts: [part('main', ['onoff'], { estimate: body.parts.main.estimate })] };
    if (beside(path)) return beside(path);
    if (path.startsWith('/energy')) return empty;
    return {};
  });
  const { EnergyCard } = await load('/src/pages/EnergyCard.tsx');
  const at = await draw(h(EnergyCard, { device: tv }));
  await settle();
  const row = () => at.all((n) => n.is('switch-row') && n.textContent.startsWith('Draws this power all the time'))[0];
  assert.ok(row(), at.textContent);
  assert.ok(at.textContent.includes('Power when off'), 'the power when off, under More');
  row().all((n) => n.attributes.role === 'switch')[0].click();
  await settle(20);
  assert.ok(!at.textContent.includes('Power when off'), 'hidden while it draws all the time');
  assert.ok(at.textContent.includes('Power all the time'), at.textContent);
  requests.length = 0;
  at.all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  const sent = requests.find((r) => r.method === 'PATCH');
  assert.deepEqual(sent?.body, { parts: { main: { estimate: { watts: 80, constant: true } } } });
});

test('a part that does not switch: its constant estimate shown as such, with no switch', async () => {
  answers((method, path) => beside(path) ?? (path.startsWith('/energy') ? { from: '2026-11-26T23:00:00Z', to: '2026-11-27T23:00:00Z', measured_wh: 0, estimated_wh: 288, days: [], parts: [], unmetered: [] } : {}));
  const { EnergyCard } = await load('/src/pages/EnergyCard.tsx');
  const at = await draw(h(EnergyCard, { device: router }));
  await settle();
  assert.ok(at.textContent.includes('Its energy is estimated as drawn all the time.'), at.textContent);
  assert.ok(!at.all((n) => n.is('switch-row') && n.textContent.startsWith('Draws this power')).length, 'nothing to switch');
  const { energyCard } = await load('/src/pages/energyParts.ts');
  assert.ok(energyCard(pump), 'a load has the energy card');
});

test('a load helper adds nothing to the home card’s power now: it measures none, and the home’s power is the live topic, which leaves helpers out', async () => {
  const { homeMeasuresPower } = await load('/src/home/cards/energy.tsx');
  assert.equal(homeMeasuresPower([router, pump]), false, 'with nothing that measures power, the card shows today');
  assert.equal(homeMeasuresPower([fridge, router, pump]), true);
});

/** The Energy page with an answer of `GET /energy` and of always on; the requests it made. */
async function energyPage(use) {
  answers((method, path) => {
    if (path.startsWith('/energy/always-on')) return answer({});
    if (path.startsWith('/energy')) return use;
    if (path === '/devices') return [mains, fridge, router, tv, pump];
    if (path === '/places') return [];
    return {};
  });
  requests.length = 0;
  const { EnergyPage } = await load('/src/pages/Energy.tsx');
  const at = await draw(h(EnergyPage, {}));
  await settle();
  return at;
}

const today = {
  from: '2026-11-26T23:00:00Z',
  to: '2026-11-27T23:00:00Z',
  currency: 'EUR',
  price: 'fixed',
  measured_wh: 0,
  estimated_wh: 288,
  energy_cost: 0.07,
  cost: 0.07,
  days: [{ start: '2026-11-26T23:00:00Z', measured_wh: 0, estimated_wh: 288, cost: 0.07 }],
  parts: [{ device: 'd_router', part: 'main', wh: 288, cost: 0.07, estimated: true, watts: 12, constant: true }],
  unmetered: [],
};

test('what costs the most names a constant part as drawn all the time', async () => {
  const at = await energyPage(today);
  assert.ok(at.textContent.includes('288 Wh · Draws 12 W all the time (estimated)'), at.textContent);
  assert.ok(!at.textContent.includes('when on'), at.textContent);
});

test('the Always on card is an Overview card, right after what costs the most and before the devices with no meter', async () => {
  const { CARDS } = await load('/src/energy/slots.tsx');
  const order = [...CARDS].sort((a, b) => a.order - b.order).map((c) => c.id);
  assert.deepEqual(order.slice(order.indexOf('ranked'), order.indexOf('ranked') + 2), ['ranked', 'always_on']);
  assert.ok(order.indexOf('always_on') < order.indexOf('unmetered'), order.join());
  const at = await energyPage({ ...today, unmetered: [{ device: 'd_tv', part: 'main', kind: 'tv', suggested_watts: 80 }] });
  // The Overview's cards that are chunks of their own come in as each is loaded: tonight's plan among them.
  for (let i = 0; i < 50 && !at.all((n) => n.is('card-title')).some((n) => n.textContent === 'Tonight'); i++) await settle(100);
  const titles = at.all((n) => n.is('card-title')).map((n) => n.textContent);
  const these = ['What costs the most', 'Always on', 'Tonight', 'Devices with no meter'];
  assert.deepEqual(
    titles.filter((x) => these.includes(x)),
    these,
    titles.join(' | '),
  );
});

test('the Always on card is asked once, not again for another period', async () => {
  const at = await energyPage(today);
  const asked = () => requests.filter((r) => r.path === '/energy/always-on').length;
  assert.equal(asked(), 1);
  at.all((n) => n.localName === 'button' && n.textContent === 'This week')[0].click();
  await settle();
  assert.ok(requests.some((r) => r.path.startsWith('/energy?period=week')), 'the week was asked');
  assert.equal(asked(), 1, 'always on is not asked again');
  assert.ok(at.textContent.includes('84 W always on'), at.textContent);
});

test('a device with no energy card is offered "Draws power all the time?" on its first such part, a battery device not', async () => {
  const { constantOffer, energyCard } = await load('/src/pages/energyParts.ts');
  const nas = { id: 'd_nas', name: 'NAS', module: 'zigbee', kind: 'sensor', parts: [part('main', ['temperature_measurement']), part('disk', ['temperature_measurement'])] };
  const sensor = { id: 'd_sensor', name: 'Hall sensor', module: 'zigbee', kind: 'sensor', parts: [part('main', ['temperature_measurement', 'battery'])] };
  assert.equal(constantOffer(nas)?.id, 'main');
  assert.equal(constantOffer(router)?.id, 'main', 'still offered once set: it keeps the small entry');
  assert.ok(!energyCard(router));
  assert.equal(constantOffer(sensor), undefined, 'a battery draws nothing from the mains');
  assert.equal(constantOffer(tv), undefined, 'one that switches has the energy card');
  assert.equal(constantOffer(pump), undefined, 'a load helper has the energy card');
  assert.equal(constantOffer(mains), undefined);
});

test('the entry saves the watts as a constant estimate, and removes it', async () => {
  answers((method, path, body) => (method === 'PATCH' ? { ...router, parts: [part('main', ['temperature_measurement'], body.parts.main.estimate ? { estimate: body.parts.main.estimate } : {})] } : {}));
  const { ConstantEntry } = await load('/src/pages/EnergyCard.tsx');
  const bare = { ...router, parts: [part('main', ['temperature_measurement'])] };
  const at = await draw(h(ConstantEntry, { device: bare, part: bare.parts[0] }));
  await settle();
  assert.equal(at.all((n) => n.localName === 'summary')[0].textContent, 'Draws power all the time?');
  assert.ok(!at.all((n) => n.localName === 'details')[0].attributes.open, 'collapsed');
  const input = at.all((n) => n.localName === 'input')[0];
  input.value = '12';
  input.fire('input');
  await settle(20);
  requests.length = 0;
  at.all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'PATCH')?.body, { parts: { main: { estimate: { watts: 12, constant: true } } } });

  const set = await draw(h(ConstantEntry, { device: router, part: router.parts[0] }));
  await settle();
  assert.ok(set.textContent.includes('Draws 12 W all the time (estimated)'), set.textContent);
  requests.length = 0;
  set.all((n) => n.localName === 'button' && n.textContent === 'Remove')[0].click();
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'PATCH')?.body, { parts: { main: { estimate: null } } });
});
