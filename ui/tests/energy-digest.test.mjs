// The week or the month in words (docs/development/ui.md, "Energy"): the
// line against usual (less with the leaf, about, more, the figures alone
// while the usual is not known, the energy alone without a price), the days
// away with their plural forms, the sun's share, a month against last year,
// the reasons, always on with its largest part and the suggestion, a key not
// known left out, in every language; the Overview's card for a week or a
// month only, read with the period's instant and kept once it has ended;
// one's own switches, each one tap, put back when the core refuses, and
// alone where one sets one's notifications for whoever sees an energy
// figure; and the address the line's and the letter's "Show me" open, which
// puts the page on that week or month.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Route, Router, Switch } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, load, refused, requests, servedTexts, settle } from './harness.mjs';

globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
document.documentElement.classList ??= { add() {}, remove() {} };

/** Tuesday 24 November 2026, 08:00 in London. */
const NOW = Date.parse('2026-11-24T08:00:00Z');
const realNow = Date.now;
let clock = NOW;
let live, system, format, digestText, fromSearch;

const part = (id, caps) => ({ id, capabilities: caps.map((capability) => ({ capability })) });
const plug = (id, name) => ({ id, name, module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter'])] });
const devices = [plug('d_dryer', 'Dryer'), plug('d_fridge', 'Fridge'), { id: 'd_tv', name: 'TV', module: 'zigbee', kind: 'tv', parts: [part('main', ['onoff'])] }];

/** An answer of `GET /energy/digest`: the week of 16 November, with what a test says of it. */
const week = (more) => ({
  period: 'week',
  from: '2026-11-16T00:00:00Z',
  to: '2026-11-23T00:00:00Z',
  as_of: '2026-11-23T00:00:00Z',
  measured_wh: 52000,
  estimated_wh: 400,
  cost: 14.2,
  currency: 'EUR',
  usual: { measured_wh: 57000, estimated_wh: 0, cost: 15.45, days: 6 },
  change: { energy: -0.0807, cost: -0.0809, direction: 'less' },
  away_days: 0,
  reasons: [],
  always_on: { watts: null, estimated: false },
  ...more,
});
const month = (more) =>
  week({
    period: 'month',
    from: '2026-09-30T23:00:00Z',
    to: '2026-11-01T00:00:00Z',
    as_of: '2026-11-01T00:00:00Z',
    last_year: { from: '2025-09-30T23:00:00Z', to: '2025-11-01T00:00:00Z', measured_wh: 46000, estimated_wh: 0, cost: 12.6, change: { energy: 0.12, cost: 0.127, direction: 'more' } },
    reasons: [
      { device: 'd_dryer', part: 'main', wh: 9800, usual_wh: 21800, cost_change: -3.1 },
      { device: 'd_fridge', part: 'main', wh: 6000, usual_wh: 2000, cost_change: 1 },
    ],
    always_on: { watts: 84, estimated: false, year_cost: 183.96, part: { device: 'd_fridge', part: 'main', watts: 31, how: 'power', estimated: false, year_cost: 67.89 } },
    suggestion: { key: 'off_power', device: 'd_tv', part: 'main', watts: 10, year_wh: 87600, year_cost: 21.9 },
    ...more,
  });

before(async () => {
  Date.now = () => clock;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  ({ digestText } = await load('/src/pages/energy/Digest.tsx'));
  ({ fromSearch } = await load('/src/energy/periods.ts'));
});
const drawn = [];
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  Date.now = realNow;
  await done();
});
beforeEach(() => {
  clock += 3600e3;
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'], energy: { price_per_kwh: 0.25, currency: 'EUR' } });
  const unit = (symbol, quantity, factor) => ({ symbol, quantity, factor, offset: 0 });
  format.unitTable.value = { watt: unit('W', 'power', 1), kilowatt: unit('kW', 'power', 1000), watt_hour: unit('Wh', 'energy', 1), kilowatt_hour: unit('kWh', 'energy', 1000) };
  live.devices.value = devices;
  requests.length = 0;
});

