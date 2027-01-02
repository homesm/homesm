// The Energy page (docs/development/ui.md, "Energy"): a real tablist of its
// tabs, each at its own route, worked by the keyboard, the period kept as
// the tab changes; Electricity's hour bars for today and day bars for a
// week, the day still running inside the chart, the axis naming its unit
// and the days named in the home's zone; Year by month, and ‹ and › to the
// periods before, never past the one holding now; the figures read again as
// the next hour begins and when the page is shown again, kept on screen
// while it reads and with "as of" when that fails, never for a period wholly
// past;
// "Set the price" only for whoever may configure the home (Settings ›
// Energy) and a part's row leading
// only to a device the person sees; the line naming a period before now read
// out as it changes; one read when a page woken after its hour gets its timer
// and `visibilitychange` together; the menu's Energy for
// whoever sees a device with an energy figure, right after Plan; a wall
// panel that starts on the Energy page, and the Energy page's Overview and
// Now let through on any panel; the panel's start offered in Settings; the
// Overview's Budget card and the power hunt's parents' card, each a part of
// its own loaded when the Overview first draws it, drawn in their places;
// "All hours as CSV" under the ranked list, the core's file of the period
// shown, none on a panel.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Route, Router, Switch } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, hide, load, refused, requests, settle } from './harness.mjs';

// The chart is drawn at its box's width; the test's page has none, so 600 px.
globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
// A wall panel marks the page's root, which the stand-in page has no class list for.
document.documentElement.classList ??= { add() {}, remove() {} };

const Z = 'Europe/London';
const HOUR = 3600e3;
const LEFT = 44;
const RIGHT = 600 - 8;
/** Tuesday 24 November 2026, 08:00 in London. */
const TUESDAY_8 = Date.parse('2026-11-24T08:00:00Z');
const realNow = Date.now;
/** The clock as the page reads it. */
let now = TUESDAY_8;

let live, system, format, panelState, EnergyPage;
const part = (id, caps) => ({ id, capabilities: caps.map((capability) => ({ capability })) });
const plug = { id: 'd_plug', name: 'Fridge plug', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter'])] };
const sensor = { id: 'd_motion', name: 'Hall motion', module: 'zigbee', kind: 'motion_sensor', parts: [part('main', ['motion'])] };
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
/** Monday 23 November's midnight in London, the week's start. */
const MONDAY = Date.parse('2026-11-23T00:00:00Z');
const TODAY = MONDAY + 24 * HOUR;
/** Today until 08:00: an hour each, the 08:00 one running; two hours with an estimate. */
const today = answer(TODAY, TODAY + 24 * HOUR, {
  measured_wh: 3600,
  estimated_wh: 400,
  hours: Array.from({ length: 9 }, (_, i) => ({ start: iso(TODAY + i * HOUR), measured_wh: 400, estimated_wh: i === 2 || i === 8 ? 200 : 0 })),
  days: [{ start: iso(TODAY), measured_wh: 3600, estimated_wh: 400, cost: 1.2 }],
});
const week = answer(MONDAY, MONDAY + 7 * 24 * HOUR, {
  measured_wh: 12000,
  days: [
    { start: iso(MONDAY), measured_wh: 9000, estimated_wh: 0, cost: 2.7 },
    { start: iso(TODAY), measured_wh: 3000, estimated_wh: 0, cost: 0.9 },
  ],
});

/** The core: `/energy` by its period (`over` for one of its own), the devices; anything else empty. */
function core(over) {
  answers((method, path) => {
    if (path.startsWith('/energy')) {
      const q = new URL(`http://x${path}`).searchParams;
      if (over) return over(q, path);
      return q.get('period') === 'week' ? week : today;
    }
    if (path === '/devices') return live.devices.value;
    if (path === '/places') return [];
    return {};
  });
}
/** The page's own reads of `GET /energy` (its cards' own reads, such as the budget's, the headline's (energy-headline.test.mjs) and the power hunt's `/energy/hunt`, and the day's power profile read beside it on Electricity, aside). */
const energyAsks = () => requests.filter((r) => /^\/energy(\?|$)/.test(r.path)).map((r) => r.path);

/** The pages drawn by the test that runs, taken down when it ends. */
const drawn = [];
/** The Energy page at a route, as the app's two routes draw it. */
async function open(path) {
  const loc = memoryLocation({ path, record: true });
  const at = await draw(h(Router, { hook: loc.hook }, h(Switch, null, h(Route, { path: '/energy', component: EnergyPage }), h(Route, { path: '/energy/:tab', component: EnergyPage }))));
  drawn.push(at);
  await settle(400);
  return { at, loc, path: () => loc.history.at(-1) };
}
const tabs = (at) => at.all((n) => n.attributes.role === 'tab');
const tabNamed = (at, name) => tabs(at).find((n) => n.textContent === name);
const button = (at, text) => at.all((n) => n.localName === 'button' && (n.textContent === text || n.attributes['aria-label'] === text))[0];
const bars = (at) => at.all((n) => n.localName === 'rect' && n.is('chart-bar'));
const num = (n, a) => Number(n.attributes[a]);
/** The choice of period marked, if any: the first switch of the page (the ranked list's order is another). */
const radio = (at) => at.all((n) => n.attributes.role === 'radiogroup')[0]?.all((n) => n.attributes.role === 'radio' && String(n.attributes['aria-checked']) === 'true')[0]?.textContent;

before(async () => {
  Date.now = () => now;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  panelState = await load('/src/state/panel.ts');
  // The people, read already: the Overview's hunt card reads them only when they are not.
  system.people.value = [];
  ({ EnergyPage } = await load('/src/pages/Energy.tsx'));
  // The tab loaded when first opened, loaded here once so that each test draws it at once.
  await load('/src/energy/Electricity.tsx');
});
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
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
  core();
});

