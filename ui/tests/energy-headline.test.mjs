// The headline (docs/development/ui.md, "Energy"): its sentence in each
// case (less, about, more, more with the part that used the most more, the
// usual not known yet in a week or two, without a price) and in every
// language, a usual day of the weekday in the form each sentence needs and
// the plural forms of the weeks; the three figures, money beside energy,
// each with an arrow and its change in words, about within 5 %; the leaf
// beside less only, "more" never red; read again a minute later at the
// soonest, or as a new hour begins; nothing compared for someone who sees no
// part with rows; the Overview's first card while the period holds today;
// the home's energy card from wide, without its 24 hours, a device's never.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, requests, servedTexts, settle } from './harness.mjs';

let live, system, format, sentence, figures;

const HOUR = 3600e3;
/** The clock as the page reads it: a new hour for each test, so the headline is read afresh. */
let clock = Date.parse('2026-11-26T17:40:00Z');
Date.now = () => clock;
const later = (ms = HOUR) => {
  clock += ms;
};

const part = (id, caps) => ({ id, capabilities: caps.map((capability) => ({ capability })) });
const dryer = { id: 'd_dryer', name: 'Dryer', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter'])] };

/** An answer of `GET /energy/headline`: Thursday 26 November 2026, 17:40 in London, with what a test says of it. */
const answer = (more) => ({
  day: '2026-11-26T00:00:00Z',
  weekday: 4,
  until: '2026-11-26T17:40:00Z',
  measured_wh: 6200,
  estimated_wh: 0,
  cost: 2.1,
  currency: 'EUR',
  usual: { measured_wh: 7000, estimated_wh: 0, cost: 2.4, days: 6 },
  change: { energy: -0.1143, cost: -0.125, direction: 'less' },
  third: { kind: 'always_on', watts: 84, estimated: false, before: 91, at: '2026-11-19T17:40:00Z', change: -0.0769 },
  ...more,
});
const more = { change: { energy: 0.2, cost: 0.2, direction: 'more' } };
const reason = { reason: { device: 'd_dryer', part: 'main', more_wh: 1350, more_cost: 0.34 } };
const unknown = (known_from) => ({ usual: null, change: undefined, known_from });

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  const unit = (symbol, quantity, factor) => ({ symbol, quantity, factor, offset: 0 });
  format.unitTable.value = { watt: unit('W', 'power', 1), kilowatt: unit('kW', 'power', 1000), watt_hour: unit('Wh', 'energy', 1), kilowatt_hour: unit('kWh', 'energy', 1000) };
  ({ sentence, figures } = await load('/src/pages/energy/Headline.tsx'));
});
after(done);

beforeEach(() => {
  later();
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', energy_on: true, version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'], energy: { price_per_kwh: 0.25, currency: 'EUR' } });
  live.devices.value = [dryer];
});

test('the sentence: less, about and more than a usual Thursday by this time, and what used the most more', () => {
  assert.equal(sentence(answer({})), '€2.10 so far today, less than a usual Thursday by this time.');
  assert.equal(sentence(answer({ change: { energy: 0.02, cost: 0.03, direction: 'about' } })), '€2.10 so far today, about a usual Thursday by this time.');
  assert.equal(sentence(answer(more)), '€2.10 so far today, more than a usual Thursday by this time.');
  assert.equal(sentence(answer({ ...more, ...reason })), '€2.10 so far today, more than a usual Thursday by this time, mostly Dryer.');
  // Each weekday its own text.
  assert.equal(sentence(answer({ weekday: 1 })), '€2.10 so far today, less than a usual Monday by this time.');
  assert.equal(sentence(answer({ weekday: 7 })), '€2.10 so far today, less than a usual Sunday by this time.');
});

test('without a price the energy; the usual not known yet, in a week or in two', () => {
  const free = { cost: undefined, currency: undefined };
  assert.equal(sentence(answer(free)), '6.2 kWh so far today, less than a usual Thursday by this time.');
  assert.equal(sentence(answer(unknown('2026-12-03'))), '€2.10 so far today. The usual is known after a week.');
  assert.equal(sentence(answer({ ...free, ...unknown('2026-12-10') })), '6.2 kWh so far today. The usual is known after 2 weeks.');
});

