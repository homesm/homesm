// Settings › Energy (docs/development/ui.md, "Energy"), with the core's
// answers played by the test: a part's role offered only from those that fit
// it, a parent cycle the core refuses said at its field, a meter's phases
// named under it with no role of their own; a price changed from a day in
// the middle of a month sending both tariffs with their days; the rate a
// device's price was converted at and its day, or why it is not used; a
// country's preset filling the VAT and the surcharge with its day and
// source; time-of-use bands with a gap refused before saving, at its place;
// the role questions answered with Yes and Not this one, here and first on
// the Energy page's Overview for whoever may configure the home while one
// waits; the section and "Set the price" only for whoever may configure the
// home, Settings › Home without its old price; a device's energy card naming
// its part's role, with no whole-home switch; and a meter replaced. And: an
// ended tariff opened by a fault never closed from the page; a preset's
// emptied surcharge only over a preset's own figure, its period in words. And
// the two ways an Overview card is a chunk of its own (energy/quiet.tsx):
// nothing while it loads for one that may say nothing, a block of its height
// and its own failure line for one that always shows.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Route, Router, Switch } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, load, refused, requests, settle } from './harness.mjs';

globalThis.ResizeObserver ??= class {
  observe() {}
  disconnect() {}
};
document.documentElement.classList ??= { add() {}, remove() {} };

const Z = 'Europe/London';
/** Tuesday 10 November 2026, noon in London. */
const NOW = Date.parse('2026-11-10T12:00:00Z');
const realNow = Date.now;
/** The clock as the page reads it: on by two minutes for each test, so that no roles read in one are kept for the next. */
let now = NOW;
let live, system, format, menu, EnergySetupSection, EnergyPage, SettingsPage, EnergyCard;

const part = (id, caps, more) => ({ id, capabilities: caps.map((capability) => ({ capability })), ...more });
const dev = (id, name, kind, parts, more) => ({ id, name, module: 'zigbee', kind, parts, home: 'p_home', ...more });
const mains = dev('d_mains', 'Mains meter', 'power_meter', [part('main', ['energy_meter']), part('l1', ['power_measurement'], { name: 'Phase 1' }), part('l2', ['power_measurement'], { name: 'Phase 2' })]);
const circuit = dev('d_circuit', 'Kitchen circuit', 'power_meter', [part('main', ['energy_meter'])]);
const plug = dev('d_plug', 'Fridge plug', 'plug', [part('main', ['onoff', 'energy_meter'])]);
const lamp = dev('d_lamp', 'Hall lamp', 'light', [part('main', ['onoff'])]);
const fresh = dev('d_new', 'New meter', 'power_meter', [part('main', ['energy_meter'])]);
const inverter = dev('d_inv', 'Roof inverter', 'solar_inverter', [part('pv', ['energy_meter'], { name: 'Panels' }), part('ac', ['energy_meter'], { name: 'AC output' })]);
const prices = dev('d_prices', 'Electricity price', 'power_grid', [part('now', ['electricity_price'])], { module: 'online' });
const DEVICES = [mains, circuit, plug, lamp, fresh, inverter, prices];

const METER = ['grid', 'solar', 'battery', 'charger', 'consumer', 'home'];
const rolePart = (device, p, role, more) => ({ device, part: p, ...(role ? { role } : {}), source: 'default', fits: METER, invert: false, excluded: false, net: false, ...more });
const phase = (p) => rolePart('d_mains', p, undefined, { source: 'phase', phase_of: { device: 'd_mains', part: 'main' } });
/** `GET /energy/roles`, with what a test says of it. */
const rolesOf = (more) => ({
  parts: [
    rolePart('d_mains', 'main', 'grid', { source: 'set', net: true }),
    phase('l1'),
    phase('l2'),
    rolePart('d_circuit', 'main', 'consumer'),
    rolePart('d_plug', 'main', 'consumer', { parent: { device: 'd_circuit', part: 'main' } }),
    rolePart('d_lamp', 'main', 'consumer', { fits: ['consumer'] }),
  ],
  questions: [],
  unassigned: [],
  settings: { phases_apart: false },
  ...more,
});
const fixed = (per_unit) => ({ kind: 'fixed', per_unit });
/** `GET /energy/tariffs`: the home's own, its electricity's as a test gives them. */
const tariffsOf = (electricity, more) => ({ own: true, currency: 'EUR', media: { electricity: { tariffs: electricity } }, ...more });
const TEDB = 'https://ec.europa.eu/taxation_customs/tedb/';
const preset = (zone, country, currency, vat, surcharge, components = []) => ({ zone, country, currency, vat, surcharge, components, as_of: '2026-11-28', source: TEDB });
const NETWORK = 'https://ec.europa.eu/eurostat/databrowser/view/nrg_pc_204_c/default/table';
const TAXES = 'https://ec.europa.eu/eurostat/databrowser/view/nrg_pc_204/default/table';
/** An answer of `GET /energy`. */
const use = {
  from: '2026-11-10T00:00:00Z',
  to: '2026-11-11T00:00:00Z',
  currency: 'EUR',
  price: 'fixed',
  measured_wh: 4000,
  estimated_wh: 0,
  energy_cost: 1.2,
  cost: 1.2,
  days: [{ start: '2026-11-10T00:00:00Z', measured_wh: 4000, estimated_wh: 0, cost: 1.2 }],
  parts: [{ device: 'd_circuit', part: 'main', wh: 4000, cost: 1.2, estimated: false, role: 'consumer' }],
  unmetered: [],
};

