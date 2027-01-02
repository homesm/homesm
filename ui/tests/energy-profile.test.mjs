// The day's power profile and the morning's solar forecast (docs/development/
// ui.md, "Energy"): `GET /energy/profile?day=` drawn by the day's own
// slots (300 on the day the clocks go back), areas above and below zero by
// each stream's sign, the readout naming the grid and the battery by which way
// they go, the estimated share as a band from zero, today cut at `as_of`, the
// table by the hour from the day's own hours; the forecast as a faint line
// over the profile from its hours, a faint mark over each hour bar, the line
// "Forecast this morning: 14.2 kWh, so far 9.8 kWh", and when it is missing a
// line saying why, for each reason.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Route, Router, Switch } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, hide, load, refused, requests, settle } from './harness.mjs';

globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
document.documentElement.classList ??= { add() {}, remove() {} };

const Z = 'Europe/London';
const HOUR = 3600e3;
const SLOT = 300e3;
const LEFT = 44;
const RIGHT = 600 - 8;
/** Tuesday 24 November 2026, 09:00 in London, and its midnight. */
const NOW = Date.parse('2026-11-24T09:00:00Z');
const TODAY = Date.parse('2026-11-24T00:00:00Z');
const realNow = Date.now;
let now = NOW;
const iso = (ms) => new Date(ms).toISOString();