test('the three figures: cost beside energy, then always on, each with its change in words, about within 5 %', () => {
  assert.deepEqual(figures(answer({})), [
    { label: 'Cost', value: '€2.10', change: '13% less', trend: 'less' },
    { label: 'Energy', value: '6.2 kWh', change: '11% less', trend: 'less' },
    { label: 'Always on', value: '84 W', estimated: false, change: '8% less than a week ago', trend: 'less' },
  ]);
  const f = figures(answer({ change: { energy: 0.05, cost: -0.05, direction: 'about' }, third: { kind: 'always_on', watts: 46, estimated: true, before: 40, at: '2026-11-19T17:40:00Z', change: 0.15 } }));
  assert.deepEqual(
    f.map((x) => [x.change, x.trend]),
    [
      ['About usual', 'about'],
      ['About usual', 'about'],
      ['15% more than a week ago', 'more'],
    ],
  );
  assert.equal(f[2].estimated, true);
  // Not known: no change, and no cost without a price; a third figure of a kind not known is left out.
  const none = figures(answer({ ...unknown('2026-12-03'), cost: undefined, currency: undefined, third: { kind: 'sun_share' } }));
  assert.deepEqual(none, [{ label: 'Energy', value: '6.2 kWh', change: null, trend: null }]);
  assert.equal(figures(answer({ third: { kind: 'always_on', watts: null, estimated: false, before: null, at: '2026-11-19T17:40:00Z', change: null } }))[2].value, '–');
});

test('in every language: a usual day in the form the sentence needs, and the weeks’ plural forms', async () => {
  const { setLanguage } = await load('/src/text/t.ts');
  // A British browser: the amount is written the same in every language.
  navigator.language = 'en-GB';
  const cases = {
    de: ['Heute bisher €2.10, weniger als an einem üblichen Donnerstag um diese Zeit.', 'Heute bisher €2.10. Der übliche Wert ist nach einer Woche bekannt.', 'Heute bisher €2.10. Der übliche Wert ist nach 2 Wochen bekannt.'],
    pl: ['Dziś do tej pory €2.10, mniej niż w zwykły czwartek o tej porze.', 'Dziś do tej pory €2.10. Norma będzie znana po 1 tygodniu.', 'Dziś do tej pory €2.10. Norma będzie znana po 2 tygodniach.'],
    it: ["Oggi finora €2.10, meno di un giovedì normale a quest'ora.", 'Oggi finora €2.10. Il solito si conosce dopo una settimana.', 'Oggi finora €2.10. Il solito si conosce dopo 2 settimane.'],
  };
  try {
    for (const [lang, [less, week, weeks]] of Object.entries(cases)) {
      servedTexts(lang);
      await setLanguage(lang);
      // Money as the person's format writes it, whatever the language; any no-break space as a space.
      const plain = (s) => s.replace(/[  ]/g, ' ');
      assert.equal(plain(sentence(answer({}))), less, lang);
      assert.equal(plain(sentence(answer(unknown('2026-12-03')))), week, lang);
      assert.equal(plain(sentence(answer(unknown('2026-12-10')))), weeks, lang);
      assert.ok(!sentence(answer({ weekday: 3 })).includes('{'), lang);
    }
    servedTexts('pl');
    await setLanguage('pl');
    assert.ok(sentence(answer({ weekday: 3 })).includes('w zwykłą środę'));
    assert.ok(sentence(answer({ ...more, ...reason })).endsWith('głównie Dryer.'));
    servedTexts('de');
    await setLanguage('de');
    assert.ok(sentence(answer({ ...more, ...reason })).endsWith('am meisten dazu beigetragen hat Dryer.'));
    servedTexts('it');
    await setLanguage('it');
    assert.ok(sentence(answer({ ...more, ...reason })).endsWith('soprattutto per Dryer.'));
  } finally {
    servedTexts('en');
    await setLanguage('en');
  }
});

/** The leaves drawn: an SVG marked as such, hidden from a screen reader. */
const leaves = (at) => at.all((n) => n.localName === 'svg' && n.is('mark-ok'));

test('the card: the sentence, the figures in words, the leaf beside less only, more never red', async () => {
  const { Headline } = await load('/src/pages/energy/Headline.tsx');
  answers((method, path) => (path === '/energy/headline' ? answer({}) : {}));
  const less = await draw(h(Headline, {}));
  await settle();
  const text = less.textContent;
  assert.ok(text.includes('€2.10 so far today, less than a usual Thursday by this time.'), text);
  for (const s of ['Cost', '€2.10', '13% less', 'Energy', '6.2 kWh', '11% less', 'Always on', '84 W', '8% less than a week ago']) assert.ok(text.includes(s), s);
  assert.equal(leaves(less).length, 4, 'the sentence and each figure that is less');
  assert.ok(leaves(less).every((n) => n.attributes['aria-hidden'] === 'true'));

  answers((method, path) => (path === '/energy/headline' ? answer({ ...more, ...reason, change: { energy: 0.2, cost: 0.2, direction: 'more' }, third: { kind: 'always_on', watts: 84, estimated: true, before: 80, at: '2026-11-19T17:40:00Z', change: 0.05 } }) : {}));
  later();
  const up = await draw(h(Headline, {}));
  await settle();
  assert.ok(up.textContent.includes('mostly Dryer.'), up.textContent);
  assert.ok(up.textContent.includes('20% more') && up.textContent.includes('About as a week ago') && up.textContent.includes('Estimated'), up.textContent);
  assert.equal(leaves(up).length, 0);
  assert.equal(up.all((n) => /danger|warn|bad/.test(n.attributes.class ?? '')).length, 0, 'never red');

  answers(() => ({ refusedWith: 500, error: { code: 'internal', message: 'internal' } }));
  later();
  const failed = await draw(h(Headline, {}));
  await settle();
  assert.ok(failed.textContent.includes('could not be loaded'), failed.textContent);
});

