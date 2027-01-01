// The Energy page's billing cycle, year by month and comparison
// (docs/development/ui.md, "Energy"): Bill for a home with tariffs, named by
// the dates of its answer, a billing day of the 31st through February, ‹ and
// › by cycles back to the one holding now (also after a cycle began while an
// earlier one was shown), kept in the Tab order while a cycle is read; Year
// asked by month and drawn a
// bar a month, the running one inside the chart; the period compared with the
// one before or a year before, its difference in words under each of the
// totals as the figures are shown, the cut said while the period runs, how
// many days each has when a whole period compared is longer or shorter (a
// chosen period's hours), the hours no tariff priced in place of the
// difference of costs, nothing for a figure the compared answer lacks and a
// figure, never a percentage, for a zero; Electricity's faint mark of the
// period compared over each bar by place (an hour by its clock time, a day by
// its date, day 1 over day 1), none without a partner, a series the compared
// answer lacks left out; the choice kept for the
// person on this device, and a storage that fails passed over. The core is
// played by the test, as T1's contract gives its answers.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Route, Router, Switch } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, load, requests, settle } from './harness.mjs';

globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};

const Z = 'Europe/London';
const HOUR = 3600e3;
const DAY = 24 * HOUR;
const LEFT = 44;
const RIGHT = 600 - 8;
/** Tuesday 24 November 2026, 08:00 in London. */
const TUESDAY_8 = Date.parse('2026-11-24T08:00:00Z');
/** Monday 23 November's midnight in London, the week's start, and Tuesday's. */
const MONDAY = Date.parse('2026-11-23T00:00:00Z');
const TODAY = MONDAY + DAY;
const realNow = Date.now;
let now = TUESDAY_8;
const realStorage = globalThis.localStorage;

