// The power-down hour (docs/development/ui.md, "Energy"): its words (the
// baseline, or when it will be known; a saving with its money and the leaf,
// a rise thanked and never blamed, about the same, the result still to come)
// in every language with the plural forms; the Overview's card while the
// period holds now, a chunk of its own: the coming hour with its baseline and
// Call it off for who may set one, Set a power-down hour when none is set
// and the sheet that sets one with the baseline its window would have; the
// running hour with its bar of so far against usual and the home's power
// now from the live topic, "I took part" for a child alone; the last
// results; and the stars a saving's setter may give; an answer not of its
// shape taken as a read that failed; and the line in the Kids view.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { answers, done, draw, load, refused, requests, servedTexts, settle, sockets } from './harness.mjs';

globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
document.documentElement.classList ??= { add() {}, remove() {} };

/** Tuesday 24 November 2026, 08:00 in London. */
const NOW = Date.parse('2026-11-24T08:00:00Z');
const realNow = Date.now;
let clock = NOW;
let live, system, format, pd;

const part = (id, caps, energy) => ({ id, capabilities: caps.map((capability) => ({ capability })), ...(energy ? { energy } : {}) });
const mains = { id: 'd_mains', name: 'Mains', module: 'zigbee', kind: 'power_meter', parts: [part('main', ['energy_meter', 'power_measurement'], { role: 'grid' })] };

/** An hour as the core gives it, with what a test says of it. */
const hour = (more) => ({
  id: 'pd_k2v9',
  state: 'coming',
  start: '2026-11-28T18:00:00Z',
  end: '2026-11-28T19:00:00Z',
  minutes: 60,
  baseline: { measured_wh: 880, estimated_wh: 40, days: 8 },
  team: 0,
  took_part: false,
  ...more,
});
const saving = (more) =>
  hour({
    id: 'pd_a1',
    state: 'ended',
    start: '2026-11-21T18:00:00Z',
    end: '2026-11-21T19:00:00Z',
    result: { measured_wh: 600, estimated_wh: 10, saved_wh: 310, share: 0.3152, direction: 'less', saved_cost: 0.0899, price: 0.29, currency: 'EUR' },
    team: 2,
    ...more,
  });

before(async () => {
  Date.now = () => clock;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  pd = await load('/src/pages/energy/PowerDown.tsx');
  live.startEvents();
  sockets.at(-1).open();
});
const drawn = [];
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  Date.now = realNow;
  await done();
});
const as = (id, rights, child = false) => {
  system.session.value = { person: { id, name: id }, rights: { home: rights } };
  system.people.value = [{ id, name: id, child }];
};
beforeEach(() => {
  clock = NOW;
  as('u_amy', 'administer');
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'], energy: { price_per_kwh: 0.25, currency: 'EUR' } });
  const unit = (symbol, quantity, factor) => ({ symbol, quantity, factor, offset: 0 });
  format.unitTable.value = { watt: unit('W', 'power', 1), kilowatt: unit('kW', 'power', 1000), watt_hour: unit('Wh', 'energy', 1), kilowatt_hour: unit('kWh', 'energy', 1000) };
  live.devices.value = [mains];
  requests.length = 0;
});