test('the tabs are a tablist: the arrow keys, Home and End move the selection and the route, and the period stays', async () => {
  const { at, path } = await open('/energy');
  assert.deepEqual(
    tabs(at).map((n) => n.textContent),
    ['Overview', 'Electricity', 'Rooms', 'Now'],
  );
  const list = at.all((n) => n.attributes.role === 'tablist')[0];
  assert.equal(list.attributes['aria-label'], 'Energy');
  const panel = () => at.all((n) => n.attributes.role === 'tabpanel')[0];
  const state = () => tabs(at).map((n) => `${n.textContent}:${n.attributes['aria-selected']}:${n.attributes.tabIndex ?? n.attributes.tabindex}`);
  assert.deepEqual(state(), ['Overview:true:0', 'Electricity:false:-1', 'Rooms:false:-1', 'Now:false:-1'], 'one tab in the Tab order, the selected one');
  for (const tab of tabs(at)) assert.equal(tab.attributes['aria-controls'], panel().attributes.id);
  assert.equal(panel().attributes['aria-labelledby'], tabNamed(at, 'Overview').attributes.id);
  // The period chosen first, kept as the tab changes.
  button(at, 'This week').click();
  await settle(300);
  requests.length = 0;
  tabNamed(at, 'Overview').fire('keydown', { key: 'ArrowRight' });
  await settle(300);
  assert.equal(path(), '/energy/electricity');
  assert.deepEqual(state(), ['Overview:false:-1', 'Electricity:true:0', 'Rooms:false:-1', 'Now:false:-1']);
  assert.equal(document.activeElement, tabNamed(at, 'Electricity'), 'the focus moves with the selection');
  assert.equal(panel().attributes['aria-labelledby'], tabNamed(at, 'Electricity').attributes.id);
  assert.equal(radio(at), 'This week', 'the period stays');
  assert.deepEqual(energyAsks(), [], 'and is not read again for the tab');
  assert.equal(bars(at).length, 2, "the week's day bars");
  tabNamed(at, 'Electricity').fire('keydown', { key: 'ArrowRight' });
  await settle(300);
  assert.equal(path(), '/energy/rooms');
  tabNamed(at, 'Rooms').fire('keydown', { key: 'ArrowRight' });
  await settle(300);
  assert.equal(path(), '/energy/now');
  tabNamed(at, 'Now').fire('keydown', { key: 'ArrowRight' });
  await settle(300);
  assert.equal(path(), '/energy', 'past the last, the first');
  tabNamed(at, 'Overview').fire('keydown', { key: 'ArrowLeft' });
  await settle(300);
  assert.equal(path(), '/energy/now', 'before the first, the last');
  assert.equal(radio(at), undefined, 'the power now has no period above it');
  tabNamed(at, 'Now').fire('keydown', { key: 'Home' });
  await settle(300);
  assert.equal(path(), '/energy');
  tabNamed(at, 'Overview').fire('keydown', { key: 'End' });
  await settle(300);
  assert.equal(path(), '/energy/now');
  assert.deepEqual(state(), ['Overview:false:-1', 'Electricity:false:-1', 'Rooms:false:-1', 'Now:true:0']);
  tabNamed(at, 'Electricity').click();
  await settle(300);
  assert.equal(path(), '/energy/electricity');
  tabNamed(at, 'Electricity').click();
  await settle(300);
  assert.equal(path(), '/energy/electricity', 'the tab shown is not chosen again');
  assert.equal(radio(at), 'This week');
});

test('a route of a tab the page does not have shows the Overview, at its own route', async () => {
  const { at, path } = await open('/energy/nothing');
  assert.equal(path(), '/energy');
  assert.equal(tabs(at).find((n) => n.attributes['aria-selected'] === 'true' || n.attributes['aria-selected'] === true).textContent, 'Overview');
});

