// The Energy page with the sun, the battery and the car (docs/development/ui.md,
// "Energy"): Electricity's hour bars above and below zero by the
// answer's streams in their colours, drawn and returned in one hour, each
// series named in the readout and the table with its amount as given; without
// a grid, measured and estimated stacked, the estimate hatched; the sun and
// battery figures, each ratio's formula under an (i); the money the sun saved
// beside the costs and never in the net total; CO₂ with the hours with no
// intensity and its source, and for a day the cleaner hours in three bands of
// the day's own hours with a list for a screen reader, never red; the
// Overview's picture with the sun, the battery charged from the grid at
// night, the car for one charger and items for two, the battery's losses only
// where the answer gives them (a day or longer), a home use below zero not
// known.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Route, Router, Switch } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, hide, load, requests, settle } from './harness.mjs';

globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
document.documentElement.classList ??= { add() {}, remove() {} };

const Z = 'Europe/London';
const HOUR = 3600e3;
/** Tuesday 24 November 2026, 09:00 in London. */
const NOW = Date.parse('2026-11-24T09:00:00Z');
const TODAY = Date.parse('2026-11-24T00:00:00Z');
const realNow = Date.now;
const iso = (ms) => new Date(ms).toISOString();

let live, system, format, EnergyPage, electricity;
const part = (id, caps, more) => ({ id, capabilities: caps.map((capability) => ({ capability })), ...more });
const mains = { id: 'd_mains', name: 'Mains meter', module: 'shelly', kind: 'energy_meter', parts: [part('main', ['energy_meter', 'power_measurement'], { energy: { role: 'grid' } })] };
const heat = { id: 'd_heat', name: 'Heat pump', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter'])] };
const wallbox = { id: 'd_wallbox', name: 'Wallbox', module: 'shelly', kind: 'ev_charger', parts: [part('main', ['ev_charger', 'energy_meter'], { energy: { role: 'charger' } })] };
const garage = { id: 'd_garage', name: 'Garage charger', module: 'shelly', kind: 'ev_charger', parts: [part('main', ['ev_charger', 'energy_meter'], { energy: { role: 'charger' } })] };
const intensity = { id: 'd_co2', name: 'Grid intensity', module: 'electricity_maps', kind: 'power_grid', parts: [part('grid', ['carbon_intensity'])] };
const home = { name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'] };

/** An hour of today: what a test says of it, nothing else. */
const hour = (i, more) => ({ start: iso(TODAY + i * HOUR), measured_wh: 0, estimated_wh: 0, ...more });
/**
 * Today until 09:00 in a home with a grid meter, solar and a battery: at midnight the battery charged from the grid, at 06:00 it
 * gave the home energy, at 07:00 the grid gave and took in the same hour, at 08:00 the sun charged the battery and was returned.
 */
const sunny = (more) => ({
  from: iso(TODAY),
  to: iso(TODAY + 24 * HOUR),
  as_of: iso(NOW),
  currency: 'EUR',
  price: 'fixed',
  measured_wh: 9000,
  estimated_wh: 0,
  energy_cost: 1.2,
  fixed_cost: 0.3,
  days_charged: 1,
  cost: 1.2 + 0.3 - 0.1,
  grid: { drawn_wh: 4000, returned_wh: 1800, cost: 1.2, credit: 0.1, parts: [{ device: 'd_mains', part: 'main' }], netted: false },
  home: { wh: 9000 },
  rest: { wh: 2000 },
  solar: { produced_wh: 9000, direct_wh: 4200, to_battery_wh: 1200, returned_wh: 1800, used_wh: 5000, saved: 0.8, parts: [{ device: 'd_inverter', part: 'main' }] },
  battery: { charged_wh: 2200, discharged_wh: 800, from_sun_wh: 1200, from_grid_wh: 1000, to_home_wh: 800, to_grid_wh: 0, level_start: 30, level_end: 64, losses_wh: 150, losses_approximate: true, losses_cost: 0.02, parts: [{ device: 'd_hybrid', part: 'battery' }] },
  flows: [
    { from: 'grid', to: 'battery', wh: 1000 },
    { from: 'grid', to: 'home', wh: 3000 },
    { from: 'sun', to: 'home', wh: 4200 },
    { from: 'sun', to: 'battery', wh: 1200 },
    { from: 'sun', to: 'grid', wh: 1800 },
    { from: 'battery', to: 'home', wh: 800 },
  ],
  ratios: { self_sufficiency: 0.55, self_sufficiency_gross: 0.56, self_consumption: 0.8 },
  days: [{ start: iso(TODAY), measured_wh: 9000, estimated_wh: 0, cost: 1.2, drawn_wh: 4000, returned_wh: 1800, produced_wh: 9000, charged_wh: 2200, discharged_wh: 800, home_wh: 9000 }],
  hours: [
    hour(0, { drawn_wh: 1500, charged_wh: 1000, home_wh: 500 }),
    ...[1, 2, 3, 4, 5].map((i) => hour(i, { drawn_wh: 300, home_wh: 300 })),
    hour(6, { drawn_wh: 200, discharged_wh: 800, home_wh: 1000 }),
    hour(7, { drawn_wh: 300, produced_wh: 4000, returned_wh: 800, home_wh: 3500 }),
    hour(8, { produced_wh: 5000, charged_wh: 1200, returned_wh: 1000, home_wh: 2800 }),
  ],
  parts: [{ device: 'd_heat', part: 'main', wh: 4000, cost: 0.5, estimated: false, role: 'consumer' }],
  unmetered: [],
  ...more,
});

let energy = () => sunny();
let samples = () => ({ unit: 'gram_per_kilowatt_hour', resolution: '1h', points: [] });
function core() {
  answers((method, path) => {
    if (path.startsWith('/energy')) return energy(new URL(`http://x${path}`).searchParams);
    if (path.startsWith('/history/samples')) return samples(new URL(`http://x${path}`).searchParams);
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
const num = (n, a) => Number(n.attributes[a]);
const bars = (at) => at.all((n) => n.localName === 'rect' && n.is('chart-bar'));
const zeroY = (at) => num(at.all((n) => n.is('chart-zero'))[0], 'y1');
const card = (at, title) => at.all((n) => n.localName === 'section' && n.all((x) => x.localName === 'h2' && x.textContent === title).length)[0];
const nodes = (at) => at.all((n) => n.localName === 'g' && n.is('eflow-node'));
const kinds = (at) => nodes(at).map((n) => ['grid', 'sun', 'battery', 'losses', 'car', 'rest', 'device', 'estimated'].find((k) => n.is(`tone-${k}`)));
const hidden = (at) => at.all((n) => n.localName === 'ul' && n.is('visually-hidden'))[0]?.all((n) => n.localName === 'li').map((n) => n.textContent) ?? [];
const rowsOf = (table) => table.all((n) => n.localName === 'tr').slice(1).map((tr) => tr.all((n) => n.localName === 'th' || n.localName === 'td').map((n) => n.textContent));

before(async () => {
  Date.now = () => NOW;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  ({ EnergyPage } = await load('/src/pages/Energy.tsx'));
  electricity = await load('/src/energy/Electricity.tsx');
  // The Overview's lazy cards, loaded here once so that each test draws them at once, not after a settle that may be short under load.
  await load('/src/energy/where.tsx');
  await load('/src/energy/costs.tsx');
});
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  Date.now = realNow;
  await done();
});
beforeEach(() => {
  system.setSystem({ ...home, energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  format.formatPrefs.value = { timeZone: Z, temperature: 'celsius' };
  format.unitTable.value = {
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
    watt: { symbol: 'W', quantity: 'power', factor: 1, offset: 0 },
    kilowatt: { symbol: 'kW', quantity: 'power', factor: 1000, offset: 0 },
    gram: { symbol: 'g', quantity: 'mass', factor: 0.001, offset: 0 },
    kilogram: { symbol: 'kg', quantity: 'mass', factor: 1, offset: 0 },
  };
  live.devices.value = [mains, heat, wallbox, intensity];
  energy = () => sunny();
  samples = () => ({ unit: 'gram_per_kilowatt_hour', resolution: '1h', points: [] });
  requests.length = 0;
  core();
});

test('with a grid the hour bars stand above zero for drawn, produced and discharged and below it for charged and returned, each in its colour; one hour holds drawn and returned', async () => {
  const { at } = await open('/energy/electricity');
  const legend = at.all((n) => n.is('chart-legend'))[0].all((n) => n.localName === 'li').map((n) => n.textContent);
  assert.deepEqual(legend, ['Drawn from the grid', 'Produced by the sun', 'From the battery', 'Into the battery', 'Returned to the grid']);
  const zero = zeroY(at);
  const above = (r) => num(r, 'y') + num(r, 'height') <= zero + 0.01;
  const below = (r) => num(r, 'y') >= zero - 0.01;
  const of = (tone) => bars(at).filter((r) => r.is(`tone-${tone}`));
  assert.equal(of('sun').length, 2);
  assert.ok(of('sun').every(above), 'the sun above zero');
  // The battery: discharged at 06:00 above, charged at midnight and at 08:00 below.
  assert.deepEqual(of('battery').map((r) => (above(r) ? 'up' : below(r) ? 'down' : '?')), ['up', 'down', 'down']);
  // 07:00: the grid's drawn above zero and its returned below, in the same hour's place.
  const grid = of('grid');
  const at7 = grid.filter((r) => Math.abs(num(r, 'x') - num(grid[7], 'x')) < 0.01);
  assert.equal(at7.length, 2, 'drawn and returned at 07:00');
  assert.ok(at7.some(above) && at7.some(below));
  assert.ok(bars(at).every((r) => !r.is('is-hatched')), 'nothing estimated apart with the home’s meters');
  // The readout names each series with its amount as given, never signed (the first press reads the last hour, the next 07:00).
  const svg = at.all((n) => n.localName === 'svg' && n.attributes.role === 'img')[0];
  svg.fire('keydown', { key: 'ArrowLeft' });
  await settle();
  svg.fire('keydown', { key: 'ArrowLeft' });
  await settle();
  const readout = at.all((n) => n.is('chart-readout'))[0].textContent;
  assert.ok(readout.endsWith(`: ${format.list(['Drawn from the grid 300 Wh', 'Produced by the sun 4 kWh', 'Returned to the grid 800 Wh'])}`), readout);
  assert.ok(readout.startsWith(format.dateTime(TODAY + 7 * HOUR)), readout);
  // And the table names each series.
  at.all((n) => n.localName === 'button' && n.is('chart-table-toggle'))[0].click();
  await settle();
  const table = at.all((n) => n.localName === 'table' && n.is('chart-table'))[0];
  assert.deepEqual(table.all((n) => n.localName === 'th' && n.attributes.scope === 'col').map((n) => n.textContent), ['When', ...legend]);
  assert.deepEqual(rowsOf(table)[0].slice(1), ['1.5 kWh', '–', '–', '1 kWh', '–']);
});

test('without a grid, what was measured and what was estimated stack, the estimate hatched in its colour', async () => {
  energy = () => ({
    ...sunny({ grid: undefined, home: undefined, rest: undefined, solar: undefined, battery: undefined, flows: undefined, ratios: undefined }),
    measured_wh: 1200,
    estimated_wh: 300,
    hours: [hour(0, { measured_wh: 400 }), hour(1, { measured_wh: 400, estimated_wh: 200 }), hour(2, { measured_wh: 400, estimated_wh: 100 })],
  });
  const { at } = await open('/energy/electricity');
  const rects = bars(at);
  assert.equal(rects.filter((r) => r.is('tone-home')).length, 3);
  const est = rects.filter((r) => r.is('tone-estimated'));
  assert.equal(est.length, 2);
  for (const r of est) {
    assert.ok(r.is('is-hatched'));
    const id = /^url\(#(.+)\)$/.exec(r.attributes.fill)?.[1];
    const pattern = at.all((n) => n.localName === 'pattern' && n.attributes.id === id)[0];
    assert.ok(pattern, `its pattern, ${r.attributes.fill}`);
    assert.ok(pattern.is('tone-estimated'), 'stripes in the estimate’s colour');
  }
  const swatches = at.all((n) => n.is('chart-swatch'));
  assert.deepEqual(swatches.map((n) => n.is('is-hatched')), [false, true]);
  assert.match(at.textContent, /Energy per hour, estimates included/);
  assert.equal(card(at, 'Sun and battery'), undefined, 'no sun and no battery: no such card');
  // A hatched bar takes its fill from its pattern, every other its colour.
  const css = readFileSync(new URL('../src/pages/chart.css', import.meta.url), 'utf8');
  assert.match(css, /\.chart-bar:not\(\.is-hatched\)\s*\{\s*fill: var\(--tone/);
});

test('the sun and the battery: self-sufficiency, as an inverter app counts it and self-consumption, each with its formula under an (i)', async () => {
  const { at } = await open('/energy/electricity');
  const c = card(at, 'Sun and battery');
  assert.ok(c);
  const stats = c.all((n) => n.is('stat'));
  assert.deepEqual(
    stats.map((s) => [s.all((n) => n.is('stat-label'))[0].textContent, s.all((n) => n.is('stat-value'))[0].textContent]),
    [
      ['Self-sufficiency', '55%'],
      ['As an inverter app counts it', '56%'],
      ['Self-consumption', '80%'],
    ],
  );
  const info = (s) => s.all((n) => n.localName === 'button')[0];
  const formula = (s) => s.all((n) => n.is('energy-formula'))[0];
  for (const s of stats) {
    assert.equal(info(s).attributes['aria-expanded'], 'false');
    assert.equal(info(s).attributes['aria-controls'], formula(s).attributes.id);
    assert.ok('hidden' in formula(s).attributes, 'the formula hidden until asked');
  }
  info(stats[0]).click();
  await settle();
  assert.equal(info(stats[0]).attributes['aria-expanded'], 'true');
  assert.ok(!('hidden' in formula(stats[0]).attributes));
  assert.equal(formula(stats[0]).textContent, 'The sun used at home, straight away and through the battery by its share from the sun, ÷ the home’s use.');
  info(stats[1]).click();
  info(stats[2]).click();
  await settle();
  assert.match(formula(stats[1]).textContent, /^1 − drawn from the grid ÷ the home’s use/);
  assert.match(formula(stats[2]).textContent, /÷ what the sun produced\.$/);
  // The sun's figures and what it saved, the battery's with its levels and its losses, approximate, with their cost.
  const figures = c.all((n) => n.localName === 'dl').map((dl) => dl.all((n) => n.localName === 'div').map((d) => `${d.all((x) => x.localName === 'dt')[0].textContent}: ${d.all((x) => x.localName === 'dd')[0].textContent}`));
  const eur = (v) => format.money(v, 'EUR');
  assert.deepEqual(figures, [
    ['Produced: 9 kWh', 'Used at home, straight away and through the battery: 5 kWh', 'Used straight away: 4.2 kWh', 'Charged the battery: 1.2 kWh', 'Returned to the grid: 1.8 kWh', `Saved: ${eur(0.8)}`],
    ['Charged: 2.2 kWh', 'Discharged: 800 Wh', 'Level at the start: 30%', 'Level at the end: 64%', `Losses: 150 Wh, approximate · ${eur(0.02)}`],
  ]);
  assert.match(c.textContent, /What the sun saved is shown beside the cost, never taken off it\./);
});

test('"What it cost": the sun used at home with what it saved beside it, never in the net total; the battery’s energy alone; its losses with their cost beside them, which is inside what was drawn', async () => {
  const { at } = await open('/energy');
  // "What it cost" is a chunk of its own, loaded beside the Overview's other cards when the page first draws them.
  const tableOf = () => at.all((n) => n.localName === 'table' && n.is('energy-table'))[0];
  for (let i = 0; i < 50 && !tableOf(); i++) await settle(100);
  const table = tableOf();
  const eur = (v) => format.money(v, 'EUR');
  assert.deepEqual(rowsOf(table), [
    ['Drawn from the grid', '4 kWh', eur(1.2)],
    ['Returned to the grid', '1.8 kWh', eur(-0.1)],
    ['Sun used at home', '5 kWh', `Saved ${eur(0.8)}`],
    ['From the home battery', '800 Wh', ''],
    ['Battery losses', '150 Wh', `of which losses ${eur(0.02)}`],
    ['Fixed charges for 1 day', '', eur(0.3)],
    ['Net total', '', eur(1.4)],
  ]);
  // Words beside the costs, muted, never a cost of their own: the sun's saving and the losses' share of what was drawn.
  const cells = table.all((n) => n.localName === 'td' && n.is('muted')).map((n) => n.textContent);
  assert.deepEqual(cells, [`Saved ${eur(0.8)}`, `of which losses ${eur(0.02)}`]);
  // The net total is the answer's, the saving not taken off it.
  assert.equal(at.all((n) => n.is('stat-value'))[0].textContent, eur(1.4));
  // No losses in the answer (an hour, or no capacity and no week): no row.
  energy = () => sunny({ battery: { ...sunny().battery, losses_wh: undefined, losses_cost: undefined, losses_approximate: undefined } });
  const again = (await open('/energy')).at;
  const names = rowsOf(again.all((n) => n.localName === 'table' && n.is('energy-table'))[0]).map((r) => r[0]);
  assert.ok(!names.includes('Battery losses'), names.join(', '));
  assert.ok(!kinds(again).includes('losses'), 'nor a node for them');
});

test('CO₂: the period’s figure in kg, the hours with no intensity and its source; the cleaner hours of the day in three bands of its own hours, listed for a screen reader, never red', async () => {
  energy = () => sunny({ co2: { g: 1840, hours_missing: 2, source: 'd_co2' } });
  // 00:00–09:00: eight hours with an intensity, 04:00 with none; their thirds by rank: three cleaner, three middle, two dirtier.
  const values = [100, 110, 120, 200, null, 220, 300, 310, 320];
  samples = () => ({ unit: 'gram_per_kilowatt_hour', resolution: '1h', points: values.flatMap((v, i) => (v === null ? [] : [[TODAY + i * HOUR, v, v, v]])) });
  const { at } = await open('/energy/electricity');
  const asked = requests.find((r) => r.path.startsWith('/history/samples'));
  assert.ok(asked, 'the source’s history read');
  const q = new URL(`http://x${asked.path}`).searchParams;
  assert.deepEqual([q.get('device'), q.get('part'), q.get('capability'), q.get('value'), q.get('resolution'), q.get('from')], ['d_co2', 'grid', 'carbon_intensity', 'intensity', '1h', iso(TODAY)]);
  const c = card(at, 'CO₂ from electricity');
  assert.equal(c.all((n) => n.is('stat-value'))[0].textContent, '1.8 kg');
  assert.match(c.textContent, /2 hours with energy drawn had no carbon intensity and are left out\./);
  assert.match(c.textContent, /Carbon intensity from Grid intensity\./);
  const hours = c.all((n) => n.localName === 'rect' && n.is('co2-hour'));
  assert.deepEqual(
    hours.map((r) => ['cleaner', 'middle', 'dirtier'].find((b) => r.is(`is-${b}`))),
    ['cleaner', 'cleaner', 'cleaner', 'middle', 'middle', 'middle', 'dirtier', 'dirtier'],
  );
  const list = c.all((n) => n.localName === 'ul' && n.is('visually-hidden'))[0].all((n) => n.localName === 'li').map((n) => n.textContent);
  const run = (a, b) => `${format.time(TODAY + a * HOUR)}–${format.time(TODAY + b * HOUR)}`;
  assert.deepEqual(list, [`Cleaner: ${run(0, 3)}`, `Middle: ${format.list([run(3, 4), run(5, 7)])}`, `Dirtier: ${run(7, 9)}`]);
  // The bands are among a period's own hours.
  assert.deepEqual(electricity.cleanerBands([5, 5, 5]), ['middle', 'middle', 'middle']);
  assert.deepEqual(electricity.cleanerBands([9, null, 1, 5]), ['dirtier', null, 'cleaner', 'middle']);
});

/** The custom properties a style sheet gives, as `#rrggbb`: those for the light theme and those under `:root[data-mode='dark']`. */
function themes(css) {
  const out = { light: {}, dark: {} };
  let depth = 0;
  let darkAt = -1;
  let i = 0;
  while (i < css.length) {
    if (css.startsWith('/*', i)) {
      i = css.indexOf('*/', i) + 2;
      continue;
    }
    const c = css[i];
    if (c === ':' && css.startsWith(":root[data-mode='dark']", i)) darkAt = depth;
    if (c === '{') depth++;
    if (c === '}') {
      depth--;
      if (depth === darkAt) darkAt = -1;
    }
    const m = /^(--[\w-]+):\s*(#[0-9a-f]{6}|var\((--[\w-]+)\))\s*;/i.exec(css.slice(i, i + 80));
    if (m) {
      (darkAt >= 0 ? out.dark : out.light)[m[1]] = m[2];
      i += m[0].length;
      continue;
    }
    i++;
  }
  return out;
}
const luminance = (hex) => {
  const [r, g, b] = [1, 3, 5].map((k) => parseInt(hex.slice(k, k + 2), 16) / 255).map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a, b) => {
  const [x, y] = [luminance(a), luminance(b)].sort((m, n) => n - m);
  return (x + 0.05) / (y + 0.05);
};

test('the cleaner hours’ tones in both themes: the middle at 3:1 against the card and so apart from an hour with no intensity, which draws nothing; the dirtier the darkest; never red', async () => {
  const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
  const strip = read('../src/energy/electricity.css');
  const sheets = [read('../src/styles/tokens.css'), read('../src/energy/colors.css'), strip].map(themes);
  const fills = Object.fromEntries([...strip.matchAll(/\.co2-hour\.is-(\w+),\s*\.co2-swatch\.is-\1\s*\{\s*fill: var\((--[\w-]+)\);\s*background: var\(\2\);/g)].map((m) => [m[1], m[2]]));
  assert.deepEqual(Object.keys(fills), ['cleaner', 'middle', 'dirtier'], 'each band’s bar and swatch in one colour');
  for (const theme of ['light', 'dark']) {
    // A theme's value: the dark one over the light one, a var() followed.
    const value = (name) => {
      let v;
      for (const s of sheets) v = s[theme][name] ?? s.light[name] ?? v;
      const ref = /^var\((--[\w-]+)\)$/.exec(v ?? '');
      return ref ? value(ref[1]) : v;
    };
    const card = value('--surface');
    const tone = Object.fromEntries(Object.entries(fills).map(([band, name]) => [band, value(name)]));
    for (const band of ['cleaner', 'middle', 'dirtier']) assert.match(tone[band] ?? '', /^#[0-9a-f]{6}$/i, `${theme} ${band}`);
    assert.ok(contrast(tone.middle, card) >= 3, `${theme}: the middle ${tone.middle} at ${contrast(tone.middle, card).toFixed(2)}:1 against the card ${card}`);
    assert.ok(contrast(tone.dirtier, card) >= 3, `${theme}: the dirtier ${tone.dirtier} at ${contrast(tone.dirtier, card).toFixed(2)}:1`);
    assert.ok(luminance(tone.dirtier) < luminance(tone.middle) && luminance(tone.middle) < luminance(tone.cleaner), `${theme}: the dirtier the darkest, ${JSON.stringify(tone)}`);
    for (const [band, hex] of Object.entries(tone)) {
      const [r, g, b] = [1, 3, 5].map((k) => parseInt(hex.slice(k, k + 2), 16));
      assert.ok(r <= Math.max(g, b) + 8, `${theme} ${band} ${hex} is no red`);
    }
  }
});

test('a month has no cleaner hours: no strip and no history read for it', async () => {
  energy = (q) =>
    q.get('period') === 'month'
      ? sunny({ from: iso(Date.parse('2026-11-01T00:00:00Z')), to: iso(Date.parse('2026-12-01T00:00:00Z')), hours: undefined, co2: { g: 52000, hours_missing: 0, source: 'd_co2' } })
      : sunny({ co2: { g: 1840, hours_missing: 0, source: 'd_co2' } });
  samples = () => ({ unit: 'gram_per_kilowatt_hour', resolution: '1h', points: [[TODAY, 100, 100, 100], [TODAY + HOUR, 300, 300, 300]] });
  const { at } = await open('/energy/electricity');
  assert.equal(card(at, 'CO₂ from electricity').all((n) => n.is('co2-hour')).length, 2, 'today has its strip');
  at.all((n) => n.localName === 'button' && n.attributes.role === 'radio' && n.textContent === 'This month')[0].click();
  requests.length = 0;
  await settle(400);
  const c = card(at, 'CO₂ from electricity');
  assert.equal(c.all((n) => n.is('stat-value'))[0].textContent, '52 kg', 'the month’s figure');
  assert.equal(c.all((n) => n.is('co2-strip')).length, 0, 'no strip');
  assert.ok(!/Cleaner hours/.test(c.textContent));
  assert.ok(!requests.some((r) => r.path.startsWith('/history/samples')), 'no history read for a month');
});

test('the cleaner hours are as wide as the card’s box whenever they are drawn, also when the first read had no intensity (a 360 px phone)', async () => {
  const node = Object.getPrototypeOf(document.createElement('div'));
  Object.defineProperty(node, 'clientWidth', { configurable: true, get: () => 360 });
  let at_ = NOW;
  try {
    energy = () => sunny({ as_of: iso(at_), co2: { g: 1840, hours_missing: 0, source: 'd_co2' } });
    const { at } = await open('/energy/electricity');
    assert.equal(card(at, 'CO₂ from electricity').all((n) => n.is('co2-strip')).length, 0, 'no intensity yet: no strip');
    // The next hour: the page reads its answer again as it is shown, and the source has the hours' intensity now.
    at_ = NOW + HOUR;
    Date.now = () => at_;
    samples = () => ({ unit: 'gram_per_kilowatt_hour', resolution: '1h', points: [100, 200, 300, 120, 220, 320, 110, 210, 310, 130].map((v, i) => [TODAY + i * HOUR, v, v, v]) });
    hide(true);
    hide(false);
    await settle(400);
    const strip = card(at, 'CO₂ from electricity').all((n) => n.is('co2-strip'))[0];
    assert.ok(strip, 'the strip, drawn on the second read');
    const svg = strip.all((n) => n.localName === 'svg')[0];
    assert.equal(svg.attributes.width, '360');
    const rects = strip.all((n) => n.localName === 'rect' && n.is('co2-hour'));
    assert.equal(rects.length, 10);
    const right = (r) => num(r, 'x') + num(r, 'width');
    assert.ok(Math.abs(num(rects[9], 'x') - (360 * 9) / 24) < 0.01, `10 hours of 24 at 360 px: ${rects[9].attributes.x}`);
    assert.ok(rects.every((r) => right(r) <= 360));
  } finally {
    delete node.clientWidth;
    Date.now = () => NOW;
  }
});

test('in a zone whose offset is not whole hours (Asia/Kolkata) the cleaner hours are the source’s own, cut to the day; the forecast’s marks sit on their hours’ bars', async () => {
  const K = 'Asia/Kolkata';
  /** Tuesday 24 November 2026, 00:00 in Kolkata; 08:00 UTC is 13:30 there. */
  const MID = Date.parse('2026-11-23T19:30:00Z');
  format.formatPrefs.value = { timeZone: K, temperature: 'celsius' };
  system.setSystem({ ...home, time_zone: K, energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  const at = (i, more) => ({ start: iso(MID + i * HOUR), measured_wh: 0, estimated_wh: 0, ...more });
  energy = () =>
    sunny({
      from: iso(MID),
      to: iso(MID + 24 * HOUR),
      co2: { g: 1840, hours_missing: 0, source: 'd_co2' },
      hours: Array.from({ length: 14 }, (_, i) => at(i, { drawn_wh: 300 + i, home_wh: 300 + i })),
      forecast: { taken: iso(MID + 6 * HOUR), devices: ['d_forecast'], hours: [6, 7, 8, 9, 10, 11, 12, 13].map((i) => ({ start: iso(MID + i * HOUR), wh: 200 + 50 * i })), wh: 4000 },
    });
  // The source's history in whole hours of UTC, from 18:00 (23:30 the day before in Kolkata, so the day's first half hour) to
  // 07:00 (12:30), each begun by 13:30: five cleaner, five middle, four dirtier.
  const FIRST = Date.parse('2026-11-23T19:00:00Z');
  const values = [100, 100, 100, 100, 100, 200, 200, 200, 200, 200, 300, 300, 300, 300];
  samples = () => ({ unit: 'gram_per_kilowatt_hour', resolution: '1h', points: values.map((v, i) => [FIRST + i * HOUR, v, v, v]) });
  const page = (await open('/energy/electricity')).at;
  const c = card(page, 'CO₂ from electricity');
  const rects = c.all((n) => n.localName === 'rect' && n.is('co2-hour'));
  assert.equal(rects.length, 14, 'each of the source’s hours');
  const x = (ms) => ((ms - MID) / (24 * HOUR)) * 600;
  assert.equal(num(rects[0], 'x'), 0, 'the first cut at midnight');
  assert.ok(Math.abs(num(rects[0], 'width') - (x(FIRST + HOUR) - 1)) < 0.01, 'half an hour wide');
  for (let i = 1; i < 14; i++) assert.ok(Math.abs(num(rects[i], 'x') - x(FIRST + i * HOUR)) < 0.01, `hour ${i} at its own time`);
  const list = c.all((n) => n.localName === 'ul' && n.is('visually-hidden'))[0].all((n) => n.localName === 'li').map((n) => n.textContent);
  const run = (a, b) => `${format.time(a)}–${format.time(b)}`;
  assert.deepEqual(list, [`Cleaner: ${run(MID, FIRST + 5 * HOUR)}`, `Middle: ${run(FIRST + 5 * HOUR, FIRST + 10 * HOUR)}`, `Dirtier: ${run(FIRST + 10 * HOUR, FIRST + 14 * HOUR)}`]);
  // Over the hour bars, each forecast hour's mark centred on its hour's bar.
  const hours = card(page, 'Energy per hour');
  const middles = bars(hours).map((r) => num(r, 'x') + num(r, 'width') / 2);
  const marks = hours.all((n) => n.localName === 'line' && n.parentNode?.is?.('is-faint'));
  assert.equal(marks.length, 8);
  marks.forEach((m, i) => assert.ok(Math.abs((num(m, 'x1') + num(m, 'x2')) / 2 - middles[6 + i]) < 0.01, `the mark of ${6 + i}:00 on its bar`));
});

test('a week’s cleaner hours name each run’s start and end, a run into the next day with both days', async () => {
  /** Monday 23 November 2026, 00:00 in London; the week runs until Tuesday 09:00. */
  const MON = Date.parse('2026-11-23T00:00:00Z');
  energy = (q) =>
    q.get('period') === 'week'
      ? sunny({ from: iso(MON), to: iso(MON + 7 * 24 * HOUR), hours: undefined, co2: { g: 4000, hours_missing: 0, source: 'd_co2' } })
      : sunny({ co2: { g: 1840, hours_missing: 0, source: 'd_co2' } });
  // From Monday 00:00 to Tuesday 01:00 the cleanest, then until 09:00 the dirtier.
  samples = (q) => (q.get('from') === iso(MON) ? { unit: 'gram_per_kilowatt_hour', resolution: '1h', points: Array.from({ length: 33 }, (_, i) => [MON + i * HOUR, i < 25 ? 100 : 300, 0, 0]) } : { unit: 'gram_per_kilowatt_hour', resolution: '1h', points: [] });
  const { at } = await open('/energy/electricity');
  at.all((n) => n.localName === 'button' && n.attributes.role === 'radio' && n.textContent === 'This week')[0].click();
  await settle(400);
  const c = card(at, 'CO₂ from electricity');
  const list = c.all((n) => n.localName === 'ul' && n.is('visually-hidden'))[0].all((n) => n.localName === 'li').map((n) => n.textContent);
  const when = (ms) => `${format.dayName(ms, 'short')} ${format.time(ms)}`;
  assert.deepEqual(list, [`Cleaner: ${when(MON)} to ${when(MON + 25 * HOUR)}`, `Dirtier: ${when(MON + 25 * HOUR)}–${format.time(MON + 33 * HOUR)}`]);
});

test('the (i) of each ratio is a 44 px target on a touch screen', async () => {
  const css = readFileSync(new URL('../src/energy/electricity.css', import.meta.url), 'utf8');
  assert.match(css, /@media \(pointer: coarse\) \{\s*\.energy-ratio-label \.icon-btn \{\s*min-inline-size: var\(--tap\);\s*min-block-size: var\(--tap\);/);
  const { at } = await open('/energy/electricity');
  const label = at.all((n) => n.is('energy-ratio-label'))[0];
  assert.ok(label.all((n) => n.localName === 'button' && n.is('icon-btn')).length === 1, 'the (i) is an icon button in the label');
});

test('the Overview’s picture: the sun, the battery charged from the grid at night, the house’s sources as the flows give them, the car for one charger', async () => {
  energy = () => sunny({ chargers: [{ device: 'd_wallbox', part: 'main', wh: 3000, returned_wh: 500 }], parts: [...sunny().parts, { device: 'd_wallbox', part: 'main', wh: 3000, estimated: false, role: 'charger' }] });
  const { at, path } = await open('/energy');
  assert.deepEqual(kinds(at), ['grid', 'sun', 'battery', 'losses', 'car', 'device', 'rest']);
  const said = hidden(at);
  for (const want of [
    'Sun: 9 kWh produced.',
    `Battery: ${format.list(['800 Wh discharged', '2.2 kWh charged', 'at 64%'])}.`,
    'Losses: 150 Wh.',
    `House: ${format.list(['9 kWh used', '4.2 kWh from the sun', '800 Wh from the battery', '3 kWh from the grid'])}.`,
    'Car: 3 kWh charged and 500 Wh returned.',
    'Grid to Battery: 1 kWh.',
    'Sun to Grid: 1.8 kWh.',
    'Sun to Battery: 1.2 kWh.',
    'House to Car: 3 kWh.',
    'Car to House: 500 Wh.',
  ])
    assert.ok(said.includes(want), `${want}\n${said.join('\n')}`);
  // The charger that is the car is no item; the sun leads to Electricity, the car to its charger.
  assert.ok(!said.some((s) => s.startsWith('Wallbox')));
  nodes(at).find((n) => n.is('tone-car')).click();
  await settle(300);
  assert.equal(path(), '/device/d_wallbox');
  const again = await open('/energy');
  nodes(again.at).find((n) => n.is('tone-sun')).click();
  await settle(300);
  assert.equal(again.path(), '/energy/electricity');
});

test('two chargers stay items under the house, and no car node', async () => {
  live.devices.value = [mains, heat, wallbox, garage];
  energy = () =>
    sunny({
      chargers: [
        { device: 'd_wallbox', part: 'main', wh: 3000 },
        { device: 'd_garage', part: 'main', wh: 2500 },
      ],
      parts: [...sunny().parts, { device: 'd_wallbox', part: 'main', wh: 3000, estimated: false, role: 'charger' }, { device: 'd_garage', part: 'main', wh: 2500, estimated: false, role: 'charger' }],
    });
  const { at } = await open('/energy');
  assert.ok(!kinds(at).includes('car'));
  const said = hidden(at);
  assert.ok(said.includes('Wallbox: 3 kWh.') && said.includes('Garage charger: 2.5 kWh.'), said.join('\n'));
});

test('a home use below zero is not known on the Overview’s house, with the line that a source is not counted yet', async () => {
  energy = () => sunny({ home: { wh: -400 }, rest: { wh: -400, reason: 'missing_source' } });
  const { at } = await open('/energy');
  const house = at.all((n) => n.is('eflow-house'))[0];
  assert.match(house.textContent, /Not known/);
  assert.ok(!/-400|−400/.test(house.textContent));
  const where = at.all((n) => n.localName === 'section' && n.is('energy-where'))[0];
  assert.match(where.textContent, /A source of energy is not counted yet\. Set it up/);
  assert.equal(where.all((n) => n.localName === 'a' && n.textContent === 'Set it up')[0].attributes.href, '/settings/energy');
});

test('nothing is split in the UI: an answer with the sun and the battery but no flows draws no line into the house; one with only the grid, from it what was drawn', async () => {
  energy = () => sunny({ flows: undefined });
  let { at } = await open('/energy');
  // The battery's losses hang off it, as always; no line runs between the grid, the sun, the battery and the house.
  assert.ok(!hidden(at).some((s) => /^(Grid|Sun|Battery) to (House|Grid|Sun|Battery): /.test(s)), hidden(at).join('\n'));
  assert.equal(at.all((n) => n.is('eflow-ring') && n.is('is-empty')).length, 1, 'an empty ring');
  // Only a grid: what was drawn is all the house's, which needs no split.
  energy = () => sunny({ flows: undefined, solar: undefined, battery: undefined, ratios: undefined });
  ({ at } = await open('/energy'));
  assert.ok(hidden(at).includes('Grid to House: 4 kWh.'), hidden(at).join('\n'));
});

test('"Where the energy went" and "What it cost" are chunks of their own, plugged into the registry the lazy way; the Overview draws them in their places', async () => {
  const slots = readFileSync(new URL('../src/energy/slots.tsx', import.meta.url), 'utf8');
  assert.doesNotMatch(slots, /from '\.\/(where|costs)'/, 'neither imported with the page');
  // Each through energy/quiet.tsx's cardPart, its place held at about its height (the flow picture's 60 % of the screen on a wall panel that starts on the page).
  assert.match(slots, /\{ id: 'where', order: 12, component: cardPart\(\(\) => import\('\.\/where'\)\.then\(\(m\) => m\.WhereCard\), \{ height: 380, wall: 0\.6, failed: 'app\.part_failed' \}\) \}/);
  assert.match(slots, /\{ id: 'costs', order: 15, component: cardPart\(\(\) => import\('\.\/costs'\)\.then\(\(m\) => m\.CostsCard\), \{ height: 300, failed: 'app\.part_failed' \}\) \}/);
  const { at } = await open('/energy');
  // The headline's aside (it stands first while the period holds today: energy-headline.test.mjs).
  const titles = at.all((n) => n.localName === 'h2').map((n) => n.textContent).filter((x) => x !== 'Today');
  assert.deepEqual(titles.slice(0, 4), ['All together', 'Where the energy went', 'What it cost', 'What costs the most']);
});

test('a card that is a chunk of its own holds its place while it loads, says so with Try again when it cannot be loaded, and is drawn once it is', async () => {
  const { cardPart } = await load('/src/energy/quiet.tsx');
  let fail = true;
  let loaded;
  const Held = cardPart(() => (fail ? Promise.reject(new Error('gone')) : new Promise((r) => (loaded = r))), { height: 300, failed: 'app.part_failed' });
  const ctx = { use: sunny(), period: 'day', query: {}, current: true, reload() {}, wall: false };
  const at = await draw(h(Held, { ctx }));
  drawn.push(at);
  await settle();
  assert.equal(at.all((n) => n.attributes.role === 'alert')[0]?.textContent, 'This could not be loaded. Try again');
  fail = false;
  at.all((n) => n.localName === 'button' && n.textContent === 'Try again')[0].click();
  await settle();
  const block = at.all((n) => n.is('energy-loading'))[0];
  assert.ok(block && String(block.attributes['aria-busy']) === 'true', 'its place held while it loads');
  assert.equal(block.style.minBlockSize, '300px', 'at about its height');
  loaded(({ ctx: c }) => h('p', null, `drawn for ${c.period}`));
  await settle();
  assert.equal(at.textContent, 'drawn for day');
  // Another drawn later has it at once.
  const again = await draw(h(Held, { ctx }));
  drawn.push(again);
  assert.equal(again.textContent, 'drawn for day');
});

test("on a wall panel that starts on the page, the flow picture's place is held at its share of the screen's height", async () => {
  const { cardPart } = await load('/src/energy/quiet.tsx');
  const Where = cardPart(() => new Promise(() => {}), { height: 380, wall: 0.6, failed: 'app.part_failed' });
  const ctx = (wall) => ({ use: sunny(), period: 'day', query: {}, current: true, reload() {}, wall });
  for (const [wall, size] of [[true, '60vh'], [false, '380px']]) {
    const at = await draw(h(Where, { ctx: ctx(wall) }));
    drawn.push(at);
    assert.equal(at.all((n) => n.is('energy-loading'))[0]?.style.minBlockSize, size, wall ? 'on the wall' : 'elsewhere');
  }
});

test('the grid’s low-carbon share of the period: under the grid node with its device’s name and the hours without one, beside the CO₂ by its kind; nothing where the answer has none, never 0%', async () => {
  const em = { id: 'd_em', name: 'Electricity Maps', module: 'online', kind: 'power_grid', parts: [part('main', ['grid_mix'])] };
  live.devices.value = [mains, heat, wallbox, intensity, em];
  const share = (low_carbon) => ({ ...sunny().grid, low_carbon });
  const co2 = { g: 1840, hours_missing: 0, source: 'd_co2' };
  energy = () => sunny({ grid: share({ share: 61.5, kind: 'fossil_free', source: 'd_em', hours_missing: 3 }), co2 });
  let { at } = await open('/energy');
  assert.ok(hidden(at).includes(`Grid: ${format.list(['4 kWh drawn', '1.8 kWh returned', '62% fossil-free · Electricity Maps · 3 hours without a share'])}.`), hidden(at).join('\n'));
  const arc = at.all((n) => n.localName === 'circle' && n.is('eflow-low-carbon'));
  assert.equal(arc.length, 1);
  const [on, all] = arc[0].attributes['stroke-dasharray'].split(' ').map(Number);
  assert.ok(Math.abs(on / all - 0.615) < 0.001, `${on} of ${all}`);
  ({ at } = await open('/energy/electricity'));
  const stats = (c) => c.all((n) => n.is('stat')).map((s) => [s.all((x) => x.is('stat-label'))[0].textContent, s.all((x) => x.is('stat-value'))[0].textContent]);
  assert.deepEqual(stats(card(at, 'CO₂ from electricity')), [['CO₂ equivalent', '1.8 kg'], ['Fossil-free share', '62%']]);
  // The renewable share, every hour with one, of a device the person does not see: no name, no hours.
  live.devices.value = [mains, heat, wallbox, intensity];
  energy = () => sunny({ grid: share({ share: 40, kind: 'renewable', source: 'd_em', hours_missing: 0 }), co2 });
  ({ at } = await open('/energy'));
  assert.ok(hidden(at).includes(`Grid: ${format.list(['4 kWh drawn', '1.8 kWh returned', '40% renewable'])}.`), hidden(at).join('\n'));
  ({ at } = await open('/energy/electricity'));
  assert.deepEqual(stats(card(at, 'CO₂ from electricity')), [['CO₂ equivalent', '1.8 kg'], ['Renewable share', '40%']]);
  // No share in the answer: nothing of it.
  energy = () => sunny({ co2 });
  ({ at } = await open('/energy'));
  assert.ok(hidden(at).includes(`Grid: ${format.list(['4 kWh drawn', '1.8 kWh returned'])}.`), hidden(at).join('\n'));
  assert.equal(at.all((n) => n.is('eflow-low-carbon')).length, 0);
  assert.ok(!nodes(at).find((n) => n.is('tone-grid')).textContent.includes('%'));
  ({ at } = await open('/energy/electricity'));
  assert.deepEqual(stats(card(at, 'CO₂ from electricity')), [['CO₂ equivalent', '1.8 kg']]);
});

test('a read again of the cleaner hours that fails keeps the strip, with when it was read', async () => {
  let at_ = NOW;
  try {
    energy = () => sunny({ as_of: iso(at_), co2: { g: 1840, hours_missing: 0, source: 'd_co2' } });
    samples = () => ({ unit: 'gram_per_kilowatt_hour', resolution: '1h', points: [100, 200, 300].map((v, i) => [TODAY + i * HOUR, v, v, v]) });
    const { at } = await open('/energy/electricity');
    const strip = () => card(at, 'CO₂ from electricity').all((n) => n.is('co2-strip'))[0];
    assert.equal(strip().all((n) => n.is('co2-hour')).length, 3);
    at_ = NOW + HOUR;
    Date.now = () => at_;
    samples = () => ({ refusedWith: 500, error: { code: 'internal', message: 'internal' } });
    hide(true);
    hide(false);
    await settle(400);
    assert.ok(strip(), 'the strip stays');
    assert.equal(strip().all((n) => n.is('co2-hour')).length, 3);
    assert.ok(strip().textContent.includes(`As of ${format.time(NOW)}: the figures could not be read again.`), strip().textContent);
    assert.ok(!card(at, 'CO₂ from electricity').textContent.includes('could not be read.'), 'not the first read’s failure line');
  } finally {
    Date.now = () => NOW;
  }
});

test('"Correct an hour" is a 44 px target on a touch screen; the chart\u2019s "Show as a table" and "Save as CSV" are everywhere', () => {
  const css = readFileSync(new URL('../src/energy/electricity.css', import.meta.url), 'utf8');
  assert.match(css, /@media \(pointer: coarse\) \{[^@]*\.btn\.energy-fix-open \{\s*min-block-size: var\(--tap\);/);
  const chart = readFileSync(new URL('../src/pages/chart.css', import.meta.url), 'utf8');
  assert.match(chart, /\.chart-actions \.btn \{\s*min-block-size: var\(--tap\);/);
  assert.match(readFileSync(new URL('../src/energy/Electricity.tsx', import.meta.url), 'utf8'), /class="energy-fix-open"/);
});