test('the words: the baseline or when it will be known, a saving with its leaf, a rise thanked, about the same, the result to come', () => {
  assert.equal(pd.baselineText({ measured_wh: 880, estimated_wh: 40, days: 8 }), 'Usually 920 Wh in this hour.');
  const later = pd.baselineText({ days: 1, known_from: '2026-12-02T19:00:00Z' });
  assert.ok(later.startsWith('Not known yet: enough days of readings from ') && later.includes('2'), later);
  assert.equal(pd.baselineText({ days: 0 }), 'Not known yet: nothing here has readings of its energy.');
  assert.deepEqual(pd.resultText(saving({})), { text: 'Saved 310 Wh, €0.09, 32% less than usual.', leaf: true });
  assert.deepEqual(pd.resultText(saving({ result: { measured_wh: 600, estimated_wh: 10, saved_wh: 310, share: 0.3152, direction: 'less' } })), { text: 'Saved 310 Wh, 32% less than usual.', leaf: true });
  const rise = pd.resultText(saving({ result: { measured_wh: 1100, estimated_wh: 0, saved_wh: -180, share: -0.1957, direction: 'more', saved_cost: -0.05, currency: 'EUR' } }));
  assert.deepEqual(rise, { text: '1.1 kWh, usually 920 Wh. Thank you for taking part!', leaf: false });
  assert.deepEqual(pd.resultText(saving({ result: { measured_wh: 900, estimated_wh: 0, saved_wh: 20, share: 0.0217, direction: 'about' } })), { text: '900 Wh, about as much as usual. Thank you for taking part!', leaf: false });
  // Ended within the 10 minutes its rows take: the result comes; after them, none was worked out.
  clock = Date.parse('2026-11-21T19:05:00Z');
  assert.ok(pd.resultText(saving({ result: undefined })).text.startsWith('The result comes at '));
  clock = Date.parse('2026-11-21T19:30:00Z');
  assert.equal(pd.resultText(saving({ result: undefined })).text, 'No result: nothing had readings in that hour.');
  assert.ok(pd.whenOf(hour({})).includes('Saturday'), pd.whenOf(hour({})));
});

test('in every language, with the plural forms of who took part and of the minutes', async () => {
  const { setLanguage, t } = await load('/src/text/t.ts');
  const plain = (s) => s.replace(/[  ]/g, ' ');
  const cases = {
    de: [[[1, '1 Kind hat'], [3, '3 Kinder haben']], [[1, '1 Minute'], [30, '30 Minuten']], 'weniger als üblich.'],
    pl: [[[1, '1 dziecko wzięło'], [3, '3 dzieci wzięło'], [5, '5 dzieci wzięło']], [[1, '1 minuta'], [2, '2 minuty'], [30, '30 minut'], [22, '22 minuty']], 'mniej niż zwykle.'],
    it: [[[1, 'Ha partecipato 1 bambino'], [3, 'Hanno partecipato 3 bambini']], [[1, '1 minuto'], [30, '30 minuti']], 'in meno del solito.'],
  };
  try {
    for (const [lang, [team, minutes, saved]] of Object.entries(cases)) {
      servedTexts(lang);
      await setLanguage(lang);
      for (const [n, words] of team) assert.ok(plain(t('energy.pd_team', { count: n })).startsWith(words), `${lang} ${n}: ${t('energy.pd_team', { count: n })}`);
      for (const [n, words] of minutes) assert.equal(plain(t('energy.pd_minutes', { count: n })), words, `${lang} ${n}`);
      const r = pd.resultText(saving({}));
      assert.ok(plain(r.text).endsWith(saved), `${lang}: ${r.text}`);
      for (const s of [r.text, pd.baselineText(hour({}).baseline), pd.whenOf(hour({})), pd.resultText(saving({ result: { measured_wh: 1100, estimated_wh: 0, saved_wh: -180, direction: 'more' } })).text]) assert.ok(!s.includes('{'), `${lang}: ${s}`);
    }
  } finally {
    servedTexts('en');
    await setLanguage('en');
  }
});

/** The core: the power-down hour as `state` holds it, changed by its calls; anything else empty. */
function core(state) {
  answers((method, path, body) => {
    if (path.startsWith('/energy/power-down/baseline')) return { measured_wh: 600, estimated_wh: 0, days: 10 };
    if (path === '/energy/power-down/join') {
      state.hour = { ...state.hour, took_part: true, team: state.hour.team + 1 };
      return { ...state };
    }
    if (path === '/energy/power-down/stars') return state.stars ?? refused(501, 'not_implemented');
    if (path === '/energy/power-down') {
      if (method === 'DELETE') delete state.hour;
      if (method === 'POST') state.hour = hour({ start: body.start, end: new Date(Date.parse(body.start) + body.minutes * 60e3).toISOString(), minutes: body.minutes, by: 'u_amy' });
      return { ...state };
    }
    return {};
  });
}