test("the week's day bars on a Tuesday at 08:00: the running day inside the chart, the axis naming its unit, the days in the home's zone", async () => {
  const { at } = await open('/energy/electricity');
  button(at, 'This week').click();
  await settle(300);
  assert.ok(energyAsks().includes('/energy?period=week'), energyAsks().join(' '));
  const rects = bars(at);
  assert.equal(rects.length, 2);
  for (const r of rects) assert.ok(num(r, 'x') >= LEFT && num(r, 'x') + num(r, 'width') <= RIGHT && num(r, 'height') > 0, 'inside the plot, whole');
  // Tuesday's bar over its whole day, in the middle of the week's second seventh.
  const tue = rects[1];
  assert.ok(Math.abs(num(tue, 'x') + num(tue, 'width') / 2 - (LEFT + ((RIGHT - LEFT) * 1.5) / 7)) < 0.5);
  assert.equal(at.all((n) => n.is('chart-unit'))[0].textContent, 'kWh');
  const days = at.all((n) => n.localName === 'text' && n.is('chart-tick') && n.attributes['text-anchor'] === 'middle').map((n) => n.textContent);
  assert.equal(days.length, 7, days.join(' | '));
  assert.match(days[0], /23/, "Monday 23 November, the home's day");
  assert.match(days[1], /24/);
  assert.equal(at.all((n) => n.is('chart-legend')).length, 0, 'one series with no estimate, no legend');
});

test("today's hour bars: measured and estimated stacked, the estimate in its colour, the hour running inside the chart", async () => {
  const { at } = await open('/energy/electricity');
  assert.deepEqual(energyAsks(), ['/energy?period=day&include=forecast']);
  const rects = bars(at);
  const estimated = rects.filter((r) => r.is('tone-estimated'));
  assert.equal(rects.filter((r) => r.is('tone-home')).length, 9, 'an hour each, from midnight to the one running');
  assert.equal(estimated.length, 2);
  assert.deepEqual(
    at.all((n) => n.is('chart-legend'))[0].all((n) => n.localName === 'li').map((n) => n.textContent),
    ['Measured', 'Estimated'],
  );
  for (const r of rects) assert.ok(num(r, 'x') >= LEFT && num(r, 'x') + num(r, 'width') <= RIGHT, 'inside the plot');
  // The 08:00 hour's estimate stands on its measured energy.
  const eight = rects.filter((r) => r.is('tone-home')).at(-1);
  const top = estimated.at(-1);
  assert.ok(Math.abs(num(top, 'y') + num(top, 'height') - num(eight, 'y')) < 0.01, 'stacked');
  assert.match(at.textContent, /Energy per hour, estimates included/);
});

test('Year asks for the year; ‹ asks for an instant in the period before, › is offered only there and comes back to now', async () => {
  const { at } = await open('/energy');
  assert.equal(button(at, 'Next period'), undefined, '› is not offered for the period holding now');
  button(at, 'This year').click();
  await settle(300);
  assert.equal(energyAsks().at(-1), '/energy?period=year&group=month', 'by month');
  const atOf = (p) => Date.parse(new URL(`http://x${p}`).searchParams.get('at'));
  const lineOf = () => at.all((n) => n.is('energy-period-line'))[0];
  const line = () => lineOf()?.textContent;
  assert.equal(line(), '', 'no words for the period holding now');
  assert.equal(lineOf().attributes['aria-live'], 'polite', 'its place is there already, so that the words ‹ and › bring are read out');
  for (const [period, from, to, words] of [
    ['This year', '2025-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2025'],
    ['This month', '2026-09-30T23:00:00Z', '2026-11-01T00:00:00Z', 'October 2026'],
    ['This week', '2026-11-16T00:00:00Z', '2026-11-23T00:00:00Z', 'Week of Nov 16'],
    ['Today', '2026-11-23T00:00:00Z', '2026-11-24T00:00:00Z', 'Monday, November 23'],
  ]) {
    button(at, period).click();
    await settle(300);
    requests.length = 0;
    button(at, 'Previous period').click();
    await settle(300);
    const asked = energyAsks().at(-1);
    assert.match(asked, new RegExp(`period=${period === 'Today' ? 'day' : period.split(' ')[1]}&at=`), asked);
    assert.ok(atOf(asked) >= Date.parse(from) && atOf(asked) < Date.parse(to), `${period}: ${asked}`);
    assert.equal(line(), words);
    assert.ok(button(at, 'Next period'), '› back towards now');
    button(at, 'Next period').click();
    await settle(300);
    assert.doesNotMatch(energyAsks().at(-1), /at=/, 'back at the period holding now');
    assert.equal(button(at, 'Next period'), undefined);
    assert.equal(line(), '');
  }
  // Two periods back, then one forward: the one before now.
  button(at, 'Previous period').click();
  await settle(300);
  button(at, 'Previous period').click();
  await settle(300);
  assert.equal(line(), 'Sunday, November 22');
  button(at, 'Next period').click();
  await settle(300);
  assert.equal(line(), 'Monday, November 23');
  // Another period starts again from now.
  button(at, 'This week').click();
  await settle(300);
  assert.equal(energyAsks().at(-1), '/energy?period=week');
  assert.equal(line(), '');
});

