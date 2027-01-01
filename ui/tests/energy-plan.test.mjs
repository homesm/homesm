// Tonight's plan (docs/development/ui.md, "Energy"): the Tonight card's
// lines in words, a run by its device's name or by the rule's, the time span
// in the home's zone with its day past tonight; "Not tonight" posting the
// rule's skip with the line's `at`, then "Skipped · Undo", and Undo taking it
// back; no "Not tonight" without `may_skip`; the sentence of what is missing,
// and "Nothing planned for tonight."; a failed read said, with Try again;
// a refused skip said and the plan read again; two skips at once each
// marking their own line; a run over not offered, a running one marked, and
// "And more."; the answer kept at most 5 minutes; the energy home card's
// plan line at full size, and none below it.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, refused, requests, settle } from './harness.mjs';

const Z = 'Europe/London';
const HOUR = 3600e3;
const realNow = Date.now;
/** Tuesday 20 October 2026, 20:30 in London. */
const EVENING = Date.parse('2026-10-20T19:30:00Z');
let now = EVENING;
const iso = (ms) => new Date(ms).toISOString();

let live, system, format, card, energyCard, toasts;
const part = (id, caps) => ({ id, capabilities: caps.map((capability) => ({ capability })) });
const wallbox = { id: 'd_wallbox', name: 'Wallbox', module: 'zigbee', kind: 'ev_charger', parts: [part('main', ['onoff'])] };
const boiler = { id: 'd_boiler', name: 'Boiler', module: 'zigbee', kind: 'water_heater', parts: [part('main', ['onoff'])] };
const home = { name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'] };

/** An answer of `GET /energy/plan`, with what a test says of it. */
const plan = (more) => ({ from: iso(now), to: iso(now + 24 * HOUR), as_of: iso(now - HOUR), runs: [], more: false, best: [], missing: [], ...more });
/** The car charging 01:00 to 04:00 local, the cheapest. */
const car = (more) => ({ rule: 'car', name: 'Charge the car', at: '2026-10-21T00:00:00.000Z', until: '2026-10-21T03:00:00.000Z', devices: ['d_wallbox'], why: 'cheapest', running: false, skipped: false, may_skip: true, ...more });
/** The washing machine's best time tomorrow, 12:00 to 14:00 local, the sunniest. */
const washer = { kind: 'washer', devices: ['d_washer'], from: '2026-10-21T11:00:00.000Z', to: '2026-10-21T13:00:00.000Z', why: 'sunniest', mean_solar_w: 3500 };
const ctx = { use: {}, period: 'today', query: {}, current: true, reload() {} };

before(async () => {
  Date.now = () => now;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  card = await load('/src/energy/plan/PlanCard.tsx');
  energyCard = await load('/src/home/cards/energy.tsx');
  toasts = await load('/src/state/toasts.ts');
  // The plan line, loaded when first shown, loaded here once so that the home card draws it at once.
  await load('/src/energy/plan/PlanLine.tsx');
});
after(async () => {
  Date.now = realNow;
  await done();
});
beforeEach(() => {
  now = EVENING;
  system.setSystem(home);
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  live.devices.value = [wallbox, boiler];
  card.forgetPlan();
  requests.length = 0;
});

/** The core: the plan as `give` says, a skip and its undo; anything else empty. */
function core(give) {
  answers((method, path) => {
    if (path.startsWith('/energy/plan')) return give();
    if (path.startsWith('/automation/rules/') && method === 'POST') return { rule: 'car', at: car().at, by: 'u_amy', made: iso(now) };
    return {};
  });
}
async function drawn(give) {
  core(give);
  const root = await draw(h(card.PlanCard, { ctx }));
  await settle();
  return root;
}
const lines = (root) => root.all((n) => n.localName === 'li').map((n) => n.all((c) => c.localName === 'span')[0]?.textContent ?? n.textContent);
const button = (root, text) => root.all((n) => n.localName === 'button' && n.textContent === text)[0];
const span = (a, b) => `${format.time(a)}–${format.time(b)}`;

/** The home card at a size, with the core's energy for today and its plan. */
async function homeCard(size, give) {
  answers((method, path) => {
    if (path.startsWith('/energy/plan')) return give();
    if (path.startsWith('/energy')) return { from: iso(now - 23 * HOUR), to: iso(now), measured_wh: 600, estimated_wh: 0, days: [{ start: iso(now - 20 * HOUR), measured_wh: 600, estimated_wh: 0 }], hours: [], parts: [], unmetered: [] };
    return {};
  });
  const root = await draw(h(energyCard.EnergyCard, { card: { id: 'c1', type: 'energy' }, size }));
  await settle(200);
  return root;
}
const planLine = (root) => root.all((n) => n.is('energy-plan-line'))[0]?.textContent;

test("the card's lines in words: the device's name, the span in the home's zone, the reason; a best time with its day", async () => {
  const root = await drawn(() =>
    plan({
      runs: [car(), car({ rule: 'water', name: 'Hot water at night', at: '2026-10-21T02:30:00.000Z', until: undefined, devices: ['d_boiler'], why: 'time' }), car({ rule: 'hidden', name: 'Pool pump at night', devices: [], why: 'sun', until: undefined })],
      best: [washer],
    }),
  );
  assert.equal(requests.filter((r) => r.path === '/energy/plan?hours=24').length, 1);
  const text = lines(root);
  assert.deepEqual(text, [
    `Wallbox charges ${span('2026-10-21T00:00:00Z', '2026-10-21T03:00:00Z')} (cheapest)`,
    `Boiler runs at ${format.time('2026-10-21T02:30:00Z')} (set time)`,
    // No device the person sees: the rule's name.
    `Pool pump at night runs at ${format.time('2026-10-21T00:00:00Z')} (by the sun)`,
    // Tomorrow at noon is past tonight: its day is said.
    `Best time for the washing machine: tomorrow ${span('2026-10-21T11:00:00Z', '2026-10-21T13:00:00Z')} (sunniest)`,
  ]);
  // In 01:00 local, 23:00 UTC: the home's zone, not UTC.
  assert.ok(text[0].includes(format.time('2026-10-21T00:00:00Z')) && /\b0?1:00/.test(text[0]), text[0]);
  assert.equal(root.all((n) => n.localName === 'h2')[0].textContent, 'Tonight');
  // Every run has its own Not tonight; a best time has none.
  assert.equal(root.all((n) => n.localName === 'button' && n.textContent === 'Not tonight').length, 3);
  assert.ok(!root.textContent.includes('Nothing planned'));
});

test('"Not tonight" posts the skip with the line\'s at and shows "Skipped · Undo"; Undo takes it back', async () => {
  const root = await drawn(() => plan({ runs: [car()] }));
  requests.length = 0;
  button(root, 'Not tonight').click();
  await settle();
  assert.deepEqual(requests, [{ method: 'POST', path: '/automation/rules/car/skip', body: { at: '2026-10-21T00:00:00.000Z' } }]);
  const li = root.all((n) => n.localName === 'li')[0];
  assert.ok(li.textContent.includes('Skipped·Undo'), li.textContent);
  assert.equal(button(root, 'Not tonight'), undefined);
  requests.length = 0;
  button(root, 'Undo').click();
  await settle();
  assert.deepEqual(requests.map((r) => `${r.method} ${r.path}`), [`DELETE /automation/rules/car/skip?at=${encodeURIComponent('2026-10-21T00:00:00.000Z')}`]);
  assert.ok(button(root, 'Not tonight'));
  assert.ok(!root.textContent.includes('Skipped'));
});

test('a skip the core refuses is said, the line stays as it was, and the plan is read again', async () => {
  answers((method, path) => (path.startsWith('/energy/plan') ? plan({ runs: [car()] }) : method === 'POST' ? refused(422, 'invalid', '/at') : {}));
  const root = await draw(h(card.PlanCard, { ctx }));
  await settle();
  toasts.toasts.value = [];
  requests.length = 0;
  button(root, 'Not tonight').click();
  await settle();
  assert.deepEqual(
    toasts.toasts.value.map((x) => x.tone),
    ['danger'],
    'said',
  );
  assert.ok(toasts.toasts.value[0].text.length > 0);
  assert.deepEqual(requests.map((r) => `${r.method} ${r.path}`), ['POST /automation/rules/car/skip', 'GET /energy/plan?hours=24'], 'read again');
  assert.ok(button(root, 'Not tonight'), 'still offered');
  assert.ok(!root.textContent.includes('Skipped'));
  // Drawn again now: the answer read again is kept.
  requests.length = 0;
  await drawn(() => plan({ runs: [car()] }));
  assert.equal(requests.filter((r) => r.path.startsWith('/energy/plan')).length, 0);
});

test('two skips at once: each answer marks its own line, and each spinner is its own', async () => {
  const held = [];
  answers((method, path) => {
    if (path.startsWith('/energy/plan')) return plan({ runs: [car(), car({ rule: 'water', at: '2026-10-21T02:30:00.000Z', until: undefined, devices: ['d_boiler'], why: 'time' })] });
    if (method === 'POST') return new Promise((r) => held.push({ path, r }));
    return {};
  });
  const root = await draw(h(card.PlanCard, { ctx }));
  await settle();
  const skips = () => root.all((n) => n.localName === 'button' && n.textContent === 'Not tonight');
  skips()[0].click();
  skips()[1].click();
  await settle();
  assert.equal(held.length, 2);
  const spinning = () => root.all((n) => n.localName === 'button' && n.attributes['aria-busy'] === 'true').length;
  assert.equal(spinning(), 2, 'both spinning');
  // The second answers first.
  held[1].r({ rule: 'water', at: '2026-10-21T02:30:00.000Z', by: 'u_amy', made: iso(now) });
  await settle();
  const li = () => root.all((n) => n.localName === 'li');
  assert.ok(li()[1].textContent.includes('Skipped'), li()[1].textContent);
  assert.equal(spinning(), 1, "the first's spinner stays");
  held[0].r({ rule: 'car', at: car().at, by: 'u_amy', made: iso(now) });
  await settle();
  assert.ok(li()[0].textContent.includes('Skipped') && li()[1].textContent.includes('Skipped'), 'both marked');
  assert.equal(spinning(), 0);
});

test('a run already over is not offered, in the card and on the home card; a running one is marked; And more', async () => {
  // 04:30 local, 02:30 UTC: the car's run (to 02:00 UTC) is over, and the boiler's at 01:30 UTC.
  now = Date.parse('2026-10-21T03:30:00Z');
  const runs = [
    car(),
    car({ rule: 'water', at: '2026-10-21T02:30:00.000Z', until: undefined, devices: ['d_boiler'], why: 'time' }),
    car({ rule: 'dishes', name: 'Dishes when cheap', at: '2026-10-21T03:00:00.000Z', until: '2026-10-21T06:00:00.000Z', devices: ['d_boiler'], running: true, may_skip: false }),
  ];
  const root = await drawn(() => plan({ runs, more: true }));
  const text = lines(root);
  assert.deepEqual(text, [`Boiler runs ${span('2026-10-21T03:00:00Z', '2026-10-21T06:00:00Z')} (cheapest)`]);
  const li = root.all((n) => n.localName === 'li')[0];
  assert.ok(li.textContent.endsWith('Running now'), li.textContent);
  assert.equal(root.all((n) => n.localName === 'button').length, 0, 'a running run cannot be left out');
  assert.ok(root.all((n) => n.localName === 'p').some((n) => n.textContent === 'And more.'));
  const home = await homeCard('full', () => plan({ runs }));
  assert.equal(planLine(home), `TonightBoiler runs ${span('2026-10-21T03:00:00Z', '2026-10-21T06:00:00Z')} (cheapest)`);
});

test('no "Not tonight" without may_skip: a run left out by someone else says Skipped alone', async () => {
  const root = await drawn(() => plan({ runs: [car({ may_skip: false }), car({ rule: 'water', at: '2026-10-21T02:30:00.000Z', devices: ['d_boiler'], skipped: true, may_skip: false })] }));
  assert.equal(root.all((n) => n.localName === 'button').length, 0);
  const li = root.all((n) => n.localName === 'li');
  assert.ok(!li[0].textContent.includes('Skipped'));
  assert.ok(li[1].textContent.endsWith('Skipped'), li[1].textContent);
});

test('the missing sentence, and "Nothing planned for tonight." when the window has nothing', async () => {
  const root = await drawn(() => plan({ as_of: null, missing: ['price', 'solar_forecast'] }));
  const said = root.all((n) => n.localName === 'p').map((n) => n.textContent);
  assert.deepEqual(said, ['Nothing planned for tonight.', 'Not all prices for the coming hours are out yet.', 'The solar forecast does not cover all the coming hours yet.']);
  assert.equal(root.all((n) => n.localName === 'li').length, 0);
});

test('a failed read says so with Try again, which reads again', async () => {
  let fail = true;
  const root = await drawn(() => (fail ? refused(500, 'internal') : plan({ runs: [car()] })));
  assert.ok(root.textContent.includes('Tonight’s plan could not be loaded.'), root.textContent);
  fail = false;
  button(root, 'Try again').click();
  await settle();
  assert.equal(lines(root).length, 1);
});

test('the answer is kept at most 5 minutes', async () => {
  await drawn(() => plan({ runs: [car()] }));
  now += 4 * 60e3;
  await drawn(() => plan({ runs: [car()] }));
  assert.equal(requests.filter((r) => r.path.startsWith('/energy/plan')).length, 1, 'drawn again within 5 minutes: kept');
  now += 2 * 60e3;
  await drawn(() => plan());
  assert.equal(requests.filter((r) => r.path.startsWith('/energy/plan')).length, 2);
});


test("the home card's plan line at full size: the first run not left out, else the first best time; none below full size", async () => {
  let root = await homeCard('full', () => plan({ runs: [car({ skipped: true }), car({ rule: 'water', at: '2026-10-21T02:30:00.000Z', until: undefined, devices: ['d_boiler'], why: 'time' })], best: [washer] }));
  assert.equal(planLine(root), `TonightBoiler runs at ${format.time('2026-10-21T02:30:00Z')} (set time)`);
  root = await homeCard('full', () => plan({ best: [washer] }));
  assert.equal(planLine(root), `TonightBest time for the washing machine: tomorrow ${span('2026-10-21T11:00:00Z', '2026-10-21T13:00:00Z')} (sunniest)`);
  root = await homeCard('full', () => plan({ missing: ['price'] }));
  assert.equal(planLine(root), undefined, 'nothing to say: no line');
  requests.length = 0;
  root = await homeCard('large', () => plan({ runs: [car()] }));
  assert.equal(planLine(root), undefined);
  assert.equal(requests.filter((r) => r.path.startsWith('/energy/plan')).length, 0, 'not read below full size');
});