const buttons = (at, text) => at.all((n) => n.localName === 'button' && n.textContent === text);

test('the card: the coming hour with its baseline and Call it off for who may set one; none set, Set a power-down hour', async () => {
  const state = { may_set: true, hour: hour({ by: 'u_amy', joined: [] }), last: [] };
  core(state);
  const at = await draw(h(pd.PowerDownCard, {}));
  drawn.push(at);
  await settle(200);
  assert.ok(at.textContent.includes('Power-down hour'), at.textContent);
  assert.ok(at.textContent.includes('Coming: Saturday'), at.textContent);
  assert.ok(at.textContent.includes('Usually 920 Wh in this hour.'), at.textContent);
  assert.deepEqual(
    requests.map((r) => `${r.method} ${r.path}`),
    ['GET /energy/power-down'],
  );
  buttons(at, 'Call it off')[0].click();
  await settle(200);
  assert.ok(requests.some((r) => r.method === 'DELETE' && r.path === '/energy/power-down'));
  assert.ok(!at.textContent.includes('Coming:'), at.textContent);
  assert.equal(buttons(at, 'Set a power-down hour').length, 1, at.textContent);
  // A reader who may not set one sees nothing while nothing is set or kept.
  as('u_vic', 'see');
  core({ may_set: false, last: [] });
  const none = await draw(h(pd.PowerDownCard, {}));
  drawn.push(none);
  await settle(200);
  assert.equal(none.textContent, '');
});

test('the sheet sets one: a day, a start and a length, with the baseline that window would have', async () => {
  const state = { may_set: true, last: [] };
  core(state);
  const at = await draw(h(pd.PowerDownCard, {}));
  drawn.push(at);
  await settle(200);
  buttons(at, 'Set a power-down hour')[0].click();
  await settle(200);
  const asked = requests.filter((r) => r.path.startsWith('/energy/power-down/baseline?'));
  assert.equal(asked.length, 1);
  const q = new URL(`http://x${asked[0].path}`).searchParams;
  // Today at 18:00 in London, an hour long.
  assert.equal(q.get('start'), '2026-11-24T18:00:00.000Z');
  assert.equal(q.get('minutes'), '60');
  assert.ok(at.textContent.includes('Usually 600 Wh in this hour.'), at.textContent);
  buttons(at, '90 minutes')[0].click();
  await settle(200);
  assert.equal(new URL(`http://x${requests.filter((r) => r.path.startsWith('/energy/power-down/baseline?')).at(-1).path}`).searchParams.get('minutes'), '90');
  // A start off whole 5 minutes is said and nothing is asked for it.
  const time = at.all((n) => n.localName === 'input' && n.attributes.type === 'time')[0];
  time.fire('input', { target: { value: '18:07' } });
  await settle(200);
  assert.ok(at.textContent.includes('On whole 5 minutes'), at.textContent);
  time.fire('input', { target: { value: '18:30' } });
  await settle(200);
  at.all((n) => n.localName === 'form')[0].fire('submit');
  await settle(200);
  const post = requests.find((r) => r.method === 'POST' && r.path === '/energy/power-down');
  assert.deepEqual(post.body, { start: '2026-11-24T18:30:00.000Z', minutes: 90 });
  assert.ok(at.textContent.includes('Coming: '), at.textContent);
});