test('the line: less with the leaf, about, more, the usual not known yet, and the energy alone without a price', () => {
  assert.deepEqual(digestText(week({})), { line: '€14.20 (52.4 kWh), 8% less than usual.', less: true, lines: [] });
  assert.equal(digestText(week({ change: { energy: 0.03, cost: 0.02, direction: 'about' } })).line, '€14.20 (52.4 kWh), about usual.');
  const up = digestText(week({ change: { energy: 0.25, cost: 0.26, direction: 'more' } }));
  assert.equal(up.line, '€14.20 (52.4 kWh), 26% more than usual.');
  assert.equal(up.less, false);
  assert.equal(digestText(week({ usual: { measured_wh: 0, estimated_wh: 0, days: 2 }, change: { energy: null, cost: null, direction: 'more' } })).line, '€14.20 (52.4 kWh), more than usual.');
  const alone = digestText(week({ usual: null, change: undefined }));
  assert.deepEqual(alone, { line: '€14.20 (52.4 kWh)', less: false, lines: ['Not compared yet: the usual is known after two weeks of readings.'] });
  const free = digestText(week({ cost: undefined, currency: undefined, change: { energy: -0.0807, direction: 'less' } }));
  assert.equal(free.line, '52.4 kWh, 8% less than usual.');
});

test('the lines under it: the days away, the sun, last year, each reason, always on with its largest part, the suggestion', () => {
  assert.deepEqual(digestText(month({ away_days: 3, sun_share: 0.41 })).lines, [
    '3 days away or on holiday this month: using less then is expected.',
    'The sun covered 41%.',
    '13% more than the same month last year.',
    'Dryer used 12 kWh less than usual (€3.10).',
    'Fridge used 4 kWh more than usual (€1.00).',
    'Always on: 84 W, about €184 a year. The most of it: Fridge, 31 W.',
    'TV draws 10 W while off: about €21.90 a year.',
  ]);
  assert.equal(digestText(week({ away_days: 1 })).lines[0], '1 day away or on holiday this week: using less then is expected.');
  // Without a price: energy everywhere; a suggestion of a key not known is left out.
  const free = digestText(
    month({ cost: undefined, currency: undefined, reasons: [{ device: 'd_dryer', part: 'main', wh: 9800, usual_wh: 21800 }], always_on: { watts: 4.5, estimated: true }, suggestion: { key: 'unplug', device: 'd_tv', part: 'main', watts: 10, year_wh: 87600 } }),
  );
  assert.deepEqual(free.lines.slice(1), ['Dryer used 12 kWh less than usual.', 'Always on: 4.5 W.']);
  const always = digestText(month({ suggestion: { key: 'always_on', device: 'd_fridge', part: 'main', watts: 31, year_wh: 271560 }, currency: undefined, cost: undefined }));
  assert.equal(always.lines.at(-1), 'Fridge draws at least 31 W all the time: about 271.6 kWh a year.');
  // A name the person does not know is the device's id.
  assert.ok(digestText(month({ reasons: [{ device: 'd_gone', part: 'main', wh: 100, usual_wh: 9000 }] })).lines.some((s) => s.startsWith('d_gone used')));
});

test('in every language, with the plural forms of the days away', async () => {
  const { setLanguage } = await load('/src/text/t.ts');
  const plain = (s) => s.replace(/[  ]/g, ' ');
  const cases = {
    de: ['weniger als üblich.', [[1, '1 Tag diese Woche im Urlaub'], [3, '3 Tage diese Woche im Urlaub']], 'hat 12 kWh weniger als üblich verbraucht'],
    pl: ['mniej niż zwykle.', [[1, 'W tym tygodniu 1 dzień poza domem'], [2, 'W tym tygodniu 2 dni poza domem'], [5, 'W tym tygodniu 5 dni poza domem']], 'Dryer: zużycie o 12 kWh mniejsze niż zwykle'],
    it: ['in meno del solito.', [[1, '1 giorno fuori o in vacanza questa settimana'], [3, '3 giorni fuori o in vacanza questa settimana']], 'Dryer ha usato 12 kWh in meno del solito'],
  };
  try {
    for (const [lang, [line, days, reason]] of Object.entries(cases)) {
      servedTexts(lang);
      await setLanguage(lang);
      assert.ok(plain(digestText(week({})).line).endsWith(line), `${lang}: ${digestText(week({})).line}`);
      for (const [n, words] of days) assert.ok(plain(digestText(week({ away_days: n })).lines[0]).startsWith(words), `${lang} ${n}: ${digestText(week({ away_days: n })).lines[0]}`);
      const all = digestText(month({ away_days: 2, sun_share: 0.4 }));
      assert.ok(all.lines.some((s) => plain(s).includes(reason)), `${lang}: ${all.lines}`);
      for (const s of [all.line, ...all.lines]) assert.ok(!s.includes('{'), `${lang}: ${s}`);
    }
  } finally {
    servedTexts('en');
    await setLanguage('en');
  }
});