test('a choice of period is marked only while it names what is shown: none on a day, week, month or year before now, and a press on it comes back to now', async () => {
  const { at } = await open('/energy');
  assert.equal(radio(at), 'Today');
  const line = () => at.all((n) => n.is('energy-period-line'))[0].textContent;
  for (const [choice, before] of [['Today', 'Monday, November 23'], ['This week', 'Week of Nov 16'], ['This month', 'October 2026'], ['This year', '2025']]) {
    button(at, choice).click();
    await settle(200);
    assert.equal(radio(at), choice);
    assert.equal(line(), '');
    button(at, 'Previous period').click();
    await settle(200);
    assert.equal(radio(at), undefined, `${choice} is not what is shown`);
    assert.equal(line(), before);
    // ‹ goes on by the same kind, though none is marked; a press on the choice comes back.
    button(at, 'Previous period').click();
    await settle(200);
    assert.notEqual(line(), before);
    button(at, choice).click();
    await settle(200);
    assert.equal(radio(at), choice);
    assert.equal(line(), '');
  }
  // › back to the period holding now marks it again; a chosen period is named by its own dates.
  button(at, 'Previous period').click();
  await settle(200);
  button(at, 'Next period').click();
  await settle(200);
  assert.equal(radio(at), 'This year');
  button(at, 'Chosen period').click();
  await settle(200);
  assert.equal(radio(at), 'Chosen period');
  // An address that names a week before now ("Show me" in the weekly line) opens on it with none marked.
  const past = await open('/energy?period=week&day=2026-11-16');
  assert.equal(past.at.all((n) => n.is('energy-period-line'))[0].textContent, 'Week of Nov 16');
  assert.equal(radio(past.at), undefined);
});