test('the running hour: so far against usual by now, the power now from the live topic, and I took part for a child alone', async () => {
  clock = Date.parse('2026-11-28T18:30:00Z');
  const running = hour({ state: 'running', so_far: { measured_wh: 300, estimated_wh: 10, baseline_wh: 460, as_of: '2026-11-28T18:30:00.000Z' }, team: 1 });
  as('u_mia', 'control', true);
  const state = { may_set: false, hour: running, last: [] };
  core(state);
  const at = await draw(h(pd.PowerDownCard, {}));
  drawn.push(at);
  await settle(200);
  assert.ok(!at.textContent.includes('Power now'), `nothing before the topic says it: ${at.textContent}`);
  // The home's power now, as the topic `energy` gives it (its home use), as the home's energy card shows it.
  sockets.at(-1).say({ type: 'state', topic: 'energy', data: { at: '2026-11-28T18:29:55Z', home: { w: 640 }, measured_w: 600, estimated_w: 40, unknown_w: 0, parts: [], chargers: [], phases: [] } });
  await settle(200);
  assert.ok(at.textContent.includes('Now, until '), at.textContent);
  assert.ok(at.textContent.includes('310 Wh so far, usually 460 Wh by now.'), at.textContent);
  assert.ok(at.textContent.includes('Power now 640 W, usually about 920 W.'), at.textContent);
  const meter = at.all((n) => n.attributes.role === 'meter')[0];
  assert.equal(String(meter.attributes['aria-valuenow']), '310');
  assert.ok(at.textContent.includes('1 child took part.'), at.textContent);
  assert.ok(!at.textContent.includes('Call it off'));
  buttons(at, 'I took part')[0].click();
  await settle(200);
  assert.deepEqual(requests.find((r) => r.method === 'POST'), { method: 'POST', path: '/energy/power-down/join', body: {} });
  assert.ok(at.textContent.includes('You took part. Thank you!'), at.textContent);
  assert.ok(at.textContent.includes('2 children took part.'), at.textContent);
  // An adult who may not set one has no I took part.
  as('u_sam', 'control', false);
  core({ may_set: false, hour: running, last: [] });
  const adult = await draw(h(pd.PowerDownCard, {}));
  drawn.push(adult);
  await settle(200);
  assert.equal(buttons(adult, 'I took part').length, 0, adult.textContent);
});

test('the last results with their leaf, and the stars a saving’s setter may give', async () => {
  const last = [
    saving({ suggested_stars: 3, star_lists: [{ list: 'd_chores', name: 'Chores' }] }),
    saving({ id: 'pd_a0', start: '2026-11-14T18:00:00Z', end: '2026-11-14T19:00:00Z', result: { measured_wh: 1100, estimated_wh: 0, saved_wh: -180, share: -0.1957, direction: 'more' }, stars: undefined, team: 0 }),
  ];
  core({ may_set: true, last });
  const at = await draw(h(pd.PowerDownCard, {}));
  drawn.push(at);
  await settle(200);
  assert.ok(at.textContent.includes('The last times'), at.textContent);
  assert.ok(at.textContent.includes('Saved 310 Wh, €0.09, 32% less than usual.'), at.textContent);
  assert.ok(at.textContent.includes('1.1 kWh, usually 920 Wh. Thank you for taking part!'), at.textContent);
  const leaves = at.all((n) => n.localName === 'svg' && n.is('mark-ok'));
  assert.equal(leaves.length, 1);
  assert.ok(leaves.every((n) => n.attributes['aria-hidden'] === 'true'));
  // The stars: the suggestion, then the core's answer (not given yet: a warning, nothing changes).
  const selects = at.all((n) => n.localName === 'select');
  assert.equal(selects.length, 2);
  buttons(at, 'Give stars')[0].click();
  await settle(200);
  assert.deepEqual(requests.find((r) => r.method === 'POST'), { method: 'POST', path: '/energy/power-down/stars', body: { list: 'd_chores', stars: 3 } });
  core({ may_set: true, last, stars: { may_set: true, last: [{ ...last[0], suggested_stars: undefined, star_lists: undefined, stars: { stars: 3, at: '2026-11-21T20:00:00Z', list: 'd_chores' } }, last[1]] } });
  buttons(at, 'Give stars')[0].click();
  await settle(200);
  assert.ok(at.textContent.includes('3 stars for each child who took part'), at.textContent);
  assert.equal(buttons(at, 'Give stars').length, 0);
});