let live, system, format, EnergyPage;
const part = (id, caps, more) => ({ id, capabilities: caps.map((capability) => ({ capability })), ...more });
const mains = { id: 'd_mains', name: 'Mains meter', module: 'shelly', kind: 'energy_meter', parts: [part('main', ['energy_meter', 'power_measurement'], { energy: { role: 'grid' } })] };
const home = { name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'] };

/** The day's answer of `GET /energy`, with the sun: what a test says of it. */
const day = (from, more) => ({
  from: iso(from),
  to: iso(from + 24 * HOUR),
  as_of: iso(Math.min(now, from + 24 * HOUR)),
  currency: 'EUR',
  price: 'fixed',
  measured_wh: 6000,
  estimated_wh: 0,
  energy_cost: 1,
  cost: 1,
  grid: { drawn_wh: 4000, returned_wh: 500, cost: 1, parts: [{ device: 'd_mains', part: 'main' }], netted: false },
  home: { wh: 6000 },
  solar: { produced_wh: 9800, parts: [{ device: 'd_inverter', part: 'main' }] },
  days: [{ start: iso(from), measured_wh: 6000, estimated_wh: 0 }],
  hours: Array.from({ length: 9 }, (_, i) => ({ start: iso(from + i * HOUR), measured_wh: 600, estimated_wh: 0, drawn_wh: 1500 + i, returned_wh: i === 8 ? 200 : 0, produced_wh: i * 100, home_wh: 600 })),
  parts: [],
  unmetered: [],
  ...more,
});
/** A stream of `n` slots, each `f(i)`. */
const stream = (n, f) => Array.from({ length: n }, (_, i) => f(i));
/** Today's profile until 09:00 (slot 108), with what a test says of it. */
const profile = (more) => ({
  day: '2026-11-24',
  start: iso(TODAY),
  end: iso(TODAY + 24 * HOUR),
  slot_minutes: 5,
  slots: 288,
  as_of: iso(NOW),
  streams: {
    grid: stream(288, (i) => (i >= 108 ? null : i < 12 ? 1000 : i < 24 ? -500 : 200)),
    solar: stream(288, (i) => (i >= 108 ? null : i >= 84 ? 3000 : 0)),
    battery: stream(288, (i) => (i >= 108 ? null : i >= 12 && i < 24 ? -800 : 0)),
    home: stream(288, (i) => (i >= 108 ? null : 600)),
    estimated: stream(288, (i) => (i >= 108 ? null : 120)),
  },
  ...more,
});
/** The morning's forecast: 400 Wh at 06:00, 900 at 07:00, 1,500 at 08:00 and on. */
const forecast = {
  taken: iso(TODAY + 6 * HOUR),
  devices: ['d_forecast'],
  hours: Array.from({ length: 12 }, (_, i) => ({ start: iso(TODAY + (6 + i) * HOUR), wh: [400, 900][i] ?? 1500 })),
  wh: 14200,
};

let energy = () => day(TODAY, { forecast });
let powers = () => profile();
function core() {
  answers((method, path) => {
    if (path.startsWith('/energy/profile')) return powers(new URL(`http://x${path}`).searchParams);
    if (path.startsWith('/energy')) return energy(new URL(`http://x${path}`).searchParams);
    if (path === '/devices') return live.devices.value;
    if (path === '/places') return [];
    return {};
  });
}

const drawn = [];
async function open(path) {
  const loc = memoryLocation({ path, record: true });
  const at = await draw(h(Router, { hook: loc.hook }, h(Switch, null, h(Route, { path: '/energy', component: EnergyPage }), h(Route, { path: '/energy/:tab', component: EnergyPage }))));
  drawn.push(at);
  await settle(400);
  return at;
}
const card = (at, title) => at.all((n) => n.localName === 'section' && n.all((x) => x.localName === 'h2' && x.textContent === title).length)[0];
const prof = (at) => card(at, 'Power through the day');
/** Each shape's points of a path, as [x, y], one list per shape (each M). */
const shapes = (d) =>
  d
    .split('M')
    .filter(Boolean)
    .map((part) => [...`M${part}`.matchAll(/[ML](-?[\d.]+) (-?[\d.]+)/g)].map((m) => [Number(m[1]), Number(m[2])]));
const areaOf = (c, tone) => c.all((n) => n.localName === 'path' && n.is('chart-area') && n.is(`tone-${tone}`))[0];
const overOf = (c, look) => c.all((n) => n.is('chart-over') && n.is(`is-${look}`))[0];
const zeroY = (c) => Number(c.all((n) => n.is('chart-zero'))[0].attributes.y1);
const readout = (c) => c.all((n) => n.is('chart-readout'))[0].textContent;

before(async () => {
  Date.now = () => now;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  ({ EnergyPage } = await load('/src/pages/Energy.tsx'));
  await load('/src/energy/Electricity.tsx');
});
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  Date.now = realNow;
  await done();
});
beforeEach(() => {
  now = NOW;
  system.setSystem({ ...home, energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  format.formatPrefs.value = { timeZone: Z, temperature: 'celsius' };
  format.unitTable.value = {
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
    watt: { symbol: 'W', quantity: 'power', factor: 1, offset: 0 },
    kilowatt: { symbol: 'kW', quantity: 'power', factor: 1000, offset: 0 },
  };
  live.devices.value = [mains];
  energy = () => day(TODAY, { forecast });
  powers = () => profile();
  requests.length = 0;
  core();
});

test('the day asks for its forecast and its profile; the profile’s areas stand above and below zero by each stream’s sign, the estimated share a band from zero', async () => {
  const at = await open('/energy/electricity');
  assert.ok(requests.some((r) => r.path === '/energy?period=day&include=forecast'));
  assert.ok(requests.some((r) => r.path === '/energy/profile?day=2026-11-24'), requests.map((r) => r.path).join(' '));
  const c = prof(at);
  assert.ok(c, 'the profile card');
  const zero = zeroY(c);
  // The grid: drawn from 00:00 to 01:00 above zero, returned from 01:00 to 02:00 below it, drawn again after: three shapes.
  const grid = shapes(areaOf(c, 'grid').attributes.d);
  assert.equal(grid.length, 3);
  assert.ok(grid[0].every(([, y]) => y <= zero + 0.05), 'drawn above');
  assert.ok(grid[1].every(([, y]) => y >= zero - 0.05), 'returned below');
  // The battery charging from 01:00 to 02:00, below the grid's returned power.
  const battery = shapes(areaOf(c, 'battery').attributes.d);
  assert.equal(battery.length, 1);
  assert.ok(Math.min(...battery[0].map(([, y]) => y)) >= Math.max(...grid[1].map(([, y]) => y)) - 0.05, 'stacked under the grid');
  // The sun from 07:00, above zero.
  const sun = shapes(areaOf(c, 'sun').attributes.d)[0];
  assert.ok(Math.abs(Math.min(...sun.map(([x]) => x)) - (LEFT + ((RIGHT - LEFT) * 7) / 24)) < 0.1);
  // The home's use a dashed line, the estimated share a hatched band whose foot is the zero line.
  assert.ok(overOf(c, 'dashed').is('tone-home'));
  const band = overOf(c, 'band');
  assert.ok(band.is('is-hatched') && /^url\(#/.test(band.attributes.fill));
  assert.ok(shapes(band.attributes.d)[0].some(([, y]) => Math.abs(y - zero) < 0.05), 'from zero');
  // The legend names each, the lines too.
  const legend = c.all((n) => n.is('chart-legend'))[0].all((n) => n.localName === 'li').map((n) => n.textContent);
  assert.deepEqual(legend, ['Grid', 'Sun', 'Battery', 'Estimated', 'The home’s use', 'Forecast']);
});

test('the readout names each series by its value at the cursor, the grid and the battery by which way they go', async () => {
  powers = () => profile({ as_of: iso(TODAY + 24 * HOUR), streams: { ...profile().streams, grid: stream(288, (i) => (i < 12 ? 1000 : -500)), battery: stream(288, () => -800) } });
  const at = await open('/energy/electricity');
  const c = prof(at);
  const svg = c.all((n) => n.localName === 'svg' && n.attributes.role === 'img')[0];
  // The first press reads the last slot, the next one back.
  svg.fire('keydown', { key: 'ArrowLeft' });
  await settle();
  svg.fire('keydown', { key: 'ArrowLeft' });
  await settle();
  const said = readout(c);
  assert.ok(said.startsWith(format.dateTime(TODAY + 286 * SLOT)), said);
  assert.ok(said.includes('Grid 500 W returned') && said.includes('Battery 800 W charging'), said);
});

test('the profile is drawn by its slots: 300 on the day the clocks go back, each slot a 300th of the day’s width', async () => {
  // Sunday 25 October 2026 in London has 25 hours.
  const SUNDAY = Date.parse('2026-10-24T23:00:00Z');
  now = Date.parse('2026-10-26T00:30:00Z');
  energy = () => day(SUNDAY, { to: iso(SUNDAY + 25 * HOUR), as_of: iso(SUNDAY + 25 * HOUR), forecast: { missing: 'not_taken' } });
  powers = (q) => ({
    day: q.get('day'),
    start: iso(SUNDAY),
    end: iso(SUNDAY + 25 * HOUR),
    slot_minutes: 5,
    slots: 300,
    as_of: iso(SUNDAY + 25 * HOUR),
    streams: { solar: stream(300, (i) => (i === 299 ? 1000 : null)), home: stream(300, () => 500) },
  });
  // Yesterday, by ‹.
  const at = await open('/energy/electricity');
  at.all((n) => n.localName === 'button' && n.attributes['aria-label'] === 'Previous period')[0].click();
  await settle(400);
  assert.ok(requests.some((r) => r.path === '/energy/profile?day=2026-10-25'), requests.map((r) => r.path).join(' '));
  const sun = shapes(areaOf(prof(at), 'sun').attributes.d)[0];
  const xs = sun.map(([x]) => x);
  assert.ok(Math.abs(Math.max(...xs) - RIGHT) < 0.1, 'the last slot ends at the day’s end');
  assert.ok(Math.abs(Math.max(...xs) - Math.min(...xs) - (RIGHT - LEFT) / 300) < 0.1, `a 300th of the width: ${Math.max(...xs) - Math.min(...xs)}`);
  assert.match(at.textContent, /No forecast was taken that morning\./);
});

test('today is cut at as_of: nothing is drawn after it, though a stream had more', async () => {
  powers = () => profile({ streams: { solar: stream(288, () => 2000), home: stream(288, () => 700) } });
  const at = await open('/energy/electricity');
  const c = prof(at);
  const cut = LEFT + ((RIGHT - LEFT) * 9) / 24;
  for (const d of [areaOf(c, 'sun').attributes.d, overOf(c, 'dashed').attributes.d]) {
    const xs = shapes(d).flat().map(([x]) => x);
    assert.ok(Math.abs(Math.max(...xs) - cut) < 0.1, `cut at 09:00: ${Math.max(...xs)} for ${cut}`);
  }
});

test('the forecast: a faint line over the profile from its hours, a faint mark over each hour bar, and the line against what the sun gave so far', async () => {
  const at = await open('/energy/electricity');
  assert.match(at.textContent, /Forecast this morning: 14\.2 kWh, so far 9\.8 kWh\./);
  // Over the profile, flat over each hour at its energy as its mean power: 400 W from 06:00, 900 W from 07:00.
  const c = prof(at);
  const line = shapes(overOf(c, 'faint').attributes.d)[0];
  assert.ok(overOf(c, 'faint').is('tone-sun'));
  const xAt = (hr) => LEFT + ((RIGHT - LEFT) * hr) / 24;
  const y6 = line.find(([x]) => Math.abs(x - xAt(6)) < 0.1)[1];
  const y7 = line.filter(([x]) => Math.abs(x - xAt(7)) < 0.1).map(([, y]) => y);
  assert.ok(y7.length === 2 && y7.includes(y6), 'joined at 07:00 from the 06:00 hour to the next');
  assert.ok(Math.min(...y7) < y6, 'more expected at 07:00');
  // Over the hour bars, a faint mark each hour it covered that has a bar: 06:00, 07:00 and 08:00.
  const bars = card(at, 'Energy per hour');
  const marks = bars.all((n) => n.localName === 'line' && n.parentNode?.is?.('is-faint'));
  assert.ok(marks.length >= 3, `${marks.length} marks`);
  // The first press reads the last slot with a value, 08:55, itself; the readout names the forecast at 07:30.
  const svg = c.all((n) => n.localName === 'svg' && n.attributes.role === 'img')[0];
  svg.fire('keydown', { key: 'ArrowLeft' });
  await settle();
  assert.ok(readout(c).startsWith(format.dateTime(TODAY + 107 * SLOT)), readout(c));
  for (let i = 0; i < 107 - 90; i++) {
    svg.fire('keydown', { key: 'ArrowLeft' });
    await settle(5);
  }
  await settle();
  assert.match(readout(c), /Forecast 900 W/);
});

test('a day with the forecast missing says why: no forecast device, none taken this morning, not taken yet', async () => {
  for (const [missing, text] of [
    ['no_device', 'No solar forecast in this home.'],
    ['not_taken', 'No forecast was taken this morning.'],
    ['not_yet', `This morning’s forecast is taken from ${format.time(TODAY + 6 * HOUR)}, once the forecast has today’s figures.`],
  ]) {
    energy = () => day(TODAY, { forecast: { missing } });
    const at = await open('/energy/electricity');
    assert.ok(at.textContent.includes(text), `${missing}: ${text}`);
    assert.equal(overOf(prof(at), 'faint'), undefined, 'no forecast line');
  }
  // A home with no sun and no forecast of its own says nothing of one.
  energy = () => day(TODAY, { solar: undefined, forecast: { missing: 'no_device' } });
  const at = await open('/energy/electricity');
  assert.ok(!at.textContent.includes('No solar forecast'));
});

test('"Show as a table" gives the day by the hour from its own hours, each ended hour’s energy as its mean power, the running hour not yet', async () => {
  // 09:30: the hours from 00:00 to 09:00, 09:00 running.
  now = NOW + 30 * 60e3;
  energy = () => day(TODAY, { forecast, hours: Array.from({ length: 10 }, (_, i) => ({ start: iso(TODAY + i * HOUR), measured_wh: 600, estimated_wh: 0, drawn_wh: 1500 + i, returned_wh: i === 8 ? 200 : 0, produced_wh: i * 100, home_wh: 600 })) });
  const at = await open('/energy/electricity');
  const c = prof(at);
  c.all((n) => n.localName === 'button' && n.is('chart-table-toggle'))[0].click();
  await settle();
  const table = c.all((n) => n.localName === 'table')[0];
  assert.deepEqual(table.all((n) => n.localName === 'th' && n.attributes.scope === 'col').map((n) => n.textContent), ['When', 'Drawn from the grid', 'Returned to the grid', 'Produced by the sun', 'The home’s use', 'Forecast']);
  const rows = table.all((n) => n.localName === 'tr').slice(1).map((tr) => tr.all((n) => n.localName === 'td').map((n) => n.textContent));
  assert.equal(rows.length, 9, 'the hours from 00:00 that ended by 09:30; 09:00 runs');
  assert.deepEqual(rows[0], ['1.5 kW', '0 W', '0 W', '600 W', '–']);
  assert.deepEqual(rows[7], ['1.51 kW', '0 W', '700 W', '600 W', '900 W']);
  assert.deepEqual(rows[8], ['1.51 kW', '200 W', '800 W', '600 W', '1.5 kW']);
});

test('a home with no solar part but a forecast device of its own says why there is no forecast; with no device, nothing', async () => {
  for (const [missing, text] of [
    ['not_taken', 'No forecast was taken this morning.'],
    ['not_yet', `This morning’s forecast is taken from ${format.time(TODAY + 6 * HOUR)}, once the forecast has today’s figures.`],
  ]) {
    energy = () => day(TODAY, { solar: undefined, forecast: { missing } });
    const at = await open('/energy/electricity');
    assert.ok(at.textContent.includes(text), `${missing}: ${text}`);
  }
  energy = () => day(TODAY, { solar: undefined, forecast: { missing: 'no_device' } });
  const at = await open('/energy/electricity');
  assert.ok(!/forecast/i.test(card(at, 'Energy per hour').all((n) => n.localName === 'p').map((n) => n.textContent).join(' ')), 'no line');
});

test('the arrow keys start from the last period with a value in any series, a line’s too: a profile of the home’s use alone', async () => {
  powers = () => profile({ streams: { home: stream(288, (i) => (i >= 108 ? null : 600)) } });
  const at = await open('/energy/electricity');
  const c = prof(at);
  assert.equal(c.all((n) => n.is('chart-area')).length, 0, 'no area, a line only');
  const svg = c.all((n) => n.localName === 'svg' && n.attributes.role === 'img')[0];
  svg.fire('keydown', { key: 'ArrowLeft' });
  await settle();
  // The first press reads 08:55, the last slot of the home's use, itself; the forecast, which runs on, is no value yet.
  assert.ok(readout(c).startsWith(format.dateTime(TODAY + 107 * SLOT)), readout(c));
  assert.match(readout(c), /The home’s use 600 W/);
});

test('today’s profile is read again every 5 minutes while it is shown and the page is visible, at once when shown again after them, one read at a time; a day before is not', async () => {
  const real = { set: globalThis.setTimeout, clear: globalThis.clearTimeout };
  const held = [];
  globalThis.setTimeout = (f, ms, ...rest) => {
    if (!(ms > 5_000)) return real.set(f, ms, ...rest);
    const timer = { f, ms, gone: false };
    held.push(timer);
    return timer;
  };
  globalThis.clearTimeout = (x) => (x && typeof x === 'object' && 'gone' in x ? void (x.gone = true) : real.clear(x));
  /** Runs the timers of 5 minutes set: how many there were. */
  const fiveMinutes = () => {
    const due = held.filter((x) => !x.gone && x.ms === 5 * 60e3);
    for (const x of due) {
      x.gone = true;
      x.f();
    }
    return due.length;
  };
  const reads = () => requests.filter((r) => r.path.startsWith('/energy/profile')).length;
  try {
    const at = await open('/energy/electricity');
    assert.equal(reads(), 1);
    now += 5 * 60e3;
    assert.equal(fiveMinutes(), 1, 'a timer of 5 minutes');
    await settle(300);
    assert.equal(reads(), 2, 'read again after 5 minutes');
    // Hidden, not read; shown again after the 5 minutes, at once.
    hide(true);
    now += 5 * 60e3;
    fiveMinutes();
    await settle(300);
    assert.equal(reads(), 2, 'not while hidden');
    hide(false);
    await settle(300);
    assert.equal(reads(), 3, 'when shown again');
    // While a read is on its way, no other: no timer, and shown again it waits.
    let answer;
    powers = () => new Promise((r) => (answer = r));
    now += 5 * 60e3;
    assert.equal(fiveMinutes(), 1);
    await settle(100);
    assert.equal(reads(), 4);
    now += 20e3;
    hide(true);
    hide(false);
    assert.equal(fiveMinutes(), 0, 'no timer while one is on its way');
    await settle(100);
    assert.equal(reads(), 4, 'one at a time');
    // A read with no answer for 30 s has ended: shown again, the next is sent, and the late answer of the old one is dropped.
    const late = answer;
    now += 20e3;
    hide(true);
    hide(false);
    await settle(100);
    assert.equal(reads(), 5, 'not held for ever by a read that never answers');
    late({ ...profile(), streams: {} });
    await settle(100);
    answer(profile());
    await settle(300);
    assert.ok(prof(at).all((n) => n.is('chart-area')).length > 0, 'drawn when it came, the late answer dropped');
    // A day before is read once.
    powers = () => profile();
    energy = () => day(TODAY - 24 * HOUR, { forecast: { missing: 'not_taken' } });
    at.all((n) => n.localName === 'button' && n.attributes['aria-label'] === 'Previous period')[0].click();
    await settle(400);
    const before = reads();
    assert.ok(requests.some((r) => r.path === '/energy/profile?day=2026-11-23'));
    now += 5 * 60e3;
    assert.equal(fiveMinutes(), 0, 'no timer for a day before');
    hide(true);
    hide(false);
    await settle(300);
    assert.equal(reads(), before);
  } finally {
    globalThis.setTimeout = real.set;
    globalThis.clearTimeout = real.clear;
  }
});

test("a read again of today's profile that fails keeps the profile shown, with when it was read and Try again", async () => {
  const at = await open('/energy/electricity');
  const read = now;
  assert.ok(prof(at).all((n) => n.is('chart-area')).length > 0);
  powers = () => refused(500, 'internal');
  now += 5 * 60e3;
  hide(true);
  hide(false);
  await settle(300);
  assert.ok(prof(at).all((n) => n.is('chart-area')).length > 0, 'the profile stays');
  assert.ok(prof(at).textContent.includes(`As of ${format.time(read)}: the figures could not be read again.`), prof(at).textContent);
  powers = () => profile();
  prof(at).all((n) => n.localName === 'button' && n.textContent === 'Try again')[0].click();
  await settle(300);
  assert.ok(!prof(at).textContent.includes('As of'), prof(at).textContent);
});