/** The core: the digest by its query, one's switches, anything else empty. */
function core(over = {}) {
  const mine = { weekly: true, monthly: true };
  answers((method, path, body) => {
    if (path.startsWith('/energy/digest/mine')) {
      if (method === 'PUT') {
        if (over.refuse) return refused(500, 'internal');
        Object.assign(mine, body);
      }
      return { ...mine };
    }
    if (path.startsWith('/energy/digest')) {
      const q = new URL(`http://x${path}`).searchParams;
      return q.get('period') === 'month' ? month({}) : week({});
    }
    if (path.startsWith('/energy')) return { from: '', to: '', measured_wh: 0, estimated_wh: 0, days: [], parts: [], hidden_parts: 0, unmetered: [] };
    if (path === '/devices') return devices;
    return {};
  });
}

const leaves = (at) => at.all((n) => n.localName === 'svg' && n.is('mark-ok'));
const switches = (at) => at.all((n) => n.attributes.role === 'switch');

test('the card for a week or a month: the line with its leaf, the lines, one’s switches; read with the period’s instant and kept once it ended', async () => {
  const { DigestCard } = await load('/src/pages/energy/Digest.tsx');
  core();
  const ctx = { period: 'week', query: { period: 'week', at: '2026-11-18T12:00:00.000Z' }, current: false, use: {}, reload() {} };
  const at = await draw(h(DigestCard, { ctx }));
  drawn.push(at);
  await settle(200);
  assert.ok(at.textContent.includes('This week in words'), at.textContent);
  assert.ok(at.textContent.includes('€14.20 (52.4 kWh), 8% less than usual.'), at.textContent);
  assert.equal(leaves(at).length, 1);
  assert.ok(leaves(at).every((n) => n.attributes['aria-hidden'] === 'true'));
  assert.ok(at.textContent.includes('Weekly line in Chat') && at.textContent.includes('Monthly letter'), at.textContent);
  const asked = requests.filter((r) => r.path.startsWith('/energy/digest?'));
  assert.equal(asked.length, 1);
  const q = new URL(`http://x${asked[0].path}`).searchParams;
  assert.equal(q.get('period'), 'week');
  assert.equal(q.get('at'), '2026-11-18T12:00:00.000Z');
  // An ended period is kept: drawn again, it is not read again.
  const again = await draw(h(DigestCard, { ctx }));
  drawn.push(again);
  await settle(200);
  assert.equal(requests.filter((r) => r.path.startsWith('/energy/digest?')).length, 1);
  // The month that runs: asked at now.
  requests.length = 0;
  const now = await draw(h(DigestCard, { ctx: { period: 'month', query: { period: 'month' }, current: true, use: {}, reload() {} } }));
  drawn.push(now);
  await settle(200);
  assert.ok(now.textContent.includes('This month in words'), now.textContent);
  const m = new URL(`http://x${requests.find((r) => r.path.startsWith('/energy/digest?')).path}`).searchParams;
  assert.equal(Date.parse(m.get('at')), clock);
});

test('answers not of their shape are reads that failed: the digest says so, the switches are not drawn', async () => {
  const { Digest } = await load('/src/pages/energy/Digest.tsx');
  answers((method, path) => (path.startsWith('/energy/digest/mine') ? { weekly: 'yes' } : path.startsWith('/energy/digest') ? { period: 'week', reasons: 'none' } : {}));
  const at = await draw(h(Digest, { period: 'week', at: '2026-11-11T12:00:00.000Z' }));
  drawn.push(at);
  await settle(200);
  assert.ok(at.textContent.includes('could not be'), at.textContent);
  assert.equal(switches(at).length, 0);
});