test('energy reads in kWh from 1,000 Wh, and a cost below zero with its minus sign', async () => {
  // With water in it, so that the total says more than the headline above it.
  core(() => ({ ...today, measured_wh: 1600, estimated_wh: 0, energy_cost: -0.28, cost: -0.18, media: { water: { volume_l: 50, cost: 0.1 } }, parts: [{ device: 'd_plug', part: 'main', wh: 1600, cost: -0.18, estimated: false }] }));
  const { at } = await open('/energy');
  const stats = at.all((n) => n.is('stat-value')).map((n) => n.textContent);
  const minus = format.money(-0.18, 'EUR');
  assert.match(minus, /^[-−]/);
  assert.deepEqual(stats, [minus, '1.6 kWh']);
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

test('the period holding now is read again as the next hour begins, its figures kept on screen while it reads, and "as of" when that fails', async () => {
  now = TUESDAY_8 + 59 * 60e3 + 30e3;
  const timers = hourTimers();
  try {
    let later;
    core((q) => (q.get('period') === 'day' && later ? later() : today));
    const { at } = await open('/energy');
    assert.equal(timers.held.length, 1);
    assert.equal(timers.held[0].ms, 30e3 + 5e3, 'set to the next hour, and the minute batch after it');
    assert.match(at.textContent, /4 kWh/);
    // The next hour begins: read again; until it answers, the figures stay, no loading block.
    let give;
    later = () => new Promise((r) => (give = r));
    now = TUESDAY_8 + HOUR + 5e3;
    requests.length = 0;
    timers.held.shift().f();
    await settle(300);
    assert.deepEqual(energyAsks(), ['/energy?period=day&include=forecast']);
    assert.match(at.textContent, /4 kWh/);
    assert.equal(at.all((n) => n.is('energy-loading')).length, 0, 'no flash of the loading block');
    give({ ...today, measured_wh: 4800, estimated_wh: 400 });
    await settle(300);
    assert.match(at.textContent, /5\.2 kWh/);
    assert.equal(timers.held.length, 1, 'and set again for the hour after');
    // An hour on, a read again that fails keeps the figures, with the time they are from and Try again.
    const asOf = format.time(now);
    later = () => refused(500, 'internal');
    now += HOUR;
    timers.held.shift().f();
    await settle(300);
    assert.match(at.textContent, /5\.2 kWh/);
    assert.ok(at.textContent.includes(`As of ${asOf}: the figures could not be read again.`), at.textContent);
    later = () => ({ ...today, measured_wh: 6000, estimated_wh: 0 });
    requests.length = 0;
    button(at, 'Try again').click();
    await settle(300);
    assert.deepEqual(energyAsks(), ['/energy?period=day&include=forecast']);
    assert.match(at.textContent, /6 kWh/);
    assert.ok(!at.textContent.includes('As of'), at.textContent);
  } finally {
    timers.restore();
  }
});

test('a page woken after its hour reads once, though its timer and visibilitychange both ask', async () => {
  now = TUESDAY_8 + 59 * 60e3 + 30e3;
  const timers = hourTimers();
  try {
    await open('/energy');
    assert.equal(timers.held.length, 1);
    requests.length = 0;
    // Frozen while hidden past the hour; it wakes: the overdue timer, the page drawn, then the page shown again.
    hide(true);
    now = TUESDAY_8 + 3 * HOUR;
    timers.held.shift().f();
    await new Promise((r) => setTimeout(r, 0));
    hide(false);
    await settle(400);
    assert.deepEqual(energyAsks(), ['/energy?period=day&include=forecast'], 'one read');
    // And the other way round: shown again first, then the overdue timer.
    now += HOUR;
    requests.length = 0;
    hide(true);
    hide(false);
    await new Promise((r) => setTimeout(r, 0));
    timers.held.shift()?.f();
    await settle(400);
    assert.deepEqual(energyAsks(), ['/energy?period=day&include=forecast'], 'one read');
  } finally {
    timers.restore();
  }
});

test('shown again after an hour began while it was hidden, the period holding now is read again; not within the same hour', async () => {
  const timers = hourTimers();
  try {
    await open('/energy');
    requests.length = 0;
    hide(true);
    now = TUESDAY_8 + 40 * 60e3;
    hide(false);
    await settle(300);
    assert.deepEqual(energyAsks(), [], 'the same hour: nothing new to read');
    hide(true);
    now = TUESDAY_8 + 3 * HOUR;
    hide(false);
    await settle(300);
    assert.deepEqual(energyAsks(), ['/energy?period=day&include=forecast']);
  } finally {
    timers.restore();
  }
});

test('a period wholly past is never read again: no timer, nothing when shown again', async () => {
  const timers = hourTimers();
  try {
    const { at } = await open('/energy');
    button(at, 'Previous period').click();
    await settle(300);
    assert.equal(timers.held.length, 0, 'no timer for yesterday');
    requests.length = 0;
    hide(true);
    now = TUESDAY_8 + 5 * HOUR;
    hide(false);
    await settle(300);
    assert.deepEqual(energyAsks(), []);
  } finally {
    timers.restore();
  }
});

test('a first read that fails says so with Try again', async () => {
  let fail = true;
  core(() => (fail ? refused(500, 'internal') : today));
  const { at } = await open('/energy');
  assert.match(at.textContent, /The energy figures could not be loaded\./);
  fail = false;
  button(at, 'Try again').click();
  await settle(300);
  assert.match(at.textContent, /What costs the most/);
});

test("the Overview's Budget card and the power hunt's parents' card are parts of their own, drawn in their places once loaded", async () => {
  const slots = await load('/src/energy/slots.tsx');
  const budget = await load('/src/pages/energy/Budget.tsx');
  const huntCard = await load('/src/energy/hunt/HuntCard.tsx');
  const card = (id) => slots.CARDS.find((c) => c.id === id).component;
  assert.notEqual(card('budget'), budget.BudgetCard, 'the registry loads the Budget card when the Overview first draws it');
  assert.notEqual(card('hunt'), huntCard.HuntCard, "and the power hunt's parents' card");
  budget.forgetBudget();
  huntCard.forgetHunt();
  const line = { limit: 80, spent: 46, left: 34, projected: 74, pass_on: null, on_track: true };
  core((q, path) =>
    path === '/energy/budget'
      ? { from: '2026-11-01T00:00:00Z', to: '2026-12-01T00:00:00Z', days_left: 12, days_measured: 7, currency: 'EUR', budget: line, goal: null, alert: false }
      : path === '/energy/hunt'
        ? { state: 'none', may_lead: true }
        : today,
  );
  try {
    const { at } = await open('/energy');
    const text = () => at.textContent;
    for (let i = 0; i < 20 && !(text().includes('€46 of €80 so far') && text().includes('Start a power hunt')); i++) await settle(100);
    const [spent, ranked, hunt] = ['€46 of €80 so far, 12 days left · at this pace €74', 'What costs the most', 'Start a power hunt'].map((s) => text().indexOf(s));
    assert.ok(spent > 0 && hunt > 0, text());
    assert.ok(spent < ranked && ranked < hunt, 'the Budget card before what costs the most, the power hunt after it');
    const asks = energyAsks();
    assert.equal(asks.length, 1, `the page's own read once: ${asks}`);
    assert.match(asks[0], /^\/energy\?period=day(&|$)/, "the day's");
    assert.deepEqual(
      requests.filter((r) => r.path === '/energy/budget' || r.path === '/energy/hunt').map((r) => `${r.method} ${r.path}`).sort(),
      ['GET /energy/budget', 'GET /energy/hunt'],
      'each card reads its own as it is drawn',
    );
  } finally {
    budget.forgetBudget();
  }
});

test("T4's cards are chunks of their own in their places, and an answer of the wrong shape takes none of the Overview down", async () => {
  const slots = await load('/src/energy/slots.tsx');
  assert.deepEqual(
    [...slots.CARDS].sort((a, b) => a.order - b.order).map((c) => c.id),
    ['headline', 'questions', 'digest', 'totals', 'where', 'costs', 'budget', 'ranked', 'always_on', 'plan', 'unmetered', 'alerts', 'power_down', 'hunt'],
  );
  assert.equal(new Set(slots.CARDS.map((c) => c.order)).size, slots.CARDS.length, 'each in a place of its own');
  assert.equal(slots.CARDS.find((c) => c.id === 'headline').order, 4);
  for (const [id, path, name] of [
    ['headline', '/src/pages/energy/Headline.tsx', 'HeadlineCard'],
    ['digest', '/src/pages/energy/Digest.tsx', 'DigestCard'],
    ['always_on', '/src/pages/energy/AlwaysOn.tsx', 'AlwaysOnCard'],
    ['alerts', '/src/pages/energy/Alerts.tsx', 'AlertsCard'],
    ['power_down', '/src/pages/energy/PowerDown.tsx', 'PowerDownCard'],
  ]) {
    const mod = await load(path);
    assert.notEqual(slots.CARDS.find((c) => c.id === id).component, mod[name], `${id}: the registry loads it when the Overview first draws it`);
  }
  // Every T4 card answered with nonsense: the page's own cards stand.
  live.devices.value = [plug, { id: 'd_energy', name: 'Energy', module: 'energy', kind: 'home_energy', parts: [] }];
  core((q, path) => (path.startsWith('/energy/') ? { nonsense: true } : q.get('period') === 'week' ? week : today));
  try {
    const { at } = await open('/energy');
    for (let i = 0; i < 10 && !at.textContent.includes('What costs the most'); i++) await settle(100);
    await settle(300);
    assert.ok(at.textContent.includes('What costs the most'), at.textContent);
  } finally {
    live.devices.value = [plug];
    core();
  }
});

test('"Set the price" only for whoever may configure the home, to Settings › Energy; a part leads to its device only when the person sees it', async () => {
  system.setSystem(home);
  core(() => ({ ...today, currency: undefined, cost: undefined, energy_cost: undefined, parts: [{ device: 'd_plug', part: 'main', wh: 3000, estimated: false }, { device: 'd_private', part: 'main', wh: 1000, estimated: false }] }));
  let { at } = await open('/energy');
  const price = at.all((n) => n.localName === 'a' && n.textContent === 'Set the price');
  assert.equal(price.length, 1);
  assert.equal(price[0].attributes.href, '/settings/energy');
  const rows = at.all((n) => n.is('row'));
  const named = (title) => rows.find((r) => r.textContent.startsWith(title));
  assert.equal(named('Fridge plug').localName, 'a');
  assert.equal(named('Fridge plug').attributes.href, '/device/d_plug');
  assert.equal(named('A device').localName, 'div', 'a device the person does not see: "A device", never its id, a row with no link');
  const ranked = at.all((n) => n.is('card') && /^What (costs|uses) the most/.test(n.textContent))[0];
  assert.ok(ranked && !ranked.textContent.includes('d_private'), 'no id shown in the ranked list');
  const links = () => at.all((n) => n.localName === 'a' && n.textContent === 'Set the price').length;
  system.session.value = member;
  ({ at } = await open('/energy'));
  assert.equal(links(), 0, 'Settings › Energy is not theirs');
  assert.match(at.textContent, /No price of electricity is set, so no cost is shown\./);
  system.session.value = { person: { id: 'u_cy', name: 'Cy' }, rights: { home: 'configure' } };
  ({ at } = await open('/energy'));
  assert.equal(links(), 1, 'one who may configure the home');
  // In a building, the flat's own: its prices are the home's, whatever the installation's right.
  system.session.value = { ...admin, use: 'building', installation: 'see' };
  ({ at } = await open('/energy'));
  assert.equal(links(), 1);
});

test("the menu's Energy: right after Plan for whoever sees a device with an energy figure, none for whoever sees none; the phone's bar as before", async () => {
  const app = await load('/src/app.tsx');
  const menu = await load('/src/state/menu.ts');
  menu.menu.value = { hidden: [], order: [], folded: false, more_options: false, technical: false, screens: {}, presets: [], left_out: [], not_shown: { menu: [], settings: [], home_screen: [] } };
  const ids = (items) => items.map((n) => n.id ?? app.navId(n));
  live.devices.value = [sensor, plug];
  const shown = ids(app.navShown());
  assert.deepEqual(shown.slice(shown.indexOf('plan'), shown.indexOf('plan') + 2), ['plan', 'energy']);
  assert.equal(app.navShown().find((n) => app.navId(n) === 'energy').href, '/energy');
  assert.deepEqual(ids(app.phoneBar(app.navShown()).bar), ['home', 'lists', 'automation', 'notifications'], "an administrator's bar");
  system.session.value = member;
  assert.ok(ids(app.navShown()).includes('energy'));
  assert.deepEqual(ids(app.phoneBar(app.navShown()).bar), ['home', 'lists', 'calendar', 'notifications'], "a member's bar");
  live.devices.value = [sensor];
  assert.ok(!ids(app.navShown()).includes('energy'), 'a motion sensor has no energy figure');
  live.devices.value = [];
  assert.ok(!ids(app.navShown()).includes('energy'));
  // A light that switches can be estimated, so its energy shows; a helper's or a list's switch, or another home's meter, has none of its own.
  live.devices.value = [{ id: 'd_lamp', name: 'Lamp', module: 'zigbee', kind: 'light', parts: [part('main', ['onoff'])] }];
  assert.ok(ids(app.navShown()).includes('energy'));
  live.devices.value = [
    { id: 'd_timer', name: 'Timer', module: 'helpers', kind: 'switch', parts: [part('main', ['onoff'])] },
    { id: 'd_chores', name: 'Chores', module: 'lists', kind: 'list', parts: [part('main', ['onoff'])] },
    { id: 'd_far', name: 'Flat 2 meter', module: 'homes', kind: 'energy_meter', parts: [part('main', ['energy_meter'])] },
  ];
  assert.ok(!ids(app.navShown()).includes('energy'));
  // A helper that counts energy from power has a figure.
  live.devices.value = [{ id: 'd_count', name: 'Heater energy', module: 'helpers', kind: 'energy_meter', parts: [part('main', ['energy_meter'])] }];
  assert.ok(ids(app.navShown()).includes('energy'));
});

/** A wall panel the hub knows, starting where `start` says, at a route. */
async function panelAt(start, path) {
  answers((method, p) => {
    if (p === '/panels/pn_hall') return { id: 'pn_hall', name: 'Hall', start, clock: false, pin: false };
    if (p.startsWith('/energy')) return today;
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
  return { at, path: () => loc.history.at(-1) };
}

test('a panel that starts on energy shows the Energy page with its Overview and lists Now, but no tab a panel does not let through', async () => {
  const { at } = await panelAt('energy', '/');
  const main = at.all((n) => n.localName === 'main')[0];
  assert.match(main.textContent, /What costs the most/, main.textContent);
  assert.ok(energyAsks().includes('/energy?period=day&include=forecast'));
  assert.deepEqual(
    tabs(at).map((n) => n.textContent),
    ['Overview', 'Now'],
    'Electricity is not let through on a panel',
  );
});

test('on a panel /energy and /energy/now stay, over what the panel shows; any other address goes back', async () => {
  await load('/src/energy/Now.tsx');
  for (const [path, tab] of [
    ['/energy', 'Overview'],
    ['/energy/now', 'Now'],
  ]) {
    const { at, path: where } = await panelAt('energy', path);
    assert.equal(where(), path, `${path} stays`);
    assert.equal(tabs(at).find((n) => String(n.attributes['aria-selected']) === 'true')?.textContent, tab);
  }
  for (const path of ['/lists', '/energy/electricity', '/energy/']) {
    const { path: where } = await panelAt('energy', path);
    assert.equal(where(), '/', `${path} goes back`);
  }
  // A panel that starts elsewhere shows the Energy page over its own, as a card opens a device.
  const { at, path: where } = await panelAt('plan', '/energy');
  assert.equal(where(), '/energy');
  const dialog = at.all((n) => n.localName === 'dialog' && n.open)[0];
  assert.ok(dialog, 'over the panel');
  assert.match(dialog.textContent, /What costs the most/);
});

test('"All hours as CSV" beside the ranked list\'s "Save as CSV": the core\'s file of the period shown, asked as the page asked GET /energy; none on a wall panel', async () => {
  const { at } = await open('/energy');
  const link = () => at.all((n) => n.localName === 'a' && n.textContent === 'All hours as CSV')[0];
  /** The link's address and its query's words, in order. */
  const asks = () => {
    const u = new URL(link().attributes.href, 'http://x');
    return [u.pathname, [...u.searchParams]];
  };
  assert.ok(link(), 'under the ranked list');
  assert.equal(link().parentNode, button(at, 'Save as CSV').parentNode, 'beside "Save as CSV"');
  assert.ok(link().parentNode.is('energy-actions'), "a 44 px target, as the card's other action");
  assert.equal(link().attributes.download, '', 'a file, named by the core');
  assert.deepEqual(asks(), ['/api/v1/energy/export', [['period', 'day']]], "today's, without the forecast the page asks for Electricity");
  // A year and a week before now: the period and its instant, as the page asked them; a year's months are the page's own.
  for (const period of ['This year', 'This week']) {
    button(at, period).click();
    await settle(300);
    button(at, 'Previous period').click();
    await settle(300);
    const asked = new URLSearchParams(energyAsks().at(-1).split('?')[1]);
    assert.ok(asked.get('at'), energyAsks().at(-1));
    assert.deepEqual(asks(), ['/api/v1/energy/export', [['period', asked.get('period')], ['at', asked.get('at')]]], period);
  }
  // A wall panel that starts on the page shows the list, with no file.
  const { at: wall } = await panelAt('energy', '/');
  assert.match(wall.textContent, /What costs the most/);
  assert.equal(
    wall.all((n) => n.localName === 'a' && n.textContent === 'All hours as CSV').length,
    0,
    'no file on a wall panel',
  );
});

test("Settings offers the Energy page as a panel's start", async () => {
  answers((method, path) => (path === '/people' ? [] : {}));
  const walls = await load('/src/pages/settings/WallPanels.tsx');
  assert.equal(walls.startOf({ start: 'energy' }), 'energy');
  assert.deepEqual(walls.fromStart('energy'), { start: 'energy', page: null });
  const at = await draw(h(walls.KnownPanels, { list: [{ id: 'pn_hall', name: 'Hall', start: 'energy', clock: true, pin: false }], reload() {} }));
  drawn.push(at);
  assert.match(at.textContent, /The Energy page/, 'its row says where it starts');
  at.all((n) => n.is('row'))[0].click();
  await settle(300);
  const select = at.all((n) => n.localName === 'select')[0];
  assert.ok(select.all((n) => n.localName === 'option').some((o) => o.attributes.value === 'energy' && o.textContent === 'The Energy page'));
});

test('on a touch screen the period control and the tabs are 44 px targets', async () => {
  const { readFileSync } = await import('node:fs');
  const css = readFileSync(new URL('../src/styles/kit.css', import.meta.url), 'utf8');
  const tap = readFileSync(new URL('../src/styles/tokens.css', import.meta.url), 'utf8');
  assert.match(tap, /--tap: 44px;/);
  const coarse = /@media \(pointer: coarse\) \{([^}]*\})\s*\}/.exec(css)?.[1] ?? '';
  assert.match(coarse, /\.seg \{\s*min-block-size: var\(--tap\);/, 'the segmented control on a coarse pointer');
  assert.match(/\n\.tab \{[^}]*\}/.exec(css)?.[0] ?? '', /min-block-size: var\(--tap\);/, 'the tabs everywhere');
});

test('a device with no meter: one button to accept its typical power, or "Set on its page", only for whoever may configure the device', async () => {
  const lamp = { id: 'd_lamp', name: 'Hall lamp', module: 'zigbee', kind: 'light', parts: [part('main', ['onoff'])] };
  const tv = { id: 'd_tv', name: 'Television', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff'])] };
  live.devices.value = [plug, lamp, tv];
  core(() => ({ ...today, unmetered: [{ device: 'd_lamp', part: 'main', kind: 'light', suggested_watts: 8 }, { device: 'd_tv', part: 'main', kind: 'plug' }] }));
  let { at } = await open('/energy');
  assert.ok(button(at, 'Estimate at 8 watt'), at.textContent);
  assert.equal(at.all((n) => n.localName === 'a' && n.textContent === 'Set on its page')[0]?.attributes.href, '/device/d_tv');
  system.session.value = member;
  ({ at } = await open('/energy'));
  assert.ok(at.textContent.includes('Television'), 'the device is listed');
  assert.equal(button(at, 'Estimate at 8 watt'), undefined);
  assert.equal(at.all((n) => n.localName === 'a' && n.textContent === 'Set on its page').length, 0, 'not for someone who may not configure it');
});

test("in a zone of half hours the period holding now is read again as the home's own hour begins, not the UTC hour", async () => {
  // 07:00 UTC is 12:30 in Kolkata: its next hour begins at 13:00 there, half an hour on.
  system.setSystem({ ...home, time_zone: 'Asia/Kolkata', energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  const timers = hourTimers();
  try {
    await open('/energy');
    assert.equal(timers.held.length, 1);
    assert.equal(timers.held[0].ms, 30 * 60e3 + 5e3);
    // Shown again within the same local hour, though a UTC hour began: nothing read.
    requests.length = 0;
    hide(true);
    now = TUESDAY_8 + 20 * 60e3;
    hide(false);
    await settle(300);
    assert.deepEqual(energyAsks(), [], 'still 12:50 there');
    hide(true);
    now = TUESDAY_8 + 35 * 60e3;
    hide(false);
    await settle(300);
    assert.deepEqual(energyAsks(), ['/energy?period=day&include=forecast'], '13:05 there: a new hour');
  } finally {
    timers.restore();
  }
});

test('a read that never answers ends after 30 s: the next read starts, and its late answer is dropped', async () => {
  now = TUESDAY_8 + 59 * 60e3 + 30e3;
  const timers = hourTimers();
  try {
    let later;
    core((q) => (q.get('period') === 'day' && later ? later() : today));
    const { at } = await open('/energy');
    let giveOld;
    later = () => new Promise((r) => (giveOld = r));
    now = TUESDAY_8 + HOUR + 5e3;
    timers.held.shift().f();
    await settle(200);
    // An hour on the read has not answered: the next is sent all the same.
    later = () => ({ ...today, measured_wh: 6000, estimated_wh: 0 });
    requests.length = 0;
    now += HOUR;
    hide(true);
    hide(false);
    await settle(300);
    assert.deepEqual(energyAsks(), ['/energy?period=day&include=forecast'], 'not held by the read that never answered');
    assert.match(at.textContent, /6 kWh/);
    giveOld({ ...today, measured_wh: 1000, estimated_wh: 0 });
    await settle(300);
    assert.match(at.textContent, /6 kWh/, "the old read's late answer is dropped");
  } finally {
    timers.restore();
  }
});

test('"As of" names the day when the figures kept are from another day, as after a failed read just after midnight', async () => {
  // 23:59:30 on Tuesday in London.
  now = Date.parse('2026-11-24T23:59:30Z');
  const read = now;
  const timers = hourTimers();
  try {
    let later;
    core((q) => (q.get('period') === 'day' && later ? later() : today));
    const { at } = await open('/energy');
    later = () => refused(500, 'internal');
    now = Date.parse('2026-11-25T00:00:05Z');
    timers.held.shift().f();
    await settle(300);
    assert.ok(at.textContent.includes(`As of ${format.dateTime(read)}: the figures could not be read again.`), at.textContent);
  } finally {
    timers.restore();
  }
});

test('no "Nothing counts energy yet" before the devices have answered', async () => {
  live.devices.value = undefined;
  answers((method, path) => {
    if (path.startsWith('/energy')) return today;
    if (path === '/devices') return new Promise(() => {});
    if (path === '/places') return [];
    return {};
  });
  const { at } = await open('/energy');
  assert.ok(!at.textContent.includes('Nothing counts energy yet'), at.textContent);
  live.devices.value = [sensor];
  await settle(200);
  assert.ok(at.textContent.includes('Nothing counts energy yet'), 'once they have, and none counts energy');
});
