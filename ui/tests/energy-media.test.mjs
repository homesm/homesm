// The Energy page's Gas and Water tabs (docs/development/ui.md, "Energy",
// Gas and Water): each listed only while the answer has its medium, and none
// listed before the first answer unless the route names it; gas always in m³,
// also none of it, or, with an energy, in kWh with how it is known (the
// meter's own kWh, or the calorific value of the gas tariffs in force in the
// period); the hours with gas and no energy, with the way to Settings ›
// Energy for whoever may configure the home; water running, only while the
// period holds now, from the live topic, else from the answer with the time
// it was true until the topic gives water; the meters
// nested, a sub-meter under its parent and the parent's rest, signed, with
// why it is below zero; on the Overview, the gas and water tiles leading to
// their tabs and "What it cost" with gas, water and each one's standing
// charge as given; the texts in every language; and none of it in the first
// load or in the Energy page's own chunk.
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Route, Router, Switch } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, everyLanguage, load, openNewest, requests, settle, sockets } from './harness.mjs';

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
const MONDAY = TODAY - 24 * HOUR;
const realNow = Date.now;
let now = TUESDAY_8;
const iso = (ms) => new Date(ms).toISOString();

let live, system, format, panelState, EnergyPage, en;
const part = (id, caps, more) => ({ id, capabilities: caps.map((capability) => ({ capability })), ...more });
const heat = { id: 'd_heat', name: 'Heat pump', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter'])] };
const gasMeter = { id: 'd_gas', name: 'Gas meter', module: 'esphome', kind: 'gas_meter', parts: [part('main', ['gas_meter'])] };
const waterMeter = { id: 'd_water', name: 'Water meter', module: 'esphome', kind: 'water_meter', parts: [part('main', ['water_meter'])] };
const hotWater = { id: 'd_hot', name: 'Hot water meter', module: 'esphome', kind: 'water_meter', parts: [part('main', ['water_meter'])] };
const home = { name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'] };

/** An answer of `GET /energy` for today, with what a test says of it. */
const answer = (more) => ({
  from: iso(TODAY),
  to: iso(TODAY + 24 * HOUR),
  as_of: iso(now),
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
/** Today's gas: two hours, in litres, as the contract counts them; with what a test says of it. */
const gasToday = (more) => ({
  volume_l: 4200,
  days: [{ start: iso(TODAY), volume_l: 4200 }],
  hours: [
    { start: iso(TODAY + 6 * HOUR), volume_l: 1500 },
    { start: iso(TODAY + 7 * HOUR), volume_l: 2700 },
  ],
  parts: [{ device: 'd_gas', part: 'main', volume_l: 4200 }],
  ...more,
});
/** Today's water: the home's meter with a hot water meter under it. */
const waterToday = (more) => ({
  volume_l: 740,
  days: [{ start: iso(TODAY), volume_l: 740 }],
  hours: [
    { start: iso(TODAY + 6 * HOUR), volume_l: 500 },
    { start: iso(TODAY + 7 * HOUR), volume_l: 240 },
  ],
  parts: [
    { device: 'd_water', part: 'main', volume_l: 740, rest_l: 480 },
    { device: 'd_hot', part: 'main', volume_l: 260, parent: { device: 'd_water', part: 'main' } },
  ],
  ...more,
});

/** The tariffs the core gives: gas at 11.2 kWh per m³, and from Thursday 26 November at 11.4. */
let tariffs = {
  currency: 'EUR',
  own: true,
  media: {
    gas: {
      tariffs: [
        { valid_from: null, price: { kind: 'fixed', per_unit: 0.11 }, calorific_value: 11.2 },
        { valid_from: '2026-11-26', price: { kind: 'fixed', per_unit: 0.11 }, calorific_value: 11.4 },
      ],
    },
  },
};
/** The core: `/energy` as the test says (`hold`, a promise it waits for first), the tariffs, the devices; anything else empty. */
function core(energy, hold) {
  answers(async (method, path) => {
    if (path === '/energy/tariffs') return tariffs;
    if (path.startsWith('/energy')) {
      await hold;
      return energy(new URL(`http://x${path}`).searchParams);
    }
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
  await settle(500);
  return { at, path: () => loc.history.at(-1) };
}
const tabNames = (at) => at.all((n) => n.attributes.role === 'tab').map((n) => n.textContent);
const button = (at, text) => at.all((n) => n.localName === 'button' && (n.textContent === text || n.attributes['aria-label'] === text))[0];
const bars = (at) => at.all((n) => n.localName === 'rect' && n.is('chart-bar'));
const axisUnit = (at) => at.all((n) => n.localName === 'text' && n.is('chart-unit'))[0]?.textContent;
const stats = (at) => at.all((n) => n.is('stat')).map((n) => n.all((x) => x.is('stat-label'))[0].textContent + ': ' + n.all((x) => x.is('stat-value'))[0].textContent);
const lines = (at) => at.all((n) => n.localName === 'p' && n.is('small')).map((n) => n.textContent.trim());
const cardTitled = (at, title) => at.all((n) => n.localName === 'section' && n.all((x) => x.localName === 'h2' && x.textContent === title).length)[0];
const say = (data) => sockets.at(-1).say({ type: 'state', topic: 'energy', data: { at: iso(now), devices: [], measured_w: 0, estimated_w: 0, ...data } });
const running = (at) => at.all((n) => n.is('energy-media-running'))[0]?.textContent;

before(async () => {
  Date.now = () => now;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  panelState = await load('/src/state/panel.ts');
  en = (await load('/src/text/en.ts')).default;
  ({ EnergyPage } = await load('/src/pages/Energy.tsx'));
  await load('/src/energy/Electricity.tsx');
  await load('/src/energy/Gas.tsx');
  await load('/src/energy/Water.tsx');
  live.startEvents();
  sockets.at(-1).open();
});
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  Date.now = realNow;
  live.stopEvents();
  await done();
});
beforeEach(() => {
  now += 60_000;
  system.setSystem({ ...home, energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  const unit = (symbol, quantity, factor) => ({ symbol, quantity, factor, offset: 0 });
  format.unitTable.value = {
    watt_hour: unit('Wh', 'energy', 1),
    kilowatt_hour: unit('kWh', 'energy', 1000),
    watt: unit('W', 'power', 1),
    kilowatt: unit('kW', 'power', 1000),
    litre: unit('L', 'volume', 1),
    cubic_metre: unit('m³', 'volume', 1000),
    litre_per_minute: unit('L/min', 'volume_flow', 1),
    gram: unit('g', 'mass', 0.001),
    kilogram: unit('kg', 'mass', 1),
  };
  live.devices.value = [heat, gasMeter, waterMeter, hotWater];
  panelState.panel.value = null;
  openNewest();
  requests.length = 0;
});

test('a tab only for a medium the answer has: Gas with media.gas, Water with media.water, neither without them', async () => {
  core(() => answer());
  let { at, path } = await open('/energy');
  assert.deepEqual(tabNames(at), ['Overview', 'Electricity', 'Rooms', 'Now'], 'no gas or water meter: no tab');
  // The route of a tab that is not listed shows the Overview.
  ({ at, path } = await open('/energy/gas'));
  assert.equal(path(), '/energy');
  core(() => answer({ media: { gas: gasToday() } }));
  ({ at } = await open('/energy'));
  assert.deepEqual(tabNames(at), ['Overview', 'Electricity', 'Rooms', 'Gas', 'Now']);
  core(() => answer({ media: { water: waterToday() } }));
  ({ at } = await open('/energy'));
  assert.deepEqual(tabNames(at), ['Overview', 'Electricity', 'Rooms', 'Water', 'Now']);
  core(() => answer({ media: { gas: gasToday(), water: waterToday() } }));
  ({ at, path } = await open('/energy/water'));
  assert.deepEqual(tabNames(at), ['Overview', 'Electricity', 'Rooms', 'Gas', 'Water', 'Now']);
  assert.equal(path(), '/energy/water');
  assert.equal(at.all((n) => n.attributes.role === 'tab' && String(n.attributes['aria-selected']) === 'true')[0].textContent, 'Water');
});

test("five tabs on a phone: the tablist scrolls, fading where it reaches into the page's margins, and the tab shown is scrolled into view, the keys as before", async () => {
  // The element's own scrolling, which the harness has not: who was scrolled into view, and how.
  const proto = Object.getPrototypeOf(document.createElement('div'));
  const scrolled = [];
  proto.scrollIntoView = function (o) {
    scrolled.push([this.textContent, o]);
  };
  try {
    core(() => answer({ media: { gas: gasToday(), water: waterToday() } }));
    const { at, path } = await open('/energy/water');
    const list = at.all((n) => n.attributes.role === 'tablist')[0];
    assert.ok(list.is('tabs') && list.is('energy-tabs'), list.attributes.class);
    assert.deepEqual(scrolled.at(-1), ['Water', { block: 'nearest', inline: 'nearest' }], 'the tab the route names, in view');
    // The keys move and show as before, the tab shown scrolled into view each time.
    const tab = (name) => at.all((n) => n.attributes.role === 'tab' && n.textContent === name)[0];
    tab('Water').fire('keydown', { key: 'ArrowRight' });
    await settle(300);
    assert.equal(path(), '/energy/now');
    assert.equal(scrolled.at(-1)?.[0], 'Now');
    tab('Now').fire('keydown', { key: 'Home' });
    await settle(300);
    assert.equal(path(), '/energy');
    assert.equal(scrolled.at(-1)?.[0], 'Overview');
  } finally {
    delete proto.scrollIntoView;
  }
  // Only the Energy page's tabs: the kit's `.tabs`, which Automation's use too, stays as it was.
  const css = readFileSync(new URL('../src/energy/energy.css', import.meta.url), 'utf8');
  const rule = /\.energy-tabs\s*\{([^}]*)\}/.exec(css)?.[1] ?? '';
  assert.match(rule, /mask-image:\s*linear-gradient\(to right, transparent, #000 var\(--s-4\), #000 calc\(100% - var\(--s-4\)\), transparent\)/, rule);
  assert.match(rule, /margin-inline:\s*calc\(-1 \* var\(--s-4\)\)/);
  assert.match(rule, /padding-inline:\s*var\(--s-4\)/);
  assert.match(rule, /scroll-padding-inline:\s*var\(--s-7\)/, 'the tab beside the one shown, cut and faded at the edge');
  const kit = /\n\.tabs\s*\{([^}]*)\}/.exec(readFileSync(new URL('../src/styles/kit.css', import.meta.url), 'utf8'))?.[1] ?? '';
  assert.ok(kit.includes('overflow-x: auto') && !kit.includes('mask'), kit);
});

test('before the first answer is in, a tab of a medium is not listed unless the route names it; while the next period is read, the last answer decides', async () => {
  let release;
  const held = new Promise((r) => (release = r));
  core(() => answer(), held);
  let { at } = await open('/energy');
  assert.deepEqual(tabNames(at), ['Overview', 'Electricity', 'Now'], 'no gas or water tab while the answer is read');
  release();
  await settle(300);
  assert.deepEqual(tabNames(at), ['Overview', 'Electricity', 'Rooms', 'Now']);
  // The route's own tab stays while the answer is read, so that the page does not leave it.
  let again;
  core(() => answer({ media: { gas: gasToday() } }), new Promise((r) => (again = r)));
  ({ at } = await open('/energy/gas'));
  assert.deepEqual(tabNames(at), ['Overview', 'Electricity', 'Gas', 'Now']);
  again();
  await settle(300);
  assert.deepEqual(tabNames(at), ['Overview', 'Electricity', 'Rooms', 'Gas', 'Now']);
  // Another period: the tab stays while it is read.
  let week;
  core(() => answer({ media: { gas: gasToday() } }), new Promise((r) => (week = r)));
  button(at, 'This week').click();
  await settle(200);
  assert.deepEqual(tabNames(at), ['Overview', 'Electricity', 'Rooms', 'Gas', 'Now'], 'the last answer has gas');
  week();
  await settle(300);
});

test('gas bars in m³, below 1 m³ too, and in kWh with how its energy is known; an hour each for today, a day each for the week', async () => {
  core((q) =>
    q.get('period') === 'week'
      ? answer({ from: iso(MONDAY), to: iso(MONDAY + 7 * 24 * HOUR), hours: undefined, media: { gas: gasToday({ hours: undefined, days: [{ start: iso(MONDAY), volume_l: 3000 }, { start: iso(TODAY), volume_l: 4200 }] }) } })
      : answer({ media: { gas: gasToday({ wh_source: 'none', hours_without_wh: 2 }) } }),
  );
  let { at } = await open('/energy/gas');
  assert.equal(cardTitled(at, 'Gas per hour') !== undefined, true, at.textContent);
  assert.equal(bars(at).length, 2);
  assert.ok(bars(at).every((b) => b.is('tone-gas')), 'in the colour of gas');
  assert.equal(axisUnit(at), 'm³');
  assert.deepEqual(stats(at), ['Volume: 4.2 m³'], 'no energy, no price: the volume alone');
  // The table of the chart: each hour's volume as given.
  button(at, 'Show as a table').click();
  await settle();
  const cells = at.all((n) => n.localName === 'td').map((n) => n.textContent);
  assert.ok(cells.includes('1.5 m³') && cells.includes('2.7 m³'), cells.join(' | '));
  // This week: a day each, the period control as for Electricity.
  button(at, 'This week').click();
  await settle(400);
  assert.ok(cardTitled(at, 'Gas per day'), at.textContent);
  assert.equal(bars(at).length, 2);
  assert.ok(requests.some((r) => r.path === '/energy?period=week'), requests.map((r) => r.path).join(' '));
  // Less than a m³: m³ still, to the litre as a meter counts.
  core(() => answer({ media: { gas: gasToday({ volume_l: 700, hours: [{ start: iso(TODAY + 6 * HOUR), volume_l: 400 }, { start: iso(TODAY + 7 * HOUR), volume_l: 300 }] }) } }));
  ({ at } = await open('/energy/gas'));
  assert.equal(axisUnit(at), 'm³');
  assert.deepEqual(stats(at), ['Volume: 0.7 m³']);
  assert.ok(cardTitled(at, 'Meters').textContent.includes('4.2 m³'), 'the meters in m³ too');
  // With the meter's own energy: kWh, and that said.
  core(() =>
    answer({
      media: { gas: gasToday({ wh: 47040, wh_source: 'meter', cost: 5.17, fixed_cost: 0.4, co2_g: 8675.1, hours: [{ start: iso(TODAY + 6 * HOUR), volume_l: 1500, wh: 16800 }, { start: iso(TODAY + 7 * HOUR), volume_l: 2700, wh: 30240 }] }) },
    }),
  );
  ({ at } = await open('/energy/gas'));
  assert.equal(axisUnit(at), 'kWh');
  assert.deepEqual(stats(at), ['Volume: 4.2 m³', 'Energy: 47 kWh', `Cost: ${format.money(5.17, 'EUR')}`, `Standing charge: ${format.money(0.4, 'EUR')}`, 'CO₂ equivalent: 8.7 kg']);
  assert.ok(lines(at).includes('Energy from the meter’s own kWh.'), lines(at).join('\n'));
  assert.ok(lines(at).includes('CO₂ from the gas’s energy, at the UK government’s factor for natural gas.'));
  assert.ok(!requests.some((r) => r.path === '/energy/tariffs'), 'no tariffs read for the meter’s own energy');
});

test('gas through the calorific value names the values of the gas tariffs in force in the period, from the tariffs', async () => {
  const through = (to) =>
    answer({ to: iso(to), as_of: iso(to), from: iso(MONDAY), hours: undefined, media: { gas: gasToday({ hours: undefined, wh: 47040, wh_source: 'calorific_value', days: [{ start: iso(MONDAY), volume_l: 4200, wh: 47040 }] }) } });
  // Monday and Tuesday: the first tariff only.
  core(() => through(TODAY + 24 * HOUR));
  let { at } = await open('/energy/gas');
  assert.ok(requests.some((r) => r.path === '/energy/tariffs'));
  assert.ok(lines(at).includes('Energy from the volume at 11.2 kWh per m³ (the calorific value).'), lines(at).join('\n'));
  // To Friday: both, each once.
  core(() => through(TODAY + 4 * 24 * HOUR));
  ({ at } = await open('/energy/gas'));
  assert.ok(lines(at).includes('Energy from the volume at 11.2 and 11.4 kWh per m³ (the calorific value).'), lines(at).join('\n'));
  // Tariffs that cannot be read: the line without the figure.
  const kept = tariffs;
  tariffs = { refusedWith: 403, error: { code: 'forbidden', message: 'forbidden' } };
  try {
    ({ at } = await open('/energy/gas'));
    assert.ok(lines(at).includes('Energy from the volume through the gas tariff’s calorific value.'), lines(at).join('\n'));
  } finally {
    tariffs = kept;
  }
});

test('the hours with gas and no energy are said, with the way to set the calorific value for whoever may configure the home', async () => {
  core(() => answer({ media: { gas: gasToday({ wh: 16800, wh_source: 'calorific_value', hours_without_wh: 3, cost: 1.85, cost_missing: 'calorific_value' }) } }));
  let { at } = await open('/energy/gas');
  const line = at.all((n) => n.localName === 'p' && n.textContent.startsWith('3 hours'))[0];
  assert.ok(line, at.textContent);
  assert.equal(line.textContent.trim(), '3 hours have gas and no energy, so their energy, cost and CO₂ are left out. Set the calorific value');
  assert.equal(line.all((n) => n.localName === 'a')[0].attributes.href, '/settings/energy');
  // With no gas price in force, the cost is not said; one hour, its plural form.
  core(() => answer({ media: { gas: gasToday({ wh: 16800, wh_source: 'calorific_value', hours_without_wh: 1 }) } }));
  ({ at } = await open('/energy/gas'));
  assert.ok(lines(at).includes('1 hour has gas and no energy, so its energy and CO₂ are left out. Set the calorific value'), lines(at).join('\n'));
  // Someone who may not configure the home reads the line with no link.
  system.session.value = { person: { id: 'u_bo', name: 'Bo' }, rights: { home: 'control' } };
  ({ at } = await open('/energy/gas'));
  assert.ok(lines(at).includes('1 hour has gas and no energy, so its energy and CO₂ are left out.'), lines(at).join('\n'));
  assert.equal(at.all((n) => n.localName === 'a' && n.attributes.href === '/settings/energy').length, 0);
});

test("water running: now from the live topic's water; the answer's running only with the time it was true, until the topic gives water; nothing when it does not run or for a period before now", async () => {
  const since = iso(now - 4 * 60e3);
  const asOf = format.time(now);
  core(() => answer({ media: { water: waterToday({ running: { flow_l_min: 6.5, minutes: 4, since } }) } }));
  const { at } = await open('/energy/water');
  assert.ok(sockets.at(-1).got.some((m) => m.op === 'sub' && m.topics.includes('energy')), 'the live topic is held');
  assert.equal(running(at), `Running at ${asOf}: 6.5 L/min for 4 min`, 'from the answer, at its as_of, never "now"');
  // A topic with no water (not filled yet, or none the person may see) leaves it to the answer.
  say({});
  await settle(200);
  assert.equal(running(at), `Running at ${asOf}: 6.5 L/min for 4 min`, 'from the answer while no live water came');
  // The live topic's water, the fresher.
  say({ water: { flow_l_min: 4, minutes: 35, since: iso(now - 35 * 60e3) } });
  await settle(200);
  assert.equal(running(at), 'Running now: 4 L/min for 35 min');
  // Just begun: no minutes yet.
  say({ water: { flow_l_min: 5, minutes: 0, since: iso(now) } });
  await settle(200);
  assert.equal(running(at), 'Running now: 5 L/min');
  // The live topic says it stopped: nothing, whatever the answer said.
  say({ water: { flow_l_min: 0, minutes: 0 } });
  await settle(200);
  assert.equal(running(at), undefined);
  // Once the topic gave water, the answer's line does not come back, even when a message has none.
  say({});
  await settle(200);
  assert.equal(running(at), undefined, "the answer's running is older than what the topic said");
  // Yesterday: nothing of now.
  button(at, 'Previous period').click();
  await settle(400);
  assert.equal(running(at), undefined);
  // The answer's run in its first minute, with its time.
  core(() => answer({ media: { water: waterToday({ running: { flow_l_min: 6.5, minutes: 0, since: iso(now) } }) } }));
  const begun = await open('/energy/water');
  assert.equal(running(begun.at), `Running at ${asOf}: 6.5 L/min`);
  // Not running: nothing.
  core(() => answer({ media: { water: waterToday() } }));
  const other = await open('/energy/water');
  say({});
  await settle(200);
  assert.equal(running(other.at), undefined);
  assert.deepEqual(stats(other.at), ['Volume: 740 L']);
});

test("the meters: a sub-meter under its parent with the parent's rest, signed, and why it is below zero, as nested lists", async () => {
  core(() => answer({ media: { water: waterToday() } }));
  let { at } = await open('/energy/water');
  const card = cardTitled(at, 'Meters');
  assert.ok(card, at.textContent);
  const rows = card.all((n) => n.is('row')).map((n) => n.textContent);
  assert.deepEqual(rows, ['Water meter740 L', 'Hot water meter260 L', 'The rest of Water meterwhat it counted beyond the meters under it480 L']);
  const under = card.all((n) => n.is('energy-media-under'))[0];
  assert.ok(under && under.all((n) => n.is('row')).length === 2, 'the sub-meter and the rest under their parent');
  // A list a screen reader hears as one, and the parts under a meter a list inside its item: the nesting is heard, not only seen.
  const items = (list) => list.childNodes.filter((n) => n.localName === 'li');
  const top = card.all((n) => n.localName === 'ul')[0];
  assert.equal(top?.attributes.role, 'list');
  assert.equal(items(top).length, 1, 'one top-level meter');
  const inner = items(top)[0].childNodes.find((n) => n.localName === 'ul');
  assert.ok(inner === under && inner.attributes.role === 'list', "the parts under the meter a list in the meter's own item");
  assert.deepEqual(items(inner).map((n) => n.textContent), ['Hot water meter260 L', 'The rest of Water meterwhat it counted beyond the meters under it480 L']);
  assert.equal(card.all((n) => n.is('row'))[0].attributes.href, '/device/d_water');
  // Below zero: its sign and its reason.
  core(() =>
    answer({
      media: {
        water: waterToday({
          parts: [
            { device: 'd_water', part: 'main', volume_l: 740, rest_l: -30, rest_reason: 'meters_disagree' },
            { device: 'd_hot', part: 'main', volume_l: 770, parent: { device: 'd_water', part: 'main' } },
          ],
        }),
      },
    }),
  );
  ({ at } = await open('/energy/water'));
  const disagree = cardTitled(at, 'Meters').all((n) => n.is('row')).map((n) => n.textContent);
  assert.deepEqual(disagree, ['Water meter740 L', 'Hot water meter770 L', `The rest of Water meterThe meters under it counted more than it: they disagree.${format.quantity(-30, 'litre', 0)}`]);
  assert.match(format.quantity(-30, 'litre', 0), /^[-−]30 L$/);
  core(() =>
    answer({
      media: {
        water: waterToday({
          parts: [
            { device: 'd_water', part: 'main', volume_l: 740, rest_l: -5, rest_reason: 'timing' },
            { device: 'd_hot', part: 'main', volume_l: 745, parent: { device: 'd_water', part: 'main' } },
          ],
        }),
      },
    }),
  );
  ({ at } = await open('/energy/water'));
  assert.ok(cardTitled(at, 'Meters').textContent.includes('A little below zero: the meters were read at different moments.'));
  // Gas's meters with their energy.
  core(() => answer({ media: { gas: gasToday({ wh: 47040, wh_source: 'meter', parts: [{ device: 'd_gas', part: 'main', volume_l: 4200, wh: 47040 }] }) } }));
  ({ at } = await open('/energy/gas'));
  assert.deepEqual(cardTitled(at, 'Meters').all((n) => n.is('row')).map((n) => n.textContent), ['Gas meter47 kWh4.2 m³']);
});

test('the Overview: the gas and water tiles lead to their tabs, and "What it cost" has gas, water and each one\'s standing charge as given, electricity\'s named so beside them', async () => {
  const eur = (v) => format.money(v, 'EUR');
  const withMedia = (gas) =>
    answer({
      fixed_cost: 0.35,
      days_charged: 1,
      cost: 1.2 + 0.35 + 5.17 + 0.4 + 1.554 + 0.2,
      media: { gas, water: waterToday({ cost: 1.554, fixed_cost: 0.2 }) },
    });
  core(() => withMedia(gasToday({ wh: 47040, wh_source: 'meter', cost: 5.17, fixed_cost: 0.4 })));
  let { at, path } = await open('/energy');
  const tiles = at.all((n) => n.is('eflow-tile'));
  assert.deepEqual(
    tiles.map((n) => [n.localName, n.all((x) => x.is('eflow-tile-name'))[0].textContent, n.all((x) => x.is('eflow-tile-value'))[0].textContent]),
    [
      ['button', 'Gas', '47 kWh'],
      ['button', 'Water', '740 L'],
    ],
  );
  const table = at.all((n) => n.localName === 'table')[0];
  assert.deepEqual(table.all((n) => n.localName === 'th' && n.attributes.scope === 'col').map((n) => n.textContent), ['Source', 'Amount', 'Cost']);
  const rows = table.all((n) => n.localName === 'tr').slice(1).map((tr) => tr.all((n) => n.localName === 'th' || n.localName === 'td').map((n) => n.textContent));
  assert.deepEqual(rows, [
    ['Energy used', '4 kWh', eur(1.2)],
    ['Gas', '47 kWh', eur(5.17)],
    ['Water', '740 L', eur(1.554)],
    ['Electricity standing charge (1 day)', '', eur(0.35)],
    ['Gas standing charge', '', eur(0.4)],
    ['Water standing charge', '', eur(0.2)],
    ['Net total', '', eur(1.2 + 0.35 + 5.17 + 0.4 + 1.554 + 0.2)],
  ]);
  tiles[0].click();
  await settle(400);
  assert.equal(path(), '/energy/gas');
  ({ at, path } = await open('/energy'));
  at.all((n) => n.is('eflow-tile'))[1].click();
  await settle(400);
  assert.equal(path(), '/energy/water');
  // Gas with no energy: its volume, in m³ on the tile and in the row.
  core(() => withMedia(gasToday({ wh_source: 'none', hours_without_wh: 2 })));
  ({ at } = await open('/energy'));
  assert.equal(at.all((n) => n.is('eflow-tile-value'))[0].textContent, '4.2 m³');
  const gasRow = at.all((n) => n.localName === 'tr' && n.all((x) => x.localName === 'th')[0]?.textContent === 'Gas')[0];
  assert.deepEqual(gasRow.all((n) => n.localName === 'td').map((n) => n.textContent), ['4.2 m³', '']);
  // Beside water alone too, the fixed charges are electricity's; without days, the name alone.
  core(() => answer({ fixed_cost: 0.35, cost: 1.2 + 0.35, media: { water: waterToday() } }));
  ({ at } = await open('/energy'));
  assert.ok(at.all((n) => n.localName === 'th' && n.textContent === 'Electricity standing charge').length === 1, at.textContent);
  // No gas and no water: the column is the energy, no tiles, and the fixed charges as before.
  core(() => answer({ fixed_cost: 0.35, days_charged: 30, cost: 1.2 + 0.35 }));
  ({ at } = await open('/energy'));
  assert.deepEqual(at.all((n) => n.localName === 'th' && n.attributes.scope === 'col').map((n) => n.textContent), ['Source', 'Energy', 'Cost']);
  assert.ok(at.all((n) => n.localName === 'th' && n.textContent === 'Fixed charges for 30 days').length === 1, at.textContent);
  assert.equal(at.all((n) => n.is('eflow-tile')).length, 0);
  // On a wall panel the tiles lead nowhere: the panel lets no Gas or Water through.
  panelState.panel.value = { page: '' };
  core(() => withMedia(gasToday({ wh: 47040, wh_source: 'meter' })));
  ({ at } = await open('/energy'));
  assert.deepEqual(at.all((n) => n.is('eflow-tile')).map((n) => n.localName), ['div', 'div']);
});

test("the Overview marks gas's figures that leave out hours with no energy, on the tile and in the row, never a silent cost", async () => {
  const eur = (v) => format.money(v, 'EUR');
  core(() => answer({ cost: 1.2 + 1.85, media: { gas: gasToday({ wh: 16800, wh_source: 'calorific_value', hours_without_wh: 3, cost: 1.85, cost_missing: 'calorific_value' }) } }));
  let { at } = await open('/energy');
  const tile = at.all((n) => n.is('eflow-tile'))[0];
  assert.equal(tile.all((n) => n.is('eflow-tile-value'))[0].textContent, '16.8 kWh');
  assert.equal(tile.all((n) => n.is('eflow-tile-note'))[0]?.textContent, 'of 4.2 m³, 3 hours without energy');
  assert.ok(at.all((n) => n.localName === 'li').some((n) => n.textContent === 'Gas: 16.8 kWh of 4.2 m³, 3 hours without energy.'), 'what a screen reader is told too');
  const gasRow = () => at.all((n) => n.localName === 'tr' && n.all((x) => x.localName === 'th')[0]?.textContent === 'Gas')[0];
  assert.deepEqual(gasRow().all((n) => n.localName === 'td').map((n) => n.textContent), ['16.8 kWhof 4.2 m³, 3 hours without energy', eur(1.85)]);
  // No energy at all: the volume is whole, so the tile says nothing more; the row's cost leaves the hours out, and says so.
  core(() => answer({ cost: 1.2, media: { gas: gasToday({ wh_source: 'none', hours_without_wh: 2, cost: 0, cost_missing: 'calorific_value' }) } }));
  ({ at } = await open('/energy'));
  assert.equal(at.all((n) => n.is('eflow-tile-note')).length, 0);
  assert.deepEqual(gasRow().all((n) => n.localName === 'td').map((n) => n.textContent), ['4.2 m³2 hours without energy', eur(0)]);
});

test('gas keeps its unit as it grows: m³ from none of it, never Wh where no energy of it is known, on the tile, in the row and on its tab', async () => {
  // As the core answers: no gas in the period gives `wh` 0 and no `wh_source`; then a meter that counts only volume gives none.
  const none = { volume_l: 0, wh: 0, co2_g: 0, days: [{ start: iso(TODAY), volume_l: 0, wh: 0 }], hours: [{ start: iso(TODAY), volume_l: 0, wh: 0 }], parts: [] };
  const some = (volume_l) => gasToday({ volume_l, wh_source: 'none', hours_without_wh: 1 });
  const row = (at) => at.all((n) => n.localName === 'tr' && n.all((x) => x.localName === 'th')[0]?.textContent === 'Gas')[0].all((n) => n.localName === 'td')[0].textContent;
  for (const [gas, want] of [[none, '0 m³'], [some(4), '0.004 m³'], [some(222), '0.222 m³'], [some(999.6), '1 m³'], [some(7200), '7.2 m³'], [some(12345), '12.35 m³']]) {
    core(() => answer({ media: { gas } }));
    const { at } = await open('/energy');
    assert.equal(at.all((n) => n.is('eflow-tile-value'))[0].textContent, want);
    assert.equal(row(at), want);
  }
  // The tab with no gas: its volume alone, no energy and no CO₂ of it, and bars in m³.
  core(() => answer({ media: { gas: none } }));
  const { at } = await open('/energy/gas');
  assert.deepEqual(stats(at), ['Volume: 0 m³']);
  assert.ok(!lines(at).some((s) => s.startsWith('CO₂')), lines(at).join('\n'));
  assert.equal(axisUnit(at), 'm³');
});

test('one figure written one way: gas below 1 m³ in m³ and energy below 1 kWh in Wh on the tile as in the row; litres whole in the chart, as the figures', async () => {
  core(() => answer({ media: { gas: gasToday({ volume_l: 420, days: [{ start: iso(TODAY), volume_l: 420 }], hours: undefined, parts: [{ device: 'd_gas', part: 'main', volume_l: 420 }] }) } }));
  let { at } = await open('/energy');
  const tile = () => at.all((n) => n.is('eflow-tile-value'))[0].textContent;
  const row = (name) => at.all((n) => n.localName === 'tr' && n.all((x) => x.localName === 'th')[0]?.textContent.startsWith(name))[0].all((n) => n.localName === 'td')[0].textContent;
  assert.equal(tile(), '0.42 m³');
  assert.equal(row('Gas'), '0.42 m³');
  core(() => answer({ media: { gas: gasToday({ wh: 500, wh_source: 'meter' }) } }));
  ({ at } = await open('/energy'));
  assert.equal(tile(), '500 Wh');
  assert.equal(row('Gas'), '500 Wh');
  // The Water tab's chart: whole litres, from 1,000 L m³ with up to two decimals, as its figures write them.
  core(() => answer({ media: { water: waterToday({ volume_l: 1812.47, hours: [{ start: iso(TODAY + 6 * HOUR), volume_l: 312.47 }, { start: iso(TODAY + 7 * HOUR), volume_l: 1500 }] }) } }));
  ({ at } = await open('/energy/water'));
  assert.deepEqual(stats(at), ['Volume: 1.81 m³']);
  button(at, 'Show as a table').click();
  await settle();
  const cells = at.all((n) => n.localName === 'td').map((n) => n.textContent);
  assert.ok(cells.includes('312 L') && cells.includes('1.5 m³'), cells.join(' | '));
});

test('every text of the tabs in every language, with its plural forms', () => {
  const langs = { en, ...everyLanguage() };
  const keys = Object.keys(en).filter((k) => k.startsWith('energy_media.') || ['energy.amount', 'energy.row_standing_gas', 'energy.row_standing_water', 'energy.row_standing_electricity', 'energy.row_standing_electricity_days', 'energy.without_wh', 'energy.without_wh_of'].includes(k));
  assert.ok(keys.length >= 20, keys.join(' '));
  for (const [l, d] of Object.entries(langs))
    for (const k of keys) {
      assert.ok(d[k], `${l}: ${k}`);
      if (typeof en[k] === 'object') assert.deepEqual(Object.keys(d[k]).sort(), [...new Intl.PluralRules(l).resolvedOptions().pluralCategories].sort(), `${l}: ${k}`);
    }
  assert.equal(langs.pl['energy_media.without_wh'].few, 'W {count} godzinach jest gaz, a nie ma energii, więc ich energia i CO₂ są pominięte.');
  assert.equal(langs.it['energy_media.without_wh_cost'].many, "{count} ore hanno gas ma non energia: energia, costo e CO₂ di quelle ore non sono inclusi.");
});

/** The modules a module imports statically (not `import()`), by their paths under ui/src, and so on: what loads with it. */
function staticGraph(from) {
  const seen = new Set();
  const visit = (file) => {
    if (seen.has(file)) return;
    seen.add(file);
    const src = readFileSync(new URL(`../src/${file}`, import.meta.url), 'utf8');
    for (const m of src.matchAll(/^\s*(?:import|export)\s(?!type\b)(?:[^'";]*?\sfrom\s)?['"](\.{1,2}\/[^'"]+)['"]/gm)) {
      const base = new URL(m[1], new URL(`../src/${file}`, import.meta.url));
      const found = ['', '.ts', '.tsx', '/index.ts', '/index.tsx'].map((x) => new URL(base.href + x)).find((u) => existsSync(u) && !u.pathname.endsWith('/'));
      if (found && /\.(ts|tsx)$/.test(found.pathname)) visit(decodeURIComponent(found.pathname).replace(/^.*\/ui\/src\//, ''));
    }
  };
  visit(from);
  return seen;
}

test("nothing of the tabs is in the first load or in the Energy page's own chunk: each is a chunk of its own, loaded when first opened", () => {
  const slots = readFileSync(new URL('../src/energy/slots.tsx', import.meta.url), 'utf8');
  assert.match(slots, /id: 'gas'[^\n]*lazyPart\(\(\) => import\('\.\/Gas'\)/);
  assert.match(slots, /id: 'water'[^\n]*lazyPart\(\(\) => import\('\.\/Water'\)/);
  const ours = ['energy/Gas.tsx', 'energy/Water.tsx', 'energy/media.tsx'];
  const first = staticGraph('main.tsx');
  assert.ok(first.has('app.tsx') && first.has('kit/kit.tsx'), 'the walk follows the first load');
  for (const f of ours) assert.ok(!first.has(f), `${f} in the first load`);
  const page = staticGraph('pages/Energy.tsx');
  assert.ok(page.has('energy/slots.tsx') && page.has('energy/overview.tsx'), "the walk follows the page's chunk");
  for (const f of ours) assert.ok(!page.has(f), `${f} in the Energy page's chunk`);
  // Nor in the Overview's cards that draw gas and water, chunks of their own; neither card loads the other's.
  for (const [card, other] of [
    ['energy/where.tsx', 'energy/costs.tsx'],
    ['energy/costs.tsx', 'energy/where.tsx'],
  ]) {
    const held = staticGraph(card);
    assert.ok(!page.has(card), `${card} in the Energy page's chunk`);
    for (const f of [...ours, other, 'energy/overview.tsx']) assert.ok(!held.has(f), `${f} with ${card}`);
  }
});

test('a meter of a device the person does not see is "A device" in the meters, never its id', async () => {
  live.devices.value = live.devices.value.filter((d) => d.id !== 'd_hot');
  core(() => answer({ media: { water: waterToday() } }));
  const { at } = await open('/energy/water');
  const rows = cardTitled(at, 'Meters').all((n) => n.is('row')).map((n) => n.textContent);
  assert.ok(rows.includes('A device260 L'), rows.join(' | '));
  assert.ok(!rows.some((r) => r.includes('d_hot')));
});