const home = { name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'] };
const admin = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
const configure = { person: { id: 'u_cy', name: 'Cy' }, rights: { home: 'configure' } };
const member = { person: { id: 'u_bo', name: 'Bo' }, rights: { home: 'control' } };

let roles, tariffs, presets;
/** The core: the roles (an answer takes its question away), the tariffs (a PUT answers what it was sent), the presets, the devices; `over` for a test's own. */
function core(over) {
  answers((method, path, body) => {
    const said = over?.(method, path, body);
    if (said !== undefined) return said;
    if (path === '/energy/roles/answer') {
      roles = { ...roles, questions: roles.questions.filter((q) => !(q.device === body.device && q.ask === body.ask)) };
      return roles;
    }
    if (path.startsWith('/energy/roles')) return roles;
    if (path === '/energy/tariffs/presets') return presets;
    if (path === '/energy/tariffs') return method === 'PUT' ? { own: true, ...body } : tariffs;
    if (path === '/system') return system.system.value;
    if (path === '/devices') return live.devices.value;
    if (path.startsWith('/devices/')) return live.devices.value.find((d) => path === `/devices/${d.id}`);
    if (path === '/places') return [];
    if (path.startsWith('/energy')) return use;
    return {};
  });
}

const drawn = [];
async function shown(vnode, ms = 300) {
  const at = await draw(vnode);
  drawn.push(at);
  await settle(ms);
  return at;
}
const section = () => shown(h(EnergySetupSection, {}));
/** A page at a route, as the app's routes draw it. */
async function routed(path, routes) {
  const loc = memoryLocation({ path, record: true });
  const at = await shown(h(Router, { hook: loc.hook }, h(Switch, null, ...routes.map(([p, component]) => h(Route, { path: p, component })))), 500);
  return { at, path: () => loc.history.at(-1) };
}
const energyPage = () => routed('/energy', [['/energy', EnergyPage]]);
const settingsAt = (path) => routed(path, [['/settings', SettingsPage], ['/settings/:section', SettingsPage]]);

/** The field a label names, inside a part of the page. */
function byLabel(scope, label) {
  const l = scope.all((n) => n.localName === 'label' && n.textContent === label)[0];
  assert.ok(l, `no field "${label}" in: ${scope.textContent.slice(0, 400)}`);
  return scope.all((n) => n.attributes.id === l.attributes.for)[0];
}
/** The whole field (label, control, hint or error) a label names. */
function fieldOf(scope, label) {
  let x = byLabel(scope, label);
  while (x && !x.is('field')) x = x.parentNode;
  return x;
}
/** What a field holds, as Preact set it. */
const valueOf = (scope, label) => {
  const x = byLabel(scope, label);
  return x.value ?? x.attributes.value;
};
const button = (scope, text) => scope.all((n) => n.localName === 'button' && n.textContent === text)[0];
const options = (select) => select.all((n) => n.localName === 'option').map((o) => o.textContent);
const choose = (select, value) => select.fire('change', { target: { value } });
const type = (input, value) => input.fire('input', { target: { value } });
const partRow = (at, name) => at.all((n) => n.localName === 'details' && n.is('energy-part')).find((d) => d.all((x) => x.is('row-title'))[0]?.textContent === name);
const tariffBox = (at, head) => at.all((n) => n.localName === 'details' && n.is('energy-tariff')).find((d) => d.all((x) => x.is('energy-tariff-head'))[0]?.textContent === head);
const card = (at, title) => at.all((n) => n.localName === 'section' && n.is('card')).find((c) => c.all((x) => x.is('card-title'))[0]?.textContent === title);
const sent = (path, method = 'POST') => requests.filter((r) => r.method === method && r.path === path).map((r) => r.body);
const ref = (device, p) => JSON.stringify([device, p]);

before(async () => {
  Date.now = () => now;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  menu = await load('/src/state/menu.ts');
  ({ EnergySetupSection } = await load('/src/pages/settings/EnergySetup.tsx'));
  ({ EnergyPage } = await load('/src/pages/Energy.tsx'));
  ({ SettingsPage } = await load('/src/pages/Settings.tsx'));
  ({ EnergyCard } = await load('/src/pages/EnergyCard.tsx'));
  // The parts loaded when first shown, loaded here once so that each test draws them at once.
  await load('/src/energy/QuestionsCard.tsx');
});
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  Date.now = realNow;
  await done();
});
beforeEach(() => {
  now += 2 * 60_000;
  system.setSystem({ ...home, energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  system.session.value = admin;
  menu.menu.value = { hidden: [], order: [], folded: false, more_options: false, technical: false, screens: {}, presets: [], left_out: [], not_shown: { menu: [], settings: [], home_screen: [] } };
  format.unitTable.value = {
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
  };
  live.devices.value = DEVICES;
  roles = rolesOf();
  tariffs = tariffsOf([{ valid_from: null, price: fixed(0.3) }]);
  presets = [];
  requests.length = 0;
  core();
});

test("the role choice offers only the part's fits; a parent cycle the core refuses shows at its field; a meter's phases are named under it, with no role", async () => {
  const at = await section();
  assert.deepEqual(options(byLabel(partRow(at, 'Mains meter'), 'Role')), ['Grid meter', 'Solar inverter', 'Home battery', 'EV charger', 'Consumer', 'Home use meter']);
  assert.deepEqual(options(byLabel(partRow(at, 'Hall lamp'), 'Role')), ['Consumer'], 'an estimate fits a consumer only');
  const meter = partRow(at, 'Mains meter');
  assert.match(meter.textContent, /Its phases: Phase 1 and Phase 2/);
  assert.match(meter.textContent, /Split from a net meter/);
  assert.equal(partRow(at, 'Mains meter · Phase 1'), undefined, 'a phase has no row and no role choice of its own');
  // A role chosen is sent as the part's energy settings.
  choose(byLabel(partRow(at, 'Kitchen circuit'), 'Role'), 'home');
  await settle(300);
  assert.deepEqual(sent('/devices/d_circuit', 'PATCH'), [{ parts: { main: { energy: { role: 'home' } } } }]);
  // The circuit under the plug below it: the core refuses the cycle, and says so at the field.
  core((method, path) => (method === 'PATCH' && path === '/devices/d_circuit' ? { refusedWith: 422, error: { code: 'invalid', field: '/parts/main/energy/parent', message: 'a cycle: Kitchen circuit, Fridge plug, Kitchen circuit' } } : undefined));
  const parent = byLabel(partRow(at, 'Kitchen circuit'), 'Counted inside');
  assert.deepEqual(options(parent), ['Nothing: on its own', 'Fridge plug', 'Hall lamp'], 'consumers only, not itself');
  requests.length = 0;
  choose(parent, ref('d_plug', 'main'));
  await settle(300);
  assert.deepEqual(sent('/devices/d_circuit', 'PATCH'), [{ parts: { main: { energy: { parent: { device: 'd_plug', part: 'main' } } } } }]);
  assert.match(fieldOf(partRow(at, 'Kitchen circuit'), 'Counted inside').textContent, /Not accepted: a cycle: Kitchen circuit, Fridge plug, Kitchen circuit/);
  assert.doesNotMatch(fieldOf(partRow(at, 'Kitchen circuit'), 'Role').textContent, /Not accepted/, 'at its own field only');
});

test('a tariff change mid-month: "Change from…" the 15th sends both tariffs with their days', async () => {
  tariffs = tariffsOf([{ valid_from: null, price: fixed(0.3), standing_charge: { amount: 12, per: 'month' } }]);
  const at = await section();
  assert.match(tariffBox(at, 'From the start').textContent, /In force/);
  button(at, 'Change from…').click();
  await settle();
  type(byLabel(at, 'The new price holds from'), '2026-11-15');
  await settle();
  button(at, 'Add').click();
  await settle();
  const next = tariffBox(at, `From ${format.calendarDay('2026-11-15')}`);
  assert.ok(next, at.textContent);
  assert.match(next.textContent, /Next/, 'not in force yet on the 10th');
  assert.match(tariffBox(at, 'From the start').textContent, /In force/, 'the one before is kept');
  assert.equal(valueOf(next, 'Price per kWh'), '0.3', 'it starts from the price before it');
  type(byLabel(next, 'Price per kWh'), '0,32');
  await settle();
  // A second price from the same day is refused where it is chosen.
  button(at, 'Change from…').click();
  await settle();
  type(byLabel(at, 'The new price holds from'), '2026-11-15');
  await settle();
  button(at, 'Add').click();
  await settle();
  assert.match(fieldOf(at, 'The new price holds from').textContent, /A price already starts on this day\./);
  button(at, 'Cancel').click();
  await settle();
  button(at, 'Save').click();
  await settle(300);
  assert.deepEqual(sent('/energy/tariffs', 'PUT'), [
    {
      currency: 'EUR',
      media: {
        electricity: {
          tariffs: [
            { valid_from: null, price: { kind: 'fixed', per_unit: 0.3 }, standing_charge: { amount: 12, per: 'month' } },
            { valid_from: '2026-11-15', price: { kind: 'fixed', per_unit: 0.32 }, standing_charge: { amount: 12, per: 'month' } },
          ],
        },
      },
    },
  ]);
  assert.ok(requests.some((r) => r.path === '/system'), 'the summary the other pages read is read again');
});

test("under a device price, the rate it was converted at and that rate's day; with no rate and none typed, why it is not used", async () => {
  system.setSystem({ ...home, energy: { currency: 'DKK' } });
  tariffs = tariffsOf([{ valid_from: null, price: { kind: 'device', device: 'd_prices', factor: 1, surcharge: 0.5978, vat: 25, fallback: 0.3 } }], { currency: 'DKK' });
  const put = (value, data) =>
    (live.reading('d_prices', 'now', 'electricity_price', value).value = data === undefined ? undefined : { device: 'd_prices', part: 'now', capability: 'electricity_price', value, data, at: '2026-11-10T11:00:00Z', quality: 'fresh' });
  try {
    put('currency', 'DKK');
    put('exchange_rate', 7.4737);
    put('exchange_rate_day', '2026-11-09');
    // In a home far east of UTC the rate's day is still its own day.
    system.setSystem({ ...home, time_zone: 'Pacific/Kiritimati', energy: { currency: 'DKK' } });
    const at = await section();
    const line = () => at.all((n) => n.is('energy-converted'))[0]?.textContent;
    assert.equal(line(), `Converted at 7.4737 DKK per euro, the European Central Bank’s rate of ${format.calendarDay('2026-11-09')}.`);
    assert.notEqual(format.calendarDay('2026-11-09'), format.date('2026-11-09T13:00:00Z'), 'noon in Frankfurt is the next day there');
    // A rate typed in the device's set-up has no day.
    put('exchange_rate_day', undefined);
    await settle();
    assert.equal(line(), 'Converted at 7.4737 DKK per euro, as typed in its set-up.');
    // Neither: no price, and why.
    put('exchange_rate', undefined);
    await settle();
    assert.equal(line(), 'No exchange rate for DKK yet, and none typed in its set-up: until there is one, its hours take the price for when it gives none.');
    // Prices in euros for a home in kroner: the core does not use them.
    put('currency', 'EUR');
    await settle();
    assert.equal(line(), 'Prices from Electricity price are in EUR and the home’s are in DKK, so they are not used: its hours take the price for when it gives none.');
    // Before the part's currency is read, or while it is not fresh, nothing is said: no currency is assumed.
    put('currency', undefined);
    await settle();
    assert.equal(line(), undefined, 'no currency read: nothing said');
    live.reading('d_prices', 'now', 'electricity_price', 'currency').value = { device: 'd_prices', part: 'now', capability: 'electricity_price', value: 'currency', data: 'DKK', at: '2026-11-10T11:00:00Z', quality: 'stale' };
    await settle();
    assert.equal(line(), undefined, 'a currency not fresh: nothing said');
    // A price device in the home's euros says nothing more.
    system.setSystem(home);
    tariffs = tariffsOf([{ valid_from: null, price: { kind: 'device', device: 'd_prices', fallback: 0.3 } }]);
    const euros = await section();
    assert.equal(euros.all((n) => n.is('energy-converted')).length, 0);
  } finally {
    for (const v of ['currency', 'exchange_rate', 'exchange_rate_day']) put(v, undefined);
  }
});

test('a country preset fills the VAT and the surcharge, naming its day and its source', async () => {
  tariffs = tariffsOf([{ valid_from: null, price: { kind: 'device', device: 'd_prices', fallback: 0.3 } }]);
  presets = [
    preset('DE-LU', 'DE', 'EUR', 19, 0.1783, [
      { name: 'network', per_kwh: 0.113, period: '2025', source: NETWORK },
      { name: 'taxes', per_kwh: 0.0653, period: '2026-H1', source: TAXES },
    ]),
    preset('NL', 'NL', 'EUR', 21, null),
    preset('DK1', 'DK', 'DKK', 25, 0.5978),
  ];
  const at = await section();
  const box = tariffBox(at, 'From the start');
  const said = () => box.all((n) => n.localName === 'p' && n.textContent.startsWith('Filled in'))[0];
  choose(byLabel(box, 'Country preset'), 'DE-LU');
  await settle();
  assert.equal(valueOf(box, 'VAT'), '19');
  assert.equal(valueOf(box, 'Surcharge per kWh'), '0.1783');
  assert.equal(valueOf(box, 'Factor'), '1');
  assert.ok(said().textContent.startsWith(`Filled in: VAT ${format.percent(19, 1)} and the usual surcharge of ${format.money(0.1783, 'EUR', 4)} per kWh in Germany, as of ${format.calendarDay('2026-11-28')}. Check them against your bill.`), said().textContent);
  // The VAT's source, and the surcharge's own, each with its period.
  assert.deepEqual(
    said().all((n) => n.localName === 'a').map((a) => [a.textContent, a.attributes.href]),
    [
      ['VAT', TEDB],
      ['network charges, 2025', NETWORK],
      ['taxes and levies, first half of 2026', TAXES],
    ],
  );
  // No published surcharge: the field is emptied, never another country's figure, and the person types theirs.
  choose(byLabel(box, 'Country preset'), 'NL');
  await settle();
  assert.equal(valueOf(box, 'VAT'), '21');
  assert.equal(valueOf(box, 'Surcharge per kWh'), '');
  assert.match(said().textContent, /No average surcharge is published there: type yours from your bill\./);
  assert.deepEqual(said().all((n) => n.localName === 'a').map((a) => a.textContent), ['VAT']);
  // A surcharge in another currency than the home's: the VAT alone, the field emptied too.
  choose(byLabel(box, 'Country preset'), 'DE-LU');
  await settle();
  choose(byLabel(box, 'Country preset'), 'DK1');
  await settle();
  assert.equal(valueOf(box, 'VAT'), '25');
  assert.equal(valueOf(box, 'Surcharge per kWh'), '');
  assert.match(said().textContent, /Its usual surcharge is in DKK and the home’s prices in EUR: type yours from your bill\./);
  choose(byLabel(box, 'Country preset'), 'DE-LU');
  await settle();
  button(at, 'Save').click();
  await settle(300);
  assert.deepEqual(sent('/energy/tariffs', 'PUT')[0].media.electricity.tariffs[0].price, { kind: 'device', device: 'd_prices', factor: 1, surcharge: 0.1783, vat: 19, fallback: 0.3 });
});

test('time-of-use bands with a gap are refused before saving, with the place of the gap; an overlap is said at its band', async () => {
  const band = (from, to, per_unit) => ({ days: 'every_day', from, to, per_unit });
  tariffs = tariffsOf([{ valid_from: null, price: { kind: 'time_of_use', bands: [band('00:00', '06:00', 0.2), band('06:15', '24:00', 0.3)], holidays_as_weekend: false } }]);
  const at = await section();
  const bands = at.all((n) => n.localName === 'fieldset').find((f) => f.all((x) => x.localName === 'legend')[0]?.textContent === 'Bands');
  const errors = () => bands.all((n) => n.is('field-error')).map((n) => n.textContent);
  const gap = `A weekday’s ${format.timeOfDay('06:00')} is in no band.`;
  assert.deepEqual(errors(), [gap], 'said under the bands as they stand');
  button(at, 'Save').click();
  await settle(300);
  assert.deepEqual(sent('/energy/tariffs', 'PUT'), [], 'nothing is sent');
  assert.ok(at.textContent.includes(`Not saved: ${gap}`), at.textContent);
  // An edge of a band before the one before ends: that band holds a quarter hour twice.
  const second = bands.all((n) => n.is('energy-band'))[1];
  type(byLabel(second, 'From'), '05:45');
  await settle();
  assert.ok(second.textContent.includes(`A weekday’s ${format.timeOfDay('05:45')} is in two bands.`), second.textContent);
  type(byLabel(second, 'From'), '06:10');
  await settle();
  assert.match(fieldOf(second, 'From').textContent, /On a quarter hour/);
  type(byLabel(second, 'From'), '06:00');
  await settle();
  assert.deepEqual(errors(), []);
  assert.equal(valueOf(second, 'To'), '00:00', 'midnight at the day’s end, as a time field holds it');
  button(at, 'Save').click();
  await settle(300);
  assert.deepEqual(sent('/energy/tariffs', 'PUT')[0].media.electricity.tariffs[0].price, { kind: 'time_of_use', bands: [band('00:00', '06:00', 0.2), band('06:00', '24:00', 0.3)], holidays_as_weekend: false });
});

test('a refusal of the core shows at the field its pointer names', async () => {
  core((method, path) => (method === 'PUT' && path === '/energy/tariffs' ? { refusedWith: 422, error: { code: 'invalid', field: '/media/electricity/tariffs/0/price/per_unit', message: 'out of range' } } : undefined));
  const at = await section();
  button(at, 'Save').click();
  await settle(300);
  assert.match(fieldOf(tariffBox(at, 'From the start'), 'Price per kWh').textContent, /Not accepted: out of range/);
});

test('the questions: Yes and Not this one send their answers, for the device and the role asked', async () => {
  roles = rolesOf({
    parts: [...rolesOf().parts, rolePart('d_new', 'main', undefined, { source: 'asked' }), rolePart('d_inv', 'pv', undefined, { source: 'asked' }), rolePart('d_inv', 'ac', undefined, { source: 'asked' })],
    questions: [
      { device: 'd_new', parts: ['main'], ask: 'grid', since: '2026-11-10T10:00:00Z' },
      { device: 'd_inv', parts: ['pv', 'ac'], ask: 'solar', since: '2026-11-10T10:05:00Z' },
    ],
    unassigned: [
      { device: 'd_new', part: 'main', why: 'question' },
      { device: 'd_inv', part: 'pv', why: 'question' },
      { device: 'd_inv', part: 'ac', why: 'question' },
    ],
  });
  const at = await section();
  const questions = () => card(at, 'Waiting for your answer');
  const rows = () => questions().all((n) => n.is('row'));
  assert.deepEqual(
    rows().map((r) => r.textContent.replace(/YesNot this one$/, '')),
    ['New meterThis looks like your home’s grid meter. Count it as the grid?', 'Roof inverterThis looks like a solar inverter. Count it as the home’s solar?For Panels and AC output.'],
  );
  button(rows()[0], 'Yes').click();
  await settle(300);
  assert.deepEqual(sent('/energy/roles/answer'), [{ device: 'd_new', ask: 'grid', yes: true }]);
  assert.equal(rows().length, 1, 'answered, it goes');
  button(rows()[0], 'Not this one').click();
  await settle(300);
  assert.deepEqual(sent('/energy/roles/answer'), [
    { device: 'd_new', ask: 'grid', yes: true },
    { device: 'd_inv', ask: 'solar', yes: false },
  ]);
  assert.equal(questions(), undefined, 'none waits: no card');
  // Found, not used: each with the roles it fits.
  const found = card(at, 'Found, not used');
  assert.ok(button(found, 'Use as Grid meter'));
  assert.ok(!button(found, 'Use as Gas meter'));
});

test("the Overview's questions card: first, for whoever may configure the home, while a question waits", async () => {
  roles = rolesOf({ questions: [{ device: 'd_new', parts: ['main'], ask: 'grid', since: '2026-11-10T10:00:00Z' }] });
  // The cards' titles, the headline's aside (it stands before them while the period holds today: energy-headline.test.mjs).
  const titles = (at) => at.all((n) => n.localName === 'section' && n.is('card')).map((c) => c.all((x) => x.is('card-title'))[0]?.textContent).filter((x) => x !== 'Today');
  for (const who of [admin, configure]) {
    system.session.value = who;
    const { at } = await energyPage();
    assert.deepEqual(titles(at).slice(0, 2), ['Waiting for your answer', 'Where the energy went'], who.rights.home);
    const first = card(at, 'Waiting for your answer');
    assert.match(first.textContent, /This looks like your home’s grid meter\. Count it as the grid\?/);
    assert.equal(first.all((n) => n.localName === 'a')[0].attributes.href, '/settings/energy');
  }
  // An answer here reads the figures again.
  const { at } = await energyPage();
  requests.length = 0;
  button(card(at, 'Waiting for your answer'), 'Yes').click();
  await settle(300);
  assert.deepEqual(sent('/energy/roles/answer'), [{ device: 'd_new', ask: 'grid', yes: true }]);
  assert.ok(requests.some((r) => r.method === 'GET' && r.path.startsWith('/energy?')), 'the figures follow the answer');
  // None waiting: no card. A period read again draws the cards again, and the roles are not asked for again within a minute.
  roles = rolesOf();
  assert.equal(titles((await energyPage()).at)[0], 'Where the energy went');
  const asked = () => requests.filter((r) => r.path === '/energy/roles').length;
  const before = asked();
  button((await energyPage()).at, 'This week').click();
  await settle(300);
  assert.equal(asked(), before);
  now += 61_000;
  roles = rolesOf({ questions: [{ device: 'd_new', parts: ['main'], ask: 'grid', since: '2026-11-10T10:00:00Z' }] });
  assert.equal(titles((await energyPage()).at)[0], 'Waiting for your answer', 'a minute on, read again');
  // Whoever may not configure the home: no card, and the roles are not asked for.
  system.session.value = member;
  requests.length = 0;
  roles = rolesOf({ questions: [{ device: 'd_new', parts: ['main'], ask: 'grid', since: '2026-11-10T10:00:00Z' }] });
  assert.equal(titles((await energyPage()).at)[0], 'Where the energy went');
  assert.ok(!requests.some((r) => r.path.startsWith('/energy/roles')), requests.map((r) => r.path).join(' '));
});

test('Settings › Energy and "Set the price" only for whoever may configure the home; Settings › Home leads there, with no price of its own', async () => {
  for (const [who, may] of [
    [admin, true],
    [configure, true],
    [member, false],
  ]) {
    system.session.value = who;
    const { at, path } = await settingsAt('/settings/energy');
    const nav = at.all((n) => n.localName === 'nav')[0];
    assert.equal(nav.all((n) => n.localName === 'a' && n.attributes.href === '/settings/energy').length, may ? 1 : 0, who.rights.home);
    if (may) assert.ok(card(at, 'Meters and roles') && card(at, 'Prices'), at.textContent.slice(0, 300));
    else assert.equal(path(), '/settings', 'its address goes back to Settings');
  }
  system.session.value = admin;
  const { at } = await settingsAt('/settings/home');
  assert.ok(!at.textContent.includes('Price of electricity per kWh') && !at.textContent.includes('Fixed charge'), 'the price is no longer here');
  const way = at.all((n) => n.localName === 'a' && n.textContent === 'The prices of energy are set in Settings › Energy.')[0];
  assert.equal(way?.attributes.href, '/settings/energy');
  // The Energy page with no price: the way to set it for whoever may configure the home.
  system.setSystem(home);
  for (const [who, link] of [
    [configure, true],
    [member, false],
  ]) {
    system.session.value = who;
    const { at: page } = await energyPage();
    const set = page.all((n) => n.localName === 'a' && n.textContent === 'Set the price');
    assert.deepEqual(
      set.map((a) => a.attributes.href),
      link ? ['/settings/energy'] : [],
      who.rights.home,
    );
    if (!link) assert.match(page.textContent, /No price of electricity is set, so no cost is shown\./);
  }
});

test("a device's energy card names its part's role and leads to Settings › Energy for whoever may configure the home; no whole-home switch", async () => {
  roles = rolesOf({ parts: [...rolesOf().parts, rolePart('d_new', 'main', undefined, { source: 'asked' })], unassigned: [{ device: 'd_new', part: 'main', why: 'question' }] });
  const at = await shown(h(EnergyCard, { device: mains }));
  assert.equal(at.all((n) => n.attributes.role === 'switch').length, 0, 'no switch');
  assert.ok(!at.textContent.includes('Measures the whole home'));
  assert.match(at.textContent, /Counted as: Grid meter\./);
  const way = at.all((n) => n.localName === 'a' && n.textContent === 'Set its role in Settings › Energy');
  assert.equal(way[0]?.attributes.href, '/settings/energy');
  assert.match((await shown(h(EnergyCard, { device: fresh }))).textContent, /Not counted yet: it waits for an answer in Settings › Energy\./);
  // Whoever may not configure the home: the role its figures count it by, no way to change it, no roles read.
  system.session.value = member;
  requests.length = 0;
  const theirs = await shown(h(EnergyCard, { device: circuit }));
  assert.match(theirs.textContent, /Counted as: Consumer\./);
  assert.equal(theirs.all((n) => n.localName === 'a' && n.textContent === 'Set its role in Settings › Energy').length, 0);
  assert.ok(!requests.some((r) => r.path.startsWith('/energy/roles')));
});

test('Replace a meter sends the old part and the new one, and says what moves', async () => {
  roles = rolesOf({ parts: [...rolesOf().parts, rolePart('d_new', 'main', undefined, { source: 'asked' })], unassigned: [{ device: 'd_new', part: 'main', why: 'question' }] });
  const at = await section();
  const replace = card(at, 'Replace a meter');
  assert.ok(!options(byLabel(replace, 'The old meter')).some((o) => o.includes('Phase')), 'a phase is no meter to replace');
  choose(byLabel(replace, 'The old meter'), ref('d_mains', 'main'));
  await settle();
  assert.deepEqual(options(byLabel(replace, 'The new meter')), ['Choose…', 'Kitchen circuit', 'Fridge plug', 'New meter'], 'the parts the role fits');
  choose(byLabel(replace, 'The new meter'), ref('d_new', 'main'));
  await settle();
  assert.match(replace.textContent, /New meter takes over the role of Mains meter \(Grid meter\), what it is counted inside and whether it counts the other way\. Mains meter keeps its history up to this hour, and New meter counts from it\./);
  button(replace, 'Replace').click();
  await settle(300);
  assert.deepEqual(sent('/energy/roles/replace'), [{ from: { device: 'd_mains', part: 'main' }, to: { device: 'd_new', part: 'main' } }]);
});

// ---------------------------------------------------------------- after the review

/** A switch of a row, by the words beside it. */
function switchOf(scope, label) {
  const words = scope.all((n) => n.is('switch-row-label') && n.textContent === label)[0];
  assert.ok(words, `no switch "${label}" in: ${scope.textContent.slice(0, 300)}`);
  return scope.all((n) => n.attributes.role === 'switch' && n.attributes['aria-labelledby'] === words.attributes.id)[0];
}
const on = (sw) => String(sw.attributes['aria-checked']) === 'true';
const isOpen = (d) => d.open === true || (d.attributes.open !== undefined && d.attributes.open !== 'false');
const question = (device, ask, parts = ['main']) => ({ device, parts, ask, since: '2026-11-10T10:00:00Z' });

test('a read of the roles that answers after a newer one is not shown: each switch stays as the newest read says', async () => {
  const at = await section();
  const inverted = (...ids) => rolesOf({ parts: rolesOf().parts.map((p) => (ids.includes(p.device) ? { ...p, invert: true } : p)) });
  let late;
  let reads = 0;
  core((method, path) => {
    if (method !== 'GET' || path !== '/energy/roles') return undefined;
    reads += 1;
    // The read after the first change answers last, with that change alone.
    return reads === 1 ? new Promise((r) => (late = () => r(inverted('d_circuit')))) : inverted('d_circuit', 'd_plug');
  });
  switchOf(partRow(at, 'Kitchen circuit'), 'Counts the other way').click();
  await settle(200);
  switchOf(partRow(at, 'Fridge plug'), 'Counts the other way').click();
  await settle(300);
  assert.equal(on(switchOf(partRow(at, 'Fridge plug'), 'Counts the other way')), true);
  late();
  await settle(300);
  assert.equal(on(switchOf(partRow(at, 'Fridge plug'), 'Counts the other way')), true, 'the older answer, come last, is not shown');
  assert.equal(on(switchOf(partRow(at, 'Kitchen circuit'), 'Counts the other way')), true);
});

test('an answer refused as answered already (409) reads the questions again, and it leaves the list', async () => {
  roles = rolesOf({ questions: [question('d_new', 'grid')], parts: [...rolesOf().parts, rolePart('d_new', 'main', undefined, { source: 'asked' })], unassigned: [{ device: 'd_new', part: 'main', why: 'question' }] });
  const at = await section();
  core((method, path) => {
    if (path !== '/energy/roles/answer') return undefined;
    // Someone else answered it meanwhile.
    roles = rolesOf({ parts: [...rolesOf().parts, rolePart('d_new', 'main', 'grid', { source: 'set' })] });
    return refused(409, 'conflict');
  });
  requests.length = 0;
  button(card(at, 'Waiting for your answer'), 'Yes').click();
  await settle(400);
  assert.ok(requests.some((r) => r.method === 'GET' && r.path === '/energy/roles'), 'read again');
  assert.equal(card(at, 'Waiting for your answer'), undefined, 'the question has left the list');
  assert.ok(partRow(at, 'New meter'), 'and the meter is counted as it was answered');
});

test('a refusal inside an ended tariff opens it, puts the fault at its field and names the tariff', async () => {
  tariffs = tariffsOf([
    { valid_from: null, price: { kind: 'device', device: 'd_gone', fallback: 0.3 } },
    { valid_from: '2026-11-01', price: fixed(0.3) },
  ]);
  core((method, path) => (method === 'PUT' && path === '/energy/tariffs' ? { refusedWith: 422, error: { code: 'invalid', field: '/media/electricity/tariffs/0/price/device', message: 'd_gone is not a device of the home' } } : undefined));
  const at = await section();
  const ended = tariffBox(at, 'From the start');
  assert.match(ended.textContent, /Ended/);
  assert.equal(isOpen(ended), false, 'an ended tariff is closed');
  button(at, 'Save').click();
  await settle(300);
  assert.equal(isOpen(ended), true, 'opened where the fault is');
  assert.match(fieldOf(ended, 'Price device').textContent, /Not accepted: d_gone is not a device of the home/);
  assert.ok(at.textContent.includes('Not saved: Not accepted: d_gone is not a device of the home (Electricity, the price from the start)'), at.textContent);
  // A fault Save finds itself inside an ended tariff is named so too.
  type(byLabel(ended, 'Price per kWh when it gives none'), 'x');
  await settle();
  button(at, 'Save').click();
  await settle(300);
  assert.ok(at.textContent.includes(`Not saved: Enter a number from ${format.num(-100000)} to ${format.num(100000)}. (Electricity, the price from the start)`), at.textContent);
});

test('on a phone and with a screen reader: 44 px targets, a tariff heading as a target, each band named by its number, a refused "Count it again" read out', async () => {
  const { readFileSync } = await import('node:fs');
  const css = readFileSync(new URL('../src/pages/settings/energySetup/setup.css', import.meta.url), 'utf8');
  const coarse = /@media \(pointer: coarse\) \{([\s\S]*?\})\s*\}/.exec(css)?.[1] ?? '';
  assert.match(coarse, /\.energy-setup \.btn[^{]*\{[^}]*min-block-size: var\(--tap\);/, "the section's buttons on a coarse pointer");
  assert.match(css, /\.energy-tariff > summary \{[^}]*min-block-size: var\(--tap\);/, "a tariff's heading, everywhere");
  const answers = readFileSync(new URL('../src/pages/settings/energySetup/questions.css', import.meta.url), 'utf8');
  assert.match(/@media \(pointer: coarse\) \{([\s\S]*?\})\s*\}/.exec(answers)?.[1] ?? '', /\.energy-answers \.btn[^{]*\{[^}]*min-block-size: var\(--tap\);/, "the questions' buttons, on the Overview too");
  const band = (from, to) => ({ days: 'every_day', from, to, per_unit: 0.2 });
  tariffs = tariffsOf([{ valid_from: null, price: { kind: 'time_of_use', bands: [band('00:00', '06:00'), band('06:00', '24:00')], holidays_as_weekend: false } }]);
  roles = rolesOf({
    questions: [question('d_new', 'grid')],
    parts: [...rolesOf().parts, rolePart('d_new', 'main', undefined, { source: 'asked' }), rolePart('d_inv', 'pv', 'solar', { excluded: true })],
    unassigned: [
      { device: 'd_new', part: 'main', why: 'question' },
      { device: 'd_inv', part: 'pv', why: 'excluded' },
    ],
  });
  const at = await section();
  assert.equal(at.all((n) => n.is('energy-setup')).length, 1, 'the section carries its class');
  assert.equal(card(at, 'Waiting for your answer').all((n) => n.is('energy-answers')).length, 1);
  // Each band is a group named by its number, so a screen reader says "Band 2, From".
  const groups = at.all((n) => n.localName === 'fieldset' && n.is('energy-band'));
  assert.deepEqual(
    groups.map((g) => g.all((x) => x.localName === 'legend')[0]?.textContent),
    ['Band 1', 'Band 2'],
  );
  assert.ok(byLabel(groups[1], 'From'));
  // A refused "Count it again" is read out.
  core((method, path) => (method === 'PATCH' && path === '/devices/d_inv' ? refused(403, 'forbidden') : undefined));
  button(card(at, 'Found, not used'), 'Count it again').click();
  await settle(300);
  const alert = card(at, 'Found, not used').all((n) => n.is('field-error'))[0];
  assert.equal(alert?.attributes.role, 'alert');
});

test("a device's energy card offers Settings › Energy by the section's own right, the home's", async () => {
  // A right over the home's place is not the home's: the section is not listed for it.
  system.session.value = { person: { id: 'u_di', name: 'Di' }, rights: { home: 'control', places: { p_home: 'configure' } } };
  const at = await shown(h(EnergyCard, { device: circuit }));
  assert.equal(at.all((n) => n.localName === 'a' && n.textContent === 'Set its role in Settings › Energy').length, 0);
  assert.ok(!requests.some((r) => r.path.startsWith('/energy/roles')));
});

test('the questions card shows nothing while its chunk loads, and nothing when it cannot be loaded', async () => {
  const { quietPart } = await load('/src/energy/quiet.tsx');
  const never = quietPart(() => new Promise(() => {}));
  const failing = quietPart(() => Promise.reject(new Error('gone')));
  const fine = quietPart(() => Promise.resolve(() => h('p', null, 'Here')));
  const at = await shown(h('div', null, h(never, {}), h(failing, {}), h(fine, {})));
  assert.equal(at.textContent, 'Here');
  assert.equal(at.all((n) => n.is('spinner') || n.attributes.role === 'alert').length, 0);
  assert.match(readFileSync(new URL('../src/energy/slots.tsx', import.meta.url), 'utf8'), /id: 'questions', order: 5, .*component: quietPart\(\(\) => import\('\.\/QuestionsCard'\)/, 'the Overview card is loaded so');
});

test('a card that always shows holds its height while its chunk loads, and says its own failure line with Try again when it cannot be loaded', async () => {
  const { cardPart } = await load('/src/energy/quiet.tsx');
  let arrive;
  const waiting = cardPart(() => new Promise((r) => (arrive = r)), { height: 180, failed: 'energy.budget_failed' });
  let tries = 0;
  const failing = cardPart(() => (++tries === 1 ? Promise.reject(new Error('gone')) : Promise.resolve(() => h('p', null, 'Budget here'))), { height: 120, failed: 'energy.budget_failed' });
  const at = await shown(h('div', null, h('div', { class: 'one' }, h(waiting, {})), h('div', { class: 'two' }, h(failing, {}))));
  const one = at.all((n) => n.is('one'))[0];
  const two = at.all((n) => n.is('two'))[0];
  const block = one.all((n) => n.is('energy-loading'))[0];
  assert.ok(block, 'a block where the card will stand');
  assert.equal(block.style.minBlockSize, '180px', "of the card's height");
  assert.equal(String(block.attributes['aria-busy']), 'true');
  assert.equal(one.textContent, '', 'no spinner, no words');
  // One that cannot be loaded: its own line, with Try again, which loads it.
  assert.equal(two.all((n) => n.is('energy-loading')).length, 0);
  const alert = two.all((n) => n.attributes.role === 'alert')[0];
  assert.match(alert?.textContent ?? '', /^The budget could not be loaded\. Try again$/);
  button(two, 'Try again').click();
  await settle(200);
  assert.equal(two.textContent, 'Budget here');
  assert.equal(tries, 2);
  // The one that waited, once its chunk is in.
  arrive(() => h('p', null, 'Waited'));
  await settle(200);
  assert.equal(one.textContent, 'Waited');
  assert.equal(one.all((n) => n.is('energy-loading')).length, 0);
});

test("a home other than the first: its own prices with \"Use the installation's\" (DELETE), or the installation's, said so", async () => {
  system.setSystem({ ...home, home: 'p_flat2', energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  const dialog = await load('/src/kit/dialog.tsx');
  core((method, path) => (method === 'DELETE' && path === '/energy/tariffs' ? { own: false, currency: 'EUR', media: { electricity: { tariffs: [{ valid_from: null, price: fixed(0.25) }] } } } : undefined));
  const at = await shown(h('div', null, h(EnergySetupSection, {}), h(dialog.ConfirmHost, {})));
  const prices = card(at, 'Prices');
  assert.match(prices.textContent, /This home has prices of its own\./);
  button(prices, 'Use the installation’s').click();
  await settle();
  const asked = at.all((n) => n.localName === 'dialog' && n.open)[0];
  assert.match(asked.textContent, /Use the installation’s prices\?/);
  assert.equal(requests.filter((r) => r.method === 'DELETE').length, 0, 'not before the question is answered');
  button(asked, 'Use the installation’s').click();
  await settle(300);
  assert.equal(requests.filter((r) => r.method === 'DELETE' && r.path === '/energy/tariffs').length, 1);
  assert.match(card(at, 'Prices').textContent, /This home uses the installation’s prices\. Saving here gives it prices of its own\./);
  assert.equal(button(card(at, 'Prices'), 'Use the installation’s'), undefined);
  assert.equal(valueOf(tariffBox(at, 'From the start'), 'Price per kWh'), '0.25');
  // The first home's are the installation's: no such line.
  system.setSystem(home);
  assert.doesNotMatch(card(await section(), 'Prices').textContent, /installation’s/);
});

test('several grid parts: "Phases counted apart" is sent as the home’s setting', async () => {
  roles = rolesOf({ parts: [...rolesOf().parts, rolePart('d_new', 'main', 'grid', { source: 'set' })] });
  const at = await section();
  const sw = switchOf(card(at, 'Meters and roles'), 'Phases counted apart');
  assert.equal(on(sw), false);
  core((method, path) => (method === 'PATCH' && path === '/energy/roles' ? { ...roles, settings: { phases_apart: true } } : undefined));
  sw.click();
  await settle(300);
  assert.deepEqual(sent('/energy/roles', 'PATCH'), [{ phases_apart: true }]);
  assert.equal(on(switchOf(card(at, 'Meters and roles'), 'Phases counted apart')), true);
  // One grid part: nothing to count apart.
  roles = rolesOf();
  assert.ok(!(await section()).textContent.includes('Phases counted apart'));
});

test('found, not used: "Use as …" gives the role, a second grid meter is listed too, and "Count it again" counts a part left out', async () => {
  roles = rolesOf({
    parts: [...rolesOf().parts, rolePart('d_new', 'main', undefined, { source: 'found' }), rolePart('d_inv', 'pv', 'solar', { excluded: true })],
    unassigned: [
      { device: 'd_new', part: 'main', why: 'second_grid' },
      { device: 'd_inv', part: 'pv', why: 'excluded' },
    ],
  });
  const at = await section();
  const found = card(at, 'Found, not used');
  assert.match(found.textContent, /New meter.*Another grid meter beside the home’s: counted nowhere until you give it a role\./);
  button(found, 'Use as Consumer').click();
  await settle(300);
  assert.deepEqual(sent('/devices/d_new', 'PATCH'), [{ parts: { main: { energy: { role: 'consumer' } } } }]);
  button(card(at, 'Found, not used'), 'Count it again').click();
  await settle(300);
  assert.deepEqual(sent('/devices/d_inv', 'PATCH'), [{ parts: { pv: { energy: { excluded: false } } } }]);
});

test('a share of the price drawn for energy returned is typed in % and sent from 0 to 1.5', async () => {
  tariffs = { own: true, currency: 'EUR', media: { electricity: { tariffs: [{ valid_from: null, price: fixed(0.3) }] }, electricity_export: { tariffs: [{ valid_from: null, price: { kind: 'share', share: 0.8 } }] } } };
  const at = await section();
  const exported = at.all((n) => n.localName === 'section' && n.is('energy-medium')).find((x) => x.textContent.startsWith('Electricity returned to the grid'));
  const box = tariffBox(exported, 'From the start');
  assert.equal(valueOf(box, 'Share of the price drawn'), '80');
  type(byLabel(box, 'Share of the price drawn'), '160');
  await settle();
  assert.match(fieldOf(box, 'Share of the price drawn').textContent, /Enter a number from 0 to 150\./);
  type(byLabel(box, 'Share of the price drawn'), '75,5');
  await settle();
  button(at, 'Save').click();
  await settle(300);
  assert.deepEqual(sent('/energy/tariffs', 'PUT')[0].media.electricity_export, { tariffs: [{ valid_from: null, price: { kind: 'share', share: 0.755 } }] });
});

test("a meter replaced says so from the roles' own answer", async () => {
  roles = rolesOf({
    parts: rolesOf().parts.map((p) =>
      p.device === 'd_mains' && p.part === 'main' ? { ...p, replaces: { device: 'd_old', part: 'main', at: '2026-11-02T11:00:00Z' } } : p.device === 'd_circuit' ? { ...p, until: '2026-11-03T09:00:00Z' } : p,
    ),
  });
  const at = await section();
  assert.ok(partRow(at, 'Mains meter').textContent.includes(`replaces d_old since ${format.date('2026-11-02T11:00:00Z')}`), partRow(at, 'Mains meter').textContent);
  assert.ok(partRow(at, 'Kitchen circuit').textContent.includes(`replaced on ${format.date('2026-11-03T09:00:00Z')}`));
  assert.ok(!options(byLabel(card(at, 'Replace a meter'), 'The old meter')).includes('Kitchen circuit (Consumer)'), 'a meter replaced is not offered again');
});

// ---------------------------------------------------------------- tariffs that end, and refusals

test('an ended tariff a refusal opened stays open as the person types, and each Save that finds a fault in it opens it again', async () => {
  tariffs = tariffsOf([
    { valid_from: null, price: { kind: 'device', device: 'd_gone', fallback: 0.3 } },
    { valid_from: '2026-11-01', price: fixed(0.3) },
  ]);
  core((method, path) => (method === 'PUT' && path === '/energy/tariffs' ? { refusedWith: 422, error: { code: 'invalid', field: '/media/electricity/tariffs/0/price/device', message: 'd_gone is not a device of the home' } } : undefined));
  const at = await section();
  const ended = tariffBox(at, 'From the start');
  assert.ok(!isOpen(ended), 'an ended tariff is closed');
  button(at, 'Save').click();
  await settle(300);
  assert.ok(isOpen(ended), 'opened where the fault is');
  // Typing a valid number takes the fault away, and the tariff stays open, the focus inside it.
  type(byLabel(ended, 'Price per kWh when it gives none'), '0.25');
  await settle();
  assert.ok(isOpen(ended), 'still open as the person types');
  // Closed by hand: nothing here opens it again but another Save that finds the fault there.
  ended.open = false;
  type(byLabel(ended, 'Price per kWh when it gives none'), '0.26');
  await settle();
  assert.ok(!isOpen(ended), 'closed as the person closed it');
  button(at, 'Save').click();
  await settle(300);
  assert.ok(isOpen(ended), 'opened again by the second Save');
});

test("a preset that publishes no surcharge empties only a preset's own figure, never one typed; an empty surcharge says it counts as 0", async () => {
  tariffs = tariffsOf([{ valid_from: null, price: { kind: 'device', device: 'd_prices', fallback: 0.3 } }]);
  presets = [preset('DE-LU', 'DE', 'EUR', 19, 0.1783), preset('NL', 'NL', 'EUR', 21, null)];
  const at = await section();
  const box = tariffBox(at, 'From the start');
  assert.match(fieldOf(box, 'Surcharge per kWh').textContent, /0 when left empty\./, 'said beside the empty field');
  type(byLabel(box, 'Surcharge per kWh'), '0.21');
  await settle();
  assert.ok(!fieldOf(box, 'Surcharge per kWh').textContent.includes('0 when left empty'), 'not with a figure in it');
  choose(byLabel(box, 'Country preset'), 'NL');
  await settle();
  assert.equal(valueOf(box, 'VAT'), '21');
  assert.equal(valueOf(box, 'Surcharge per kWh'), '0.21', 'the figure typed stays');
  // A preset's own figure is emptied by one that publishes none.
  choose(byLabel(box, 'Country preset'), 'DE-LU');
  await settle();
  assert.equal(valueOf(box, 'Surcharge per kWh'), '0.1783');
  choose(byLabel(box, 'Country preset'), 'NL');
  await settle();
  assert.equal(valueOf(box, 'Surcharge per kWh'), '');
});

test("the capacity fee keeps all it holds on Save: a yearly fee per kW with its least kW, a stepped fee's steps shown and sent back as they came", async () => {
  const steps = [
    { up_to_kw: 2, amount: 83 },
    { up_to_kw: 5, amount: 147 },
    { up_to_kw: null, amount: 415 },
  ];
  const yearly = { valid_from: null, price: fixed(0.3), capacity_fee: { per_kw: 50.4, basis: 'top_quarter_hour_month', per: 'year', min_kw: 2.5 } };
  const stepped = { valid_from: '2026-11-01', price: fixed(0.3), capacity_fee: { basis: 'top3_hours_month', min_kw: 2, steps } };
  tariffs = tariffsOf([yearly, stepped]);
  const at = await section();
  const first = tariffBox(at, 'From the start');
  first.attributes.open = true;
  assert.equal(valueOf(first, 'Capacity fee per kW'), '50.4');
  assert.equal(valueOf(first, 'Fee per'), 'year');
  assert.equal(valueOf(first, 'Least kW billed'), '2.5');
  const second = tariffBox(at, `From ${format.calendarDay('2026-11-01')}`);
  assert.match(second.textContent, /A stepped capacity fee, set through the API: up to 2 kW: €83\.00; up to 5 kW: €147\.00; above 5 kW: €415\.00\./);
  assert.equal(second.all((n) => n.localName === 'label' && n.textContent === 'Capacity fee per kW').length, 0, 'the steps are not edited here');
  button(at, 'Save').click();
  await settle(300);
  assert.deepEqual(sent('/energy/tariffs', 'PUT')[0].media.electricity.tariffs, [yearly, stepped], 'sent back as they came');
  // A least kW changed is sent with the rest kept.
  requests.length = 0;
  type(byLabel(second, 'Least kW billed'), '3');
  await settle();
  choose(byLabel(tariffBox(at, 'From the start'), 'Fee per'), 'month');
  await settle();
  button(at, 'Save').click();
  await settle(300);
  const [a, b] = sent('/energy/tariffs', 'PUT')[0].media.electricity.tariffs;
  assert.deepEqual(a.capacity_fee, { per_kw: 50.4, basis: 'top_quarter_hour_month', per: 'month', min_kw: 2.5 });
  assert.deepEqual(b.capacity_fee, { basis: 'top3_hours_month', min_kw: 3, steps });
});

test('found, not used: "Leave it out" counts a second grid meter nowhere, as its question expects', async () => {
  roles = rolesOf({
    parts: [...rolesOf().parts, rolePart('d_new', 'main', undefined, { source: 'found' })],
    unassigned: [{ device: 'd_new', part: 'main', why: 'second_grid' }],
  });
  const at = await section();
  button(card(at, 'Found, not used'), 'Leave it out').click();
  await settle(300);
  assert.deepEqual(sent('/devices/d_new', 'PATCH'), [{ parts: { main: { energy: { excluded: true } } } }]);
});

test('a charger may be counted inside a charger as well as a consumer', async () => {
  const wallbox = dev('d_box', 'Wallbox', 'ev_charger', [part('main', ['energy_meter'])]);
  const garage = dev('d_garage', 'Garage charger', 'ev_charger', [part('main', ['energy_meter'])]);
  live.devices.value = [...DEVICES, wallbox, garage];
  roles = rolesOf({ parts: [...rolesOf().parts, rolePart('d_box', 'main', 'charger'), rolePart('d_garage', 'main', 'charger')] });
  const at = await section();
  assert.deepEqual(options(byLabel(partRow(at, 'Garage charger'), 'Counted inside')), ['Nothing: on its own', 'Kitchen circuit', 'Fridge plug', 'Hall lamp', 'Wallbox']);
  assert.ok(!options(byLabel(partRow(at, 'Kitchen circuit'), 'Counted inside')).includes('Wallbox'), 'a consumer is never inside a charger');
});

test("a change on a part whose device is not read yet says why at the field, and sends nothing", async () => {
  const at = await section();
  const row = partRow(at, 'Kitchen circuit');
  // The devices list read again and not answered yet: the row stands as the roles name it.
  live.devices.value = DEVICES.filter((d) => d.id !== 'd_circuit');
  choose(byLabel(row, 'Role'), 'home');
  await settle(300);
  assert.deepEqual(sent('/devices/d_circuit', 'PATCH'), []);
  assert.match(at.textContent, /Not changed: its device is not read yet\. Try again in a moment\./);
});