let live, system, format, panelState, periods, EnergyPage;
const part = (id, caps) => ({ id, capabilities: caps.map((capability) => ({ capability })) });
const plug = { id: 'd_plug', name: 'Fridge plug', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter'])] };
const admin = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
const member = { person: { id: 'u_bo', name: 'Bo' }, rights: { home: 'control' } };
const home = { name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'] };
const iso = (ms) => new Date(ms).toISOString();

/** An answer of `GET /energy` for a period, with what a test says of it. */
const answer = (from, to, more) => ({
  from: iso(from),
  to: iso(to),
  currency: 'EUR',
  price: 'fixed',
  measured_wh: 4000,
  estimated_wh: 0,
  energy_cost: 1.2,
  cost: 1.2,
  days: [{ start: iso(from), measured_wh: 4000, estimated_wh: 0, cost: 1.2 }],
  parts: [{ device: 'd_plug', part: 'main', wh: 4000, cost: 1.2, estimated: false }],
  unmetered: [],
  ...more,
});
const today = answer(TODAY, TODAY + DAY, { hours: Array.from({ length: 9 }, (_, i) => ({ start: iso(TODAY + i * HOUR), measured_wh: 400, estimated_wh: 0 })) });

/** The core: `/energy` as `over` answers it (by its query), the devices; anything else empty. */
function core(over) {
  answers((method, path) => {
    if (/^\/energy(\?|$)/.test(path)) return over(new URL(`http://x${path}`).searchParams);
    if (path === '/devices') return live.devices.value;
    if (path === '/places') return [];
    return {};
  });
}
const energyAsks = () => requests.filter((r) => /^\/energy(\?|$)/.test(r.path)).map((r) => r.path);
const atOf = (p) => Date.parse(new URL(`http://x${p}`).searchParams.get('at'));

const drawn = [];
async function open(path) {
  const loc = memoryLocation({ path, record: true });
  const at = await draw(h(Router, { hook: loc.hook }, h(Switch, null, h(Route, { path: '/energy', component: EnergyPage }), h(Route, { path: '/energy/:tab', component: EnergyPage }))));
  drawn.push(at);
  await settle(400);
  return at;
}
const button = (at, text) => at.all((n) => n.localName === 'button' && (n.textContent === text || n.attributes['aria-label'] === text))[0];
/** The periods offered. */
const radios = (at) =>
  at
    .all((n) => n.attributes.role === 'radiogroup' && n.attributes['aria-label'] === 'Period')[0]
    .all((n) => n.attributes.role === 'radio')
    .map((n) => n.textContent);
const compareSelect = (at) => at.all((n) => n.localName === 'select')[0];
async function compareWith(at, value) {
  compareSelect(at).fire('change', { target: { value } });
  await settle(400);
}
/** Spaces as a person reads them: Intl's thin and narrow ones as plain spaces. */
const flat = (s) => s.replace(/[\s  ]+/g, ' ').trim();
const line = (at) => flat(at.all((n) => n.is('energy-period-line'))[0]?.textContent ?? '');
const totals = (at) => flat(at.all((n) => n.is('card') && n.textContent.startsWith('All together'))[0]?.textContent ?? '');
const bars = (at) => at.all((n) => n.localName === 'rect' && n.is('chart-bar'));
const num = (n, a) => Number(n.attributes[a]);

before(async () => {
  Date.now = () => now;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  panelState = await load('/src/state/panel.ts');
  periods = await load('/src/energy/periods.ts');
  ({ EnergyPage } = await load('/src/pages/Energy.tsx'));
  await load('/src/energy/Electricity.tsx');
  await load('/src/energy/compare.tsx');
});
afterEach(() => {
  drawn.splice(0).forEach((at) => render(null, at));
  globalThis.localStorage = realStorage;
});
after(async () => {
  Date.now = realNow;
  await done();
});
beforeEach(() => {
  now = TUESDAY_8;
  system.setSystem({ ...home, energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  system.session.value = admin;
  format.unitTable.value = {
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
  };
  live.devices.value = [plug];
  panelState.panel.value = null;
  requests.length = 0;
});

test('Bill, for a home with tariffs: a billing day of the 31st named through February, ‹ and › by cycles back to the one holding now', async () => {
  // Tuesday 10 March 2026, 08:00: the cycle from 28 February (February's last day) to 30 March.
  now = Date.parse('2026-03-10T08:00:00Z');
  /** Cycles from the 31st, each from its local midnight to the next one's (summer time from 29 March). */
  const cycles = [
    ['2025-12-31T00:00:00Z', '2026-01-31T00:00:00Z'],
    ['2026-01-31T00:00:00Z', '2026-02-28T00:00:00Z'],
    ['2026-02-28T00:00:00Z', '2026-03-30T23:00:00Z'],
  ].map(([a, b]) => [Date.parse(a), Date.parse(b)]);
  core((q) => {
    if (q.get('period') !== 'billing') return today;
    const t = q.has('at') ? Date.parse(q.get('at')) : now;
    const [from, to] = cycles.find(([a, b]) => a <= t && t < b);
    return answer(from, to);
  });
  system.setSystem(home);
  let at = await open('/energy');
  assert.ok(!radios(at).includes('Bill'), 'no tariffs: no billing cycle');
  system.setSystem({ ...home, energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  at = await open('/energy');
  assert.deepEqual(radios(at), ['Today', 'This week', 'This month', 'This year', 'Bill', 'Chosen period']);
  button(at, 'Bill').click();
  await settle(300);
  assert.equal(energyAsks().at(-1), '/energy?period=billing');
  assert.equal(line(at), 'Feb 28 – Mar 30', 'the cycle holding now, named by its first and last days');
  assert.equal(button(at, 'Next period'), undefined, '› not past the one holding now');
  const steps = [
    ['Previous period', 1, 'Jan 31 – Feb 27'],
    ['Previous period', 0, 'Dec 31, 2025 – Jan 30, 2026'],
    ['Next period', 1, 'Jan 31 – Feb 27'],
  ];
  for (const [arrow, cycle, words] of steps) {
    button(at, arrow).click();
    await settle(300);
    const asked = energyAsks().at(-1);
    assert.match(asked, /^\/energy\?period=billing&at=/, asked);
    assert.ok(atOf(asked) >= cycles[cycle][0] && atOf(asked) < cycles[cycle][1], `${words}: ${asked}`);
    assert.equal(line(at), words);
    assert.equal(String(at.all((n) => n.attributes.role === 'radio' && n.textContent === 'Bill')[0].attributes['aria-checked']), 'true', 'Bill names an earlier cycle too');
  }
  button(at, 'Next period').click();
  await settle(300);
  assert.equal(energyAsks().at(-1), '/energy?period=billing', 'back at the cycle holding now');
  assert.equal(line(at), 'Feb 28 – Mar 30');
  assert.equal(button(at, 'Next period'), undefined);
  // A leap year's February ends on the 29th: the cycle from 31 January is named to the 28th, the next from the 29th.
  assert.equal(flat(periods.billingLine('2028-01-31T00:00:00Z', '2028-02-29T00:00:00Z', Date.parse('2028-03-10T08:00:00Z'), Z)), 'Jan 31 – Feb 28');
  assert.equal(flat(periods.billingLine('2028-02-29T00:00:00Z', '2028-03-30T23:00:00Z', Date.parse('2028-03-10T08:00:00Z'), Z)), 'Feb 29 – Mar 30');
});

/** Cycles from the 31st, each from its local midnight to the next one's (summer time from 29 March), from 31 December 2025. */
const CYCLES = [
  ['2025-12-31T00:00:00Z', '2026-01-31T00:00:00Z'],
  ['2026-01-31T00:00:00Z', '2026-02-28T00:00:00Z'],
  ['2026-02-28T00:00:00Z', '2026-03-30T23:00:00Z'],
  ['2026-03-30T23:00:00Z', '2026-04-29T23:00:00Z'],
].map(([a, b]) => [Date.parse(a), Date.parse(b)]);
/** The core's billing cycle holding `at`, else now; `wait`, a promise it waits on first, when set. */
function billing(wait = () => null) {
  core(async (q) => {
    if (q.get('period') !== 'billing') return today;
    await wait();
    const t = q.has('at') ? Date.parse(q.get('at')) : now;
    const [from, to] = CYCLES.find(([a, b]) => a <= t && t < b);
    return answer(from, to);
  });
}

test('Bill: ‹ and › stay in the Tab order while the cycle is read, marked aria-disabled, a press then passed over and the focus kept', async () => {
  now = Date.parse('2026-03-10T08:00:00Z');
  let hold = null;
  billing(() => hold);
  const at = await open('/energy');
  button(at, 'Bill').click();
  await settle(300);
  let release;
  hold = new Promise((r) => (release = r));
  const back = button(at, 'Previous period');
  back.focus();
  back.click();
  await settle(100);
  const asked = energyAsks().length;
  assert.equal(button(at, 'Previous period'), back, 'the same button, still in the page');
  assert.equal(back.attributes.disabled, undefined, 'not disabled: it keeps the focus');
  assert.equal(back.attributes['aria-disabled'], 'true');
  assert.equal(document.activeElement, back);
  back.click();
  await settle(100);
  assert.equal(energyAsks().length, asked, 'a press while it reads is passed over');
  hold = null;
  release();
  await settle(300);
  assert.equal(line(at), 'Jan 31 – Feb 27');
  assert.equal(back.attributes['aria-disabled'], undefined, 'read: pressed again as any button');
  // › too, while the cycle after is read.
  back.click();
  await settle(300);
  hold = new Promise((r) => (release = r));
  const next = button(at, 'Next period');
  next.focus();
  next.click();
  await settle(100);
  assert.equal(button(at, 'Next period'), next);
  assert.equal(next.attributes.disabled, undefined);
  assert.equal(next.attributes['aria-disabled'], 'true');
  assert.equal(document.activeElement, next);
  hold = null;
  release();
  await settle(300);
  assert.equal(line(at), 'Jan 31 – Feb 27');
});

test('Bill: › after the next cycle began while an earlier one is shown steps to each cycle in turn, then back to the one holding now', async () => {
  now = Date.parse('2026-03-10T08:00:00Z');
  billing();
  const at = await open('/energy');
  button(at, 'Bill').click();
  await settle(300);
  button(at, 'Previous period').click();
  await settle(300);
  assert.equal(line(at), 'Jan 31 – Feb 27');
  // Thursday 2 April: the cycle from 31 March has begun.
  now = Date.parse('2026-04-02T08:00:00Z');
  button(at, 'Next period').click();
  await settle(300);
  assert.equal(line(at), 'Feb 28 – Mar 30', 'the cycle after the one shown, not the one holding now');
  assert.ok(atOf(energyAsks().at(-1)) >= CYCLES[2][0] && atOf(energyAsks().at(-1)) < CYCLES[2][1], energyAsks().at(-1));
  button(at, 'Next period').click();
  await settle(400);
  assert.equal(line(at), 'Mar 31 – Apr 29');
  assert.equal(energyAsks().at(-1), '/energy?period=billing', 'the cycle holding now, asked as such');
  assert.equal(button(at, 'Next period'), undefined, '› not past the one holding now');
});

test('Year asks by month and draws a bar a month over its own period, the running month inside the chart', async () => {
  const YEAR = Date.parse('2026-01-01T00:00:00Z');
  const NEXT = Date.parse('2027-01-01T00:00:00Z');
  // Each month's local midnight on its 1st: summer time from 29 March to 25 October.
  const starts = Array.from({ length: 12 }, (_, m) => Date.UTC(2026, m, 1) - (m >= 3 && m <= 9 ? 2 : 1) * HOUR);
  const months = starts.slice(0, 11).map((s, m) => ({ start: iso(s), end: iso(starts[m + 1] ?? NEXT), measured_wh: 100_000 + m * 1000, estimated_wh: 0, cost: 30 }));
  core((q) => (q.get('period') === 'year' ? answer(YEAR, NEXT, { days: [], months, measured_wh: 1_155_000 }) : today));
  const at = await open('/energy/electricity');
  button(at, 'This year').click();
  await settle(400);
  assert.equal(energyAsks().at(-1), '/energy?period=year&group=month');
  assert.match(at.textContent, /Energy per month/);
  const rects = bars(at);
  assert.equal(rects.length, 11, 'January to November, the month running');
  for (const r of rects) assert.ok(num(r, 'x') >= LEFT && num(r, 'x') + num(r, 'width') <= RIGHT && num(r, 'height') > 0, 'inside the plot, whole');
  // November's bar over its own month, from its 1st to 1 December.
  const x = (t) => LEFT + ((t - YEAR) / (NEXT - YEAR)) * (RIGHT - LEFT);
  const nov = rects.at(-1);
  assert.ok(Math.abs(num(nov, 'x') + num(nov, 'width') / 2 - (x(starts[10]) + x(starts[11])) / 2) < 0.5, 'centred over November');
  // A year before by ‹ is asked by month too.
  button(at, 'Previous period').click();
  await settle(300);
  assert.match(energyAsks().at(-1), /^\/energy\?period=year&at=[^&]+&group=month$/);
});

/** Today until 08:00 compared with yesterday until 08:00 (`previous`) or a year before (`last_year`), as the core cuts them. */
const yesterdayCut = answer(MONDAY, TODAY, { measured_wh: 4200, energy_cost: 1.5, cost: 1.5, cut: iso(TUESDAY_8 - DAY), as_of: iso(TUESDAY_8 - DAY) });

test('compared with the period before: asked with compare=previous, the difference under each of the totals and the cut said while it runs; a day before now compared whole', async () => {
  core((q) => {
    const c = q.get('compare');
    if (q.has('at')) return answer(MONDAY, TODAY, c ? { compare: answer(MONDAY - DAY, MONDAY, { measured_wh: 3000, energy_cost: 0.9, cost: 0.9 }) } : {});
    return { ...today, as_of: iso(TUESDAY_8), ...(c === 'previous' ? { compare: yesterdayCut } : {}) };
  });
  const at = await open('/energy');
  assert.equal(compareSelect(at).attributes.value ?? compareSelect(at).value, '', 'nothing compared at first');
  assert.ok(!totals(at).includes('than'), totals(at));
  await compareWith(at, 'previous');
  assert.equal(energyAsks().at(-1), '/energy?period=day&include=forecast&compare=previous');
  const eur = (v) => flat(format.money(v, 'EUR'));
  const wh = (v) => flat(format.quantity(v, 'watt_hour', 0));
  const said = totals(at);
  assert.ok(said.includes(`${eur(0.3)} less than the same time yesterday (${eur(1.5)})`), said);
  assert.ok(said.includes(`${wh(200)} less than the same time yesterday (${wh(4200)})`), said);
  const cut = TUESDAY_8 - DAY;
  assert.ok(said.includes(flat(`Compared up to the same moment: ${format.time(cut)} on ${format.clockDate(cut, 'long', false)}.`)), said);
  // The day before now, compared with the day before it, whole: no cut.
  button(at, 'Previous period').click();
  await settle(400);
  assert.match(energyAsks().at(-1), /^\/energy\?period=day&at=[^&]+&include=forecast&compare=previous$/);
  const past = totals(at);
  assert.ok(past.includes(`${eur(0.3)} more than the day before (${eur(0.9)})`), past);
  assert.ok(past.includes(`${wh(1000)} more than the day before (${wh(3000)})`), past);
  assert.ok(!past.includes('Compared up to'), past);
});

/** The words under each of the totals, the cost's and the energy's ('' where none). */
const under = (at) =>
  at
    .all((n) => n.is('card') && n.textContent.startsWith('All together'))[0]
    .all((n) => n.is('stat'))
    .map((s) => flat(s.all((n) => n.localName === 'span' && n.is('small'))[0]?.textContent ?? ''));
/** Today again, as a page that goes to This week and back reads it. */
async function readAgain(at) {
  button(at, 'This week').click();
  await settle(200);
  button(at, 'Today').click();
  await settle(400);
}

test('compared with a year before: the same time a year before while it runs; a period with hours no tariff priced says so in place of the difference of costs; a zero compared is a figure', async () => {
  const wh = (v) => flat(format.quantity(v, 'watt_hour', 0));
  const eur = (v) => flat(format.money(v, 'EUR'));
  // A year before, the home's first tariff had not begun: the core gives its cost, nothing, in the currency, with the hours of
  // energy no tariff priced (T1's contract, "Costs").
  let compare = answer(TODAY - 365 * DAY, TODAY - 364 * DAY, { price: undefined, energy_cost: 0, cost: 0, unpriced_hours: 8, measured_wh: 2400, cut: iso(TUESDAY_8 - 365 * DAY) });
  let asked = today;
  core((q) => (q.get('compare') === 'last_year' ? { ...asked, compare } : asked));
  const at = await open('/energy');
  await compareWith(at, 'last_year');
  assert.equal(energyAsks().at(-1), '/energy?period=day&include=forecast&compare=last_year');
  assert.deepEqual(under(at), ['The period compared had no price for 8 hours, so the costs are not compared.', `${wh(1600)} more than the same time a year before (${wh(2400)})`]);
  // Priced for part of it: still no cost compared.
  compare = { ...compare, cost: 0.45, energy_cost: 0.45, unpriced_hours: 1 };
  await readAgain(at);
  assert.equal(under(at)[0], 'The period compared had no price for 1 hour, so the costs are not compared.');
  // This period's own hours with no price.
  compare = { ...compare, unpriced_hours: undefined };
  asked = { ...today, unpriced_hours: 2 };
  await readAgain(at);
  assert.equal(under(at)[0], 'This period had no price for 2 hours, so the costs are not compared.');
  // Nothing used a year before: the difference is a figure, the compared one nothing.
  asked = today;
  compare = { ...compare, measured_wh: 0, cost: 0, energy_cost: 0 };
  await readAgain(at);
  assert.deepEqual(under(at), [`${eur(1.2)} more than the same time a year before (${eur(0)})`, `${wh(4000)} more than the same time a year before (${wh(0)})`]);
  // A cost the compared answer lacks or gives in another currency: nothing said of it.
  compare = { ...compare, currency: 'DKK' };
  await readAgain(at);
  assert.equal(under(at)[0], '');
  compare = { ...compare, currency: undefined, cost: undefined, energy_cost: undefined };
  await readAgain(at);
  assert.equal(under(at)[0], '');
  // The same figures: no change.
  compare = { ...compare, measured_wh: 4000, currency: 'EUR', cost: 1.2 };
  await readAgain(at);
  assert.deepEqual(under(at), [`No change from the same time a year before (${eur(1.2)})`, `No change from the same time a year before (${wh(4000)})`]);
  // A core that gives no compared answer: nothing is said of one.
  compare = undefined;
  await readAgain(at);
  const said = totals(at);
  assert.ok(!said.includes('than') && !said.includes('Compared'), said);
});

test('the difference is the one of the figures as the totals show them: no change exactly where they read the same', async () => {
  const wh = (v) => flat(format.quantity(v, 'watt_hour', 0));
  const eur = (v) => flat(format.money(v, 'EUR'));
  let figures = [
    [1.2351, 4249],
    [1.2349, 4244],
  ];
  core((q) => {
    const [[cost, energy], [was, used]] = figures;
    return { ...today, cost, energy_cost: cost, measured_wh: energy, ...(q.get('compare') ? { compare: { ...yesterdayCut, cost: was, energy_cost: was, measured_wh: used } } : {}) };
  });
  const at = await open('/energy');
  await compareWith(at, 'previous');
  // €1.24 and €1.23, 4.25 kWh and 4.24 kWh on the screen.
  assert.ok(totals(at).includes(eur(1.24)) && totals(at).includes(wh(4250)), totals(at));
  assert.deepEqual(under(at), [`${eur(0.01)} more than the same time yesterday (${eur(1.23)})`, `${wh(10)} more than the same time yesterday (${wh(4240)})`]);
  // Figures that differ but read the same: no change.
  figures = [
    [1.2349, 4241],
    [1.2251, 4238],
  ];
  await readAgain(at);
  assert.deepEqual(under(at), [`No change from the same time yesterday (${eur(1.23)})`, `No change from the same time yesterday (${wh(4240)})`]);
  // The difference as exact as the two figures: 12.3 kWh less 1.23 kWh.
  figures = [
    [1.2, 12_340],
    [1.2, 1234],
  ];
  await readAgain(at);
  assert.equal(under(at)[1], `${flat(format.quantity(11_070, 'watt_hour', 0, true))} more than the same time yesterday (${wh(1230)})`);
  assert.ok(under(at)[1].startsWith('11.07 kWh'), under(at)[1]);
});

test('a chosen period compared whole says how many hours each has, only where they differ', async () => {
  const { Compared } = await load('/src/energy/compare.tsx');
  const say = async (use, compare) => {
    const at = await draw(h(Compared, { ctx: { use: { ...use, compare }, period: 'chosen', query: { from: use.from, to: use.to, compare: 'previous' }, current: false, reload() {}, wall: false }, what: 'period' }));
    drawn.push(at);
    await settle(50);
    return flat(at.textContent);
  };
  const d = (s) => Date.parse(s);
  // Monday 30 March to Sunday 5 April 2026, 168 hours, against the 168 hours before it, across the spring change: 8 local days.
  const spring = answer(d('2026-03-29T23:00:00Z'), d('2026-04-05T23:00:00Z'));
  assert.equal(await say(spring, answer(d('2026-03-22T23:00:00Z'), d('2026-03-29T23:00:00Z'))), '');
  // 23 to 29 March 2026, with the spring change (167 hours), against the same dates a year before, without it (168).
  const week = answer(d('2026-03-23T00:00:00Z'), d('2026-03-29T23:00:00Z'));
  assert.equal(await say(week, answer(d('2025-03-23T00:00:00Z'), d('2025-03-30T00:00:00Z'))), 'The period compared has 168 hours, this one 167.');
});

test('a month compared whole with a shorter one says how many days each has; one cut at the same moment does not', async () => {
  const SEP = Date.parse('2026-08-31T23:00:00Z');
  const OCT = Date.parse('2026-09-30T23:00:00Z');
  const NOV = Date.parse('2026-11-01T00:00:00Z');
  const DEC = Date.parse('2026-12-01T00:00:00Z');
  core((q) => {
    if (q.get('period') !== 'month') return today;
    if (q.has('at')) return answer(OCT, NOV, { compare: answer(SEP, OCT, { measured_wh: 3000 }) });
    return answer(NOV, DEC, { compare: answer(OCT, NOV, { measured_wh: 3000, cut: iso(TUESDAY_8 - 31 * DAY) }) });
  });
  const at = await open('/energy');
  await compareWith(at, 'previous');
  button(at, 'This month').click();
  await settle(400);
  assert.ok(!totals(at).includes('days'), `cut at the same moment, by day of the month: ${totals(at)}`);
  button(at, 'Previous period').click();
  await settle(400);
  const said = totals(at);
  assert.ok(said.includes('The period compared has 30 days, this one 31.'), said);
  assert.ok(said.includes('more than the month before'), said);
});

test('Electricity draws the period compared as a faint mark over each bar, its first day over the first', async () => {
  const week = answer(MONDAY, MONDAY + 7 * DAY, {
    measured_wh: 12000,
    days: [
      { start: iso(MONDAY), measured_wh: 9000, estimated_wh: 0 },
      { start: iso(TODAY), measured_wh: 3000, estimated_wh: 0 },
    ],
  });
  const before = answer(MONDAY - 7 * DAY, MONDAY, {
    measured_wh: 11500,
    cut: iso(TUESDAY_8 - 7 * DAY),
    days: [
      { start: iso(MONDAY - 7 * DAY), measured_wh: 9000, estimated_wh: 0 },
      { start: iso(TODAY - 7 * DAY), measured_wh: 2500, estimated_wh: 0 },
    ],
  });
  core((q) => (q.get('period') === 'week' ? { ...week, ...(q.get('compare') ? { compare: before } : {}) } : today));
  const at = await open('/energy/electricity');
  button(at, 'This week').click();
  await settle(300);
  assert.equal(at.all((n) => n.is('is-faint')).length, 0, 'nothing compared: no mark');
  await compareWith(at, 'previous');
  assert.equal(energyAsks().at(-1), '/energy?period=week&compare=previous');
  const rects = bars(at);
  assert.equal(rects.length, 2);
  const marks = at.all((n) => n.localName === 'g' && n.is('chart-over') && n.is('is-faint'))[0]?.all((n) => n.localName === 'line') ?? [];
  assert.equal(marks.length, 2, 'a mark for each day compared');
  rects.forEach((r, i) => {
    const mid = num(r, 'x') + num(r, 'width') / 2;
    assert.ok(Math.abs((num(marks[i], 'x1') + num(marks[i], 'x2')) / 2 - mid) < 0.5, `day ${i + 1} over day ${i + 1}`);
  });
  assert.ok(Math.abs(num(marks[0], 'y1') - num(rects[0], 'y')) < 0.01, 'the same energy: at the top of its bar');
  assert.ok(num(marks[1], 'y1') > num(rects[1], 'y') + 1, 'less: under the top of its bar');
  const legend = at.all((n) => n.is('chart-legend'))[0].all((n) => n.localName === 'li').map((n) => n.textContent);
  assert.deepEqual(legend, ['Measured', 'Measured (the same time last week)']);
});

/** The faint marks of the period compared, in the order they stand. */
const faint = (at) => at.all((n) => n.localName === 'g' && n.is('chart-over') && n.is('is-faint'))[0]?.all((n) => n.localName === 'line') ?? [];
const midOf = (r) => num(r, 'x') + num(r, 'width') / 2;

test('Electricity lays a whole month compared over the one shown day by day: marks over the days shown only, none past a shorter one', async () => {
  const time = await load('/src/calendar/time.ts');
  /** A month's days from its 1st, each from its local midnight (the clocks go back on 25 October). */
  const month = (first, energy) =>
    Array.from({ length: time.monthDays(first) }, (_, i) => ({ start: iso(time.instant(time.addDays(first, i), 0, Z)), measured_wh: energy + i * 10, estimated_wh: 0 }));
  const months = ['2026-08-01', '2026-09-01', '2026-10-01', '2026-11-01', '2026-12-01'];
  core((q) => {
    if (q.get('period') !== 'month') return today;
    const i = q.has('at') ? months.indexOf(time.monthStart(time.dayOf(Date.parse(q.get('at')), Z))) : 3;
    const of = (m, energy) => answer(time.instant(months[m], 0, Z), time.instant(months[m + 1], 0, Z), { days: month(months[m], energy) });
    return { ...of(i, 1000), ...(q.get('compare') ? { compare: of(i - 1, 2000) } : {}) };
  });
  const at = await open('/energy/electricity');
  await compareWith(at, 'previous');
  button(at, 'This month').click();
  await settle(300);
  // October's 31 days against September's 30: a mark over each of the first 30, none over the 31st.
  button(at, 'Previous period').click();
  await settle(400);
  let rects = bars(at);
  let marks = faint(at);
  assert.equal(rects.length, 31);
  assert.equal(marks.length, 30);
  marks.forEach((m, i) => assert.ok(Math.abs((num(m, 'x1') + num(m, 'x2')) / 2 - midOf(rects[i])) < 0.5, `30 September over 30 October: day ${i + 1}`));
  // September's 30 against August's 31: a mark over each day shown, August's 31st nowhere.
  button(at, 'Previous period').click();
  await settle(400);
  rects = bars(at);
  marks = faint(at);
  assert.equal(rects.length, 30);
  assert.equal(marks.length, 30);
  marks.forEach((m, i) => assert.ok(Math.abs((num(m, 'x1') + num(m, 'x2')) / 2 - midOf(rects[i])) < 0.5, `day ${i + 1}`));
});

test('Electricity lays a day compared hour by hour by its local clock (across the 25-hour day 03:00 meets 03:00, the repeated hour by its order) and days by their date counted from the first', async () => {
  const { Electricity } = await load('/src/energy/Electricity.tsx');
  // Sunday 25 October 2026 in London has 25 hours, 01:00 twice (summer time, then winter time).
  const SAT = Date.parse('2026-10-23T23:00:00Z');
  const SUN = Date.parse('2026-10-24T23:00:00Z');
  const MON = Date.parse('2026-10-26T00:00:00Z');
  const day = (from, n, energy) => answer(from, from + n * HOUR, { hours: Array.from({ length: n }, (_, i) => ({ start: iso(from + i * HOUR), measured_wh: energy + i, estimated_wh: 0 })) });
  /** The table of the bars: each hour's measured energy and the one compared with it. */
  const table = async (use, compare) => {
    const at = await draw(h(Electricity, { ctx: { use: { ...use, compare }, period: 'day', query: { period: 'day', at: use.from, compare: 'previous' }, current: false, reload() {}, wall: false } }));
    drawn.push(at);
    await settle(100);
    at.all((n) => n.localName === 'button' && n.is('chart-table-toggle'))[0].click();
    await settle(50);
    return at
      .all((n) => n.localName === 'tbody')[0]
      .all((n) => n.localName === 'tr')
      .map((r) => r.all((n) => n.localName === 'td').map((c) => flat(c.textContent)));
  };
  const wh = (v) => flat(format.quantity(v, 'watt_hour', 0));
  // Monday against Sunday: Monday's 01:00 meets Sunday's first 01:00, its 02:00 Sunday's 02:00 (Sunday's fourth hour).
  let rows = await table(day(MON, 24, 300), day(SUN, 25, 100));
  assert.equal(rows.length, 24);
  assert.deepEqual(rows[1], [wh(301), wh(101)]);
  assert.deepEqual(rows[2], [wh(302), wh(103)]);
  assert.deepEqual(rows[3], [wh(303), wh(104)]);
  assert.deepEqual(rows[23], [wh(323), wh(124)]);
  // Sunday against Saturday: Sunday's first 01:00 meets Saturday's 01:00, its second none, its 02:00 Saturday's 02:00.
  rows = await table(day(SUN, 25, 100), day(SAT, 24, 200));
  assert.equal(rows.length, 25);
  assert.deepEqual(rows[1], [wh(101), wh(201)]);
  assert.deepEqual(rows[2], [wh(102), '–']);
  assert.deepEqual(rows[3], [wh(103), wh(202)]);
  assert.deepEqual(rows[4], [wh(104), wh(203)]);
  assert.deepEqual(rows[24], [wh(124), wh(223)]);
  // A chosen week, 30 March to 5 April 2026, against the 168 hours before it, from 23:00 on 22 March across the spring change:
  // the hour on 22 March meets nothing, Monday meets Monday.
  const days = (from, starts, energy) => answer(from, from + 168 * HOUR, { days: starts.map((s, i) => ({ start: s, measured_wh: energy + i, estimated_wh: 0 })) });
  const asked = days(Date.parse('2026-03-29T23:00:00Z'), Array.from({ length: 7 }, (_, i) => iso(Date.parse('2026-03-29T23:00:00Z') + i * DAY)), 500);
  const before = days(Date.parse('2026-03-22T23:00:00Z'), ['2026-03-22T23:00:00Z', ...Array.from({ length: 7 }, (_, i) => iso(Date.parse('2026-03-23T00:00:00Z') + i * DAY))], 700);
  const at = await draw(h(Electricity, { ctx: { use: { ...asked, compare: before }, period: 'chosen', query: { from: asked.from, to: asked.to, compare: 'previous' }, current: false, reload() {}, wall: false } }));
  drawn.push(at);
  await settle(100);
  at.all((n) => n.localName === 'button' && n.is('chart-table-toggle'))[0].click();
  await settle(50);
  rows = at
    .all((n) => n.localName === 'tbody')[0]
    .all((n) => n.localName === 'tr')
    .map((r) => r.all((n) => n.localName === 'td').map((c) => flat(c.textContent)));
  assert.deepEqual(rows.map((r) => r[1]), [701, 702, 703, 704, 705, 706, 707].map(wh));
});

test('Electricity leaves out the series compared where the answer compared has none of it: drawn from the grid before the home had a grid', async () => {
  const days = (from, more) => [0, 1].map((i) => ({ start: iso(from + i * DAY), measured_wh: 3000, estimated_wh: 0, ...more }));
  const grid = { drawn_wh: 6000, returned_wh: 0, parts: [], netted: false };
  const week = answer(MONDAY, MONDAY + 7 * DAY, { grid, days: days(MONDAY, { drawn_wh: 3000, returned_wh: 0 }) });
  let before = answer(MONDAY - 7 * DAY, MONDAY, { cut: iso(TUESDAY_8 - 7 * DAY), days: days(MONDAY - 7 * DAY, {}) });
  core((q) => (q.get('period') === 'week' ? { ...week, ...(q.get('compare') ? { compare: before } : {}) } : today));
  const at = await open('/energy/electricity');
  await compareWith(at, 'previous');
  button(at, 'This week').click();
  await settle(400);
  assert.equal(bars(at).length, 2);
  assert.equal(faint(at).length, 0, 'no marks');
  assert.equal(at.all((n) => n.is('chart-legend')).length, 0, 'one series, no legend: the compared one not listed');
  // With its grid a week before: drawn as the marks.
  before = { ...before, grid, days: days(MONDAY - 7 * DAY, { drawn_wh: 2000, returned_wh: 0 }) };
  button(at, 'Today').click();
  await settle(200);
  button(at, 'This week').click();
  await settle(400);
  assert.equal(faint(at).length, 2);
  const legend = at.all((n) => n.is('chart-legend'))[0].all((n) => n.localName === 'li').map((n) => n.textContent);
  assert.deepEqual(legend, ['Drawn from the grid', 'Drawn from the grid (the same time last week)']);
});

test('the comparison is kept for the person on this device, and a storage that fails is passed over', async () => {
  const store = new Map();
  globalThis.localStorage = { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => void store.set(k, String(v)), removeItem: (k) => void store.delete(k) };
  core((q) => (q.get('compare') ? { ...today, compare: yesterdayCut } : today));
  let at = await open('/energy');
  await compareWith(at, 'previous');
  assert.equal(store.get('homesm.energy.compare.u_amy'), 'previous');
  drawn.splice(0).forEach((x) => render(null, x));
  requests.length = 0;
  at = await open('/energy');
  assert.deepEqual(energyAsks(), ['/energy?period=day&include=forecast&compare=previous'], 'read with the comparison at once');
  assert.match(totals(at), /less than the same time yesterday/);
  // Another person on the same device has their own.
  system.session.value = member;
  requests.length = 0;
  await open('/energy');
  assert.deepEqual(energyAsks(), ['/energy?period=day&include=forecast']);
  system.session.value = admin;
  at = await open('/energy');
  await compareWith(at, '');
  assert.ok(!store.has('homesm.energy.compare.u_amy'), 'none is no key');
  // Storage that refuses: nothing is kept, the choice lasts while the page is open.
  const no = () => {
    throw new Error('storage is off');
  };
  globalThis.localStorage = { getItem: no, setItem: no, removeItem: no };
  requests.length = 0;
  at = await open('/energy');
  assert.deepEqual(energyAsks(), ['/energy?period=day&include=forecast']);
  await compareWith(at, 'last_year');
  assert.equal(energyAsks().at(-1), '/energy?period=day&include=forecast&compare=last_year');
  button(at, 'This week').click();
  await settle(300);
  assert.equal(energyAsks().at(-1), '/energy?period=week&compare=last_year', 'the choice stays as the period changes');
});

test("the home's use below zero reads Not known in the totals, and the comparison of energy says nothing for it, this period's or the one compared", async () => {
  const minus = { measured_wh: -400, home: { wh: -400 }, grid: { drawn_wh: 0, returned_wh: 400, cost: 0, parts: [], netted: false } };
  let compared = answer(MONDAY, TODAY, { measured_wh: 4200, energy_cost: 1.5, cost: 1.5 });
  let shown = { ...today, ...minus };
  core((q) => ({ ...shown, as_of: iso(TUESDAY_8), ...(q.get('compare') ? { compare: compared } : {}) }));
  const at = await open('/energy');
  await compareWith(at, 'previous');
  const energyStat = () => flat(at.all((n) => n.is('card') && n.textContent.startsWith('All together'))[0].all((n) => n.is('stat'))[1].textContent);
  assert.ok(energyStat().startsWith('EnergyNot known'), energyStat());
  assert.equal(under(at)[1], '', 'no comparison of an energy not known');
  assert.ok(!totals(at).includes('-400') && !totals(at).includes('−400'), totals(at));
  // The period compared below zero: nothing said of it either.
  shown = today;
  compared = { ...compared, ...minus };
  await readAgain(at);
  assert.ok(!energyStat().includes('Not known'), energyStat());
  assert.equal(under(at)[1], '');
});