test('the Overview’s first card, while the period holds today', async () => {
  const { CARDS } = await load('/src/energy/slots.tsx');
  const sorted = [...CARDS].sort((a, b) => a.order - b.order);
  assert.equal(sorted[0].id, 'headline');
  assert.ok(sorted[0].order < 10);
  assert.equal(sorted[0].shows({ current: true }), true);
  assert.equal(sorted[0].shows({ current: false }), false);
});

test('the home’s energy card says the headline from wide in place of its Today line; small, and a device’s, never', async () => {
  const { EnergyCard } = await load('/src/home/cards/energy.tsx');
  const use = { from: '2026-11-25T18:00:00Z', to: '2026-11-26T17:40:00Z', measured_wh: 6200, estimated_wh: 0, days: [{ start: '2026-11-26T00:00:00Z', measured_wh: 6200, estimated_wh: 0 }], parts: [], hidden_parts: 0, unmetered: [] };
  answers((method, path) => (path === '/energy/headline' ? answer({}) : path.startsWith('/energy') ? use : {}));
  requests.length = 0;
  const wide = await draw(h(EnergyCard, { card: { id: 'c1', type: 'energy' }, size: 'wide' }));
  await settle();
  await settle();
  assert.ok(wide.textContent.includes('less than a usual Thursday by this time'), wide.textContent);
  assert.equal(requests.filter((r) => r.path === '/energy/headline').length, 1);
  assert.ok(!wide.textContent.includes('Today'), `today's amount is said once, by the headline: ${wide.textContent}`);
  // Its 24 hours (`from` and `to`) only from large; its Today line may read the day's answer.
  const hours = () => requests.filter((r) => r.path.startsWith('/energy?') && r.path.includes('from=')).length;
  assert.equal(hours(), 0, 'its 24 hours only from large');
  later();
  const large = await draw(h(EnergyCard, { card: { id: 'c4', type: 'energy' }, size: 'large' }));
  await settle();
  await settle();
  assert.equal(hours(), 1, 'from large its 24 hours');
  assert.ok(large.textContent.includes('usual'), large.textContent);
  requests.length = 0;
  const small = await draw(h(EnergyCard, { card: { id: 'c2', type: 'energy' }, size: 'small' }));
  await settle();
  assert.ok(!small.textContent.includes('usual'), small.textContent);
  const device = await draw(h(EnergyCard, { card: { id: 'c3', type: 'energy', device: 'd_dryer' }, size: 'wide' }));
  await settle();
  assert.ok(!device.textContent.includes('usual') && device.textContent.includes('Today'), device.textContent);
  assert.equal(requests.filter((r) => r.path === '/energy/headline').length, 0);
  // The headline cannot be read: the Today line in its place, with the day's figures.
  answers((method, path) => (path === '/energy/headline' ? { refusedWith: 500, error: { code: 'internal', message: 'internal' } } : path.startsWith('/energy') ? use : {}));
  later();
  const failed = await draw(h(EnergyCard, { card: { id: 'c5', type: 'energy' }, size: 'wide' }));
  await settle();
  await settle();
  assert.ok(failed.textContent.includes('Today') && failed.textContent.includes('6.2 kWh'), failed.textContent);
  assert.ok(!failed.textContent.includes('could not be loaded'), failed.textContent);
});

test('read again a minute later at the soonest, or as a new hour begins', async () => {
  const { Headline } = await load('/src/pages/energy/Headline.tsx');
  answers((method, path) => (path === '/energy/headline' ? answer({}) : {}));
  clock = Math.ceil(clock / HOUR) * HOUR + 10 * 60e3;
  requests.length = 0;
  const asked = () => requests.filter((r) => r.path === '/energy/headline').length;
  await draw(h(Headline, { again: 1 }));
  await settle();
  later(30e3);
  await draw(h(Headline, { again: 2 }));
  await settle();
  assert.equal(asked(), 1, 'within the minute: the answer kept');
  later(60e3);
  await draw(h(Headline, { again: 3 }));
  await settle();
  assert.equal(asked(), 2, 'a minute later');
  clock = Math.ceil(clock / HOUR) * HOUR + 5e3;
  await draw(h(Headline, { again: 4 }));
  await settle();
  assert.equal(asked(), 3, 'a new hour');
});

test('nothing compared for someone who sees no part with rows of its own', () => {
  assert.equal(sentence(answer({ usual: null, change: undefined, known_from: undefined })), '€2.10 so far today.');
});