test('the Overview’s card shows while the period holds now, after tonight’s plan and the alerts, before the power hunt', async () => {
  const { CARDS } = await load('/src/energy/slots.tsx');
  const card = CARDS.find((c) => c.id === 'power_down');
  assert.ok(card);
  assert.equal(card.shows({ current: true }), true);
  assert.equal(card.shows({ current: false }), false);
  const order = (id) => CARDS.find((c) => c.id === id).order;
  assert.ok(order('plan') < card.order && order('alerts') < card.order && card.order < order('hunt'));
  // A chunk of its own: the registry holds a loader, not the card.
  assert.notEqual(card.component, pd.PowerDownCard);
});

test('an answer not of its shape is a read that failed: said with Try again, never drawn', async () => {
  answers((method, path) => (path === '/energy/power-down' ? { hour: 'nonsense' } : {}));
  const at = await draw(h(pd.PowerDownCard, {}));
  drawn.push(at);
  await settle(200);
  assert.ok(at.textContent.includes('The power-down hour could not be loaded.'), at.textContent);
  assert.equal(buttons(at, 'Try again').length, 1);
});

test('the Kids view’s line: the hour coming, then I took part for a child once it began, then said; the hour alone on a wall panel; nothing when none is set', async () => {
  const { PowerDownLine, hourOf } = await load('/src/energy/PowerDownLine.tsx');
  const coming = hour({ start: '2026-11-28T19:00:00Z', end: '2026-11-28T20:00:00Z' });
  const line = `Power-down hour ${format.time('2026-11-28T19:00:00Z')}–${format.time('2026-11-28T20:00:00Z')}`;
  as('u_mia', 'control', true);
  const state = { may_set: false, hour: coming, last: [] };
  core(state);
  const at = await draw(h(PowerDownLine, { panel: false }));
  drawn.push(at);
  await settle(200);
  assert.ok(at.textContent.includes(line), at.textContent);
  assert.equal(buttons(at, 'I took part').length, 0, 'not before it begins');
  // It runs: a child says so, with a button of the Kids view's 56 px.
  clock = Date.parse('2026-11-28T19:10:00Z');
  state.hour = { ...coming, state: 'running' };
  const running = await draw(h(PowerDownLine, { panel: false }));
  drawn.push(running);
  await settle(200);
  const [took] = buttons(running, 'I took part');
  assert.ok(took && took.is('kids-send'), running.textContent);
  took.click();
  await settle(200);
  assert.deepEqual(requests.filter((r) => r.method === 'POST').at(-1), { method: 'POST', path: '/energy/power-down/join', body: {} });
  assert.ok(running.textContent.includes(`${line} · I took part`), running.textContent);
  assert.equal(buttons(running, 'I took part').length, 0);
  // An adult, and a wall panel: the hour alone.
  as('u_sam', 'control', false);
  state.hour = { ...coming, state: 'running' };
  const adult = await draw(h(PowerDownLine, { panel: false }));
  drawn.push(adult);
  await settle(200);
  assert.ok(adult.textContent.includes(line) && !buttons(adult, 'I took part').length, adult.textContent);
  as('u_mia', 'control', true);
  const panel = await draw(h(PowerDownLine, { panel: true }));
  drawn.push(panel);
  await settle(200);
  assert.ok(panel.textContent.includes(line) && !buttons(panel, 'I took part').length, panel.textContent);
  // None set, or an answer not of its shape: nothing.
  state.hour = undefined;
  const none = await draw(h(PowerDownLine, { panel: false }));
  drawn.push(none);
  await settle(200);
  assert.equal(none.textContent, '');
  answers(() => ({ last: 'nonsense' }));
  const odd = await draw(h(PowerDownLine, { panel: false }));
  drawn.push(odd);
  await settle(200);
  assert.equal(odd.textContent, '');
  // An hour that ended whose result is not out yet is still the line's; once out, not.
  const ended = { may_set: false, last: [{ ...coming, state: 'ended' }] };
  clock = Date.parse('2026-11-28T20:05:00Z');
  assert.equal(hourOf(ended)?.id, coming.id);
  clock = Date.parse('2026-11-28T20:15:00Z');
  assert.equal(hourOf(ended), null);
});