test('one’s own switches, one tap each, put back when the core refuses; alone beside one’s channels for whoever sees an energy figure', async () => {
  const { Digest, DigestSwitchesCard } = await load('/src/pages/energy/Digest.tsx');
  core();
  const at = await draw(h(Digest, { period: 'week', at: '2026-11-18T12:00:00.000Z' }));
  drawn.push(at);
  await settle(200);
  const [weekly, monthly] = switches(at);
  assert.equal(String(weekly.attributes['aria-checked']), 'true');
  weekly.click();
  await settle(150);
  const put = requests.filter((r) => r.method === 'PUT' && r.path === '/energy/digest/mine');
  assert.deepEqual(put.map((r) => r.body), [{ weekly: false }]);
  assert.equal(String(switches(at)[0].attributes['aria-checked']), 'false');
  core({ refuse: true });
  switches(at)[1].click();
  await settle(150);
  assert.equal(String(switches(at)[1].attributes['aria-checked']), 'true', 'put back');
  assert.ok(monthly);
  // Alone: for whoever sees a device with an energy figure, none for whoever sees none.
  core();
  const alone = await draw(h(DigestSwitchesCard, {}));
  drawn.push(alone);
  await settle(150);
  assert.ok(alone.textContent.includes('Energy in words') && switches(alone).length === 2, alone.textContent);
  live.devices.value = [{ id: 'd_motion', name: 'Hall motion', module: 'zigbee', kind: 'motion_sensor', parts: [part('main', ['motion'])] }];
  const none = await draw(h(DigestSwitchesCard, {}));
  drawn.push(none);
  await settle(150);
  assert.equal(none.textContent, '');
});

test('the Overview’s card shows for a week or a month only, between the headline and the totals', async () => {
  const { CARDS } = await load('/src/energy/slots.tsx');
  const card = CARDS.find((c) => c.id === 'digest');
  assert.ok(card);
  for (const [period, shows] of [['day', false], ['week', true], ['month', true], ['year', false], ['chosen', false]]) assert.equal(card.shows({ period }), shows, period);
  const order = (id) => CARDS.find((c) => c.id === id).order;
  assert.ok(order('headline') < card.order && card.order < order('totals'));
});

test('the address of "Show me" names a week or a month: the page opens on it, never past now', async () => {
  assert.deepEqual(fromSearch('?period=week&day=2026-11-16', NOW, 'Europe/London'), { period: 'week', anchor: '2026-11-16' });
  assert.deepEqual(fromSearch('period=month&day=2026-11-01', NOW, 'Europe/London'), { period: 'month', anchor: null }, 'this month');
  assert.equal(fromSearch('?period=week&day=2026-12-07', NOW, 'Europe/London'), null, 'after now');
  assert.equal(fromSearch('?period=fortnight&day=2026-11-16', NOW, 'Europe/London'), null);
  assert.equal(fromSearch('?period=week&day=16.11.2026', NOW, 'Europe/London'), null);
  assert.equal(fromSearch('', NOW, 'Europe/London'), null);

  const { EnergyPage } = await load('/src/pages/Energy.tsx');
  core();
  const loc = memoryLocation({ path: '/energy?period=week&day=2026-11-16', record: true });
  const at = await draw(h(Router, { hook: loc.hook, searchHook: loc.searchHook }, h(Switch, null, h(Route, { path: '/energy', component: EnergyPage }))));
  drawn.push(at);
  await settle(400);
  const asked = requests.filter((r) => /^\/energy\?/.test(r.path)).map((r) => new URL(`http://x${r.path}`).searchParams);
  assert.equal(asked.length, 1, 'read once, on that week');
  assert.equal(asked[0].get('period'), 'week');
  const day = Date.parse(asked[0].get('at'));
  assert.ok(day >= Date.parse('2026-11-16T00:00:00Z') && day < Date.parse('2026-11-23T00:00:00Z'), asked[0].get('at'));
  assert.ok(at.textContent.includes('Week of Nov 16'), at.textContent);
  // While it is open, another address moves it.
  requests.length = 0;
  loc.navigate('/energy?period=month&day=2026-10-01');
  await settle(400);
  const moved = requests.filter((r) => /^\/energy\?/.test(r.path)).map((r) => new URL(`http://x${r.path}`).searchParams);
  assert.equal(moved.at(-1)?.get('period'), 'month');
  assert.ok(at.textContent.includes('October 2026'), at.textContent);
});
