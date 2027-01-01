// Costs that are never wrong on screen (docs/development/ui.md, "Energy"):
// under the Energy page's totals table one line each, only when it applies, for
// devices that counted more than the home used (its grid meter's), a price device
// in another currency than the home's, hours priced at the home's fixed
// price, and the hours whose readings the statistics corrected, with plural
// forms in every language; a negative cost with its minus sign; and a price
// device's page in the price's own currency with the rate it was converted at.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, everyLanguage, load, settle } from './harness.mjs';

// The flow picture is drawn at its box's width; the test's page has none.
globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
const read = (path) => JSON.parse(readFileSync(new URL(path, import.meta.url), 'utf8'));
let live, system, format, en;

const part = (id, caps) => ({ id, capabilities: caps.map((capability) => ({ capability })) });
const mains = { id: 'd_mains', name: 'Mains meter', module: 'zigbee', kind: 'energy_meter', parts: [part('main', ['energy_meter'])] };
const plug = { id: 'd_plug', name: 'Fridge plug', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter'])] };
const prices = { id: 'd_prices', name: 'Electricity price', module: 'online', kind: 'power_grid', parts: [part('now', ['electricity_price']), part('hour_1', ['electricity_price'])] };

/** An answer of `GET /energy` for today, with what a test says of it. */
const use = (more) => ({
  from: '2026-11-26T23:00:00Z',
  to: '2026-11-27T23:00:00Z',
  currency: 'EUR',
  price: 'fixed',
  measured_wh: 4000,
  estimated_wh: 0,
  energy_cost: 1.2,
  cost: 1.2,
  days: [{ start: '2026-11-26T23:00:00Z', measured_wh: 4000, estimated_wh: 0, cost: 1.2 }],
  parts: [{ device: 'd_plug', part: 'main', wh: 4000, cost: 1.2, estimated: false }],
  unmetered: [],
  ...more,
});

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  en = (await load('/src/text/en.ts')).default;
  // The units as the core gives them (contracts/units.yaml).
  const unit = (symbol, quantity, factor) => ({ symbol, quantity, factor, offset: 0 });
  format.unitTable.value = {
    watt_hour: unit('Wh', 'energy', 1),
    kilowatt_hour: unit('kWh', 'energy', 1000),
    money_per_kilowatt_hour: unit('/kWh', 'energy_price', 1),
    hundredth_per_kilowatt_hour: unit('c/kWh', 'energy_price', 0.01),
  };
});
after(done);

beforeEach(() => {
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', energy_on: true, version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'], energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  live.devices.value = [mains, plug, prices];
});

/** The Energy page with this answer: the lines under its totals, and its whole text. */
async function page(answer) {
  answers((method, path) => {
    // The Always on card beside them: nothing known, which it says in a line of its own.
    if (path.startsWith('/energy/always-on')) return { watts: null, source: 'parts', measured_watts: 0, estimated_watts: 0, days: 0, from: answer.from, to: answer.to, parts: [] };
    // The headline above them: today with no usual known yet, in a sentence with no line of its own.
    if (path === '/energy/headline') return { day: answer.from, weekday: 4, until: answer.to, measured_wh: 0, estimated_wh: 0, usual: null, third: { kind: 'always_on', watts: null, estimated: false, before: null, at: answer.from, change: null } };
    // The power-down hour's card: none set and none that may be, which says nothing.
    if (path === '/energy/power-down') return { may_set: false, last: [] };
    if (path.startsWith('/energy')) return answer;
    if (path === '/devices') return [mains, plug, prices];
    if (path === '/places') return [];
    return {};
  });
  const { EnergyPage } = await load('/src/pages/Energy.tsx');
  const at = await draw(h(EnergyPage, {}));
  await settle();
  // "What it cost" is a chunk of its own: under load its first load can take longer than one settle, so wait for its table.
  for (let i = 0; i < 50 && !at.all((n) => n.localName === 'table').length; i++) await settle();
  const lines = at.all((n) => n.localName === 'p' && n.is('small') && n.is('muted')).map((n) => n.textContent);
  return { lines, text: at.textContent };
}

test('no line when nothing applies', async () => {
  const { lines } = await page(use({}));
  assert.deepEqual(lines, ['Measured 4 kWh']);
});

test('the total says what it holds beside electricity, and is left out where it only repeats the headline', async () => {
  const card = (text) => /All together.*?kWh/.exec(text)?.[0];
  assert.equal(card((await page(use({}))).text), undefined, 'today, electricity alone');
  const media = { water: { volume_l: 174, cost: 0.37, fixed_cost: 0.19 } };
  assert.match(card((await page(use({ fixed_cost: 0.43, cost: 2.19, media }))).text), /2\.19with water and the standing charge/);
  assert.match(card((await page(use({ cost: 2.1, media: { gas: { volume_l: 900, wh: 9000, cost: 0.9 } } }))).text), /2\.10with gasEnergy/);
  // Without a price it leads to where one is given.
  system.setSystem({ ...system.system.value, energy: undefined });
  assert.match((await page(use({ currency: undefined, cost: undefined, energy_cost: undefined }))).text, /All together/);
});

/** The home's figures from a grid meter, its rest as given. */
const grid = (rest) => ({ grid: { drawn_wh: 4000, returned_wh: 0, cost: 1.2, parts: [{ device: 'd_mains', part: 'main' }], netted: false }, home: { wh: 4000 }, rest });

test('the devices counted more than the home used, by its grid meter', async () => {
  const { lines, text } = await page(use({ ...grid({ wh: -1200, cost: -0.36, reason: 'meters_disagree' }), parts: [{ device: 'd_plug', part: 'main', wh: 5200, cost: 1.56, estimated: false, role: 'consumer' }] }));
  assert.ok(lines.includes('The devices counted 1.2 kWh more than Mains meter.'), lines.join('\n'));
  assert.ok(!text.includes('Everything else'), 'a rest below 0 Wh is not listed');
  // Below 1,000 Wh it reads in Wh, as energy reads everywhere.
  const less = await page(use({ ...grid({ wh: -500, cost: -0.15, reason: 'meters_disagree' }), parts: [{ device: 'd_plug', part: 'main', wh: 4500, cost: 1.35, estimated: false, role: 'consumer' }] }));
  assert.ok(less.lines.includes('The devices counted 500 Wh more than Mains meter.'), less.lines.join('\n'));
  // A rest above zero is everything else, and no line.
  const more = await page(use({ ...grid({ wh: 1000, cost: 0.3 }), parts: [{ device: 'd_plug', part: 'main', wh: 3000, cost: 0.9, estimated: false, role: 'consumer' }] }));
  assert.ok(more.text.includes('Everything else') && !more.lines.some((l) => l.includes('more than')), more.lines.join('\n'));
});

test('a price device in another currency is refused, and its hours are not said again', async () => {
  system.setSystem({ ...system.system.value, energy: { price_per_kwh: 0.3, currency: 'DKK' } });
  const { lines } = await page(use({ currency: 'DKK', price_refused: { device: 'd_prices', currency: 'EUR', home_currency: 'DKK' }, fixed_price_hours: 14 }));
  assert.ok(lines.includes('Prices from Electricity price are in EUR and the home’s price is in DKK, so the home’s fixed price was used.'), lines.join('\n'));
  assert.ok(!lines.some((l) => l.includes('had no price')), lines.join('\n'));
});

test('hours at the home’s fixed price are counted, in plural forms', async () => {
  for (const [n, want] of [
    [3, '3 hours had no price from Electricity price; the home’s fixed price was used.'],
    [1, '1 hour had no price from Electricity price; the home’s fixed price was used.'],
  ]) {
    const { lines } = await page(use({ price: 'hourly', price_device: 'd_prices', fixed_price_hours: n }));
    assert.ok(lines.includes(want), lines.join('\n'));
  }
  const { lines } = await page(use({ price: 'hourly', price_device: 'd_prices', fixed_price_hours: 0 }));
  assert.ok(!lines.some((l) => l.includes('had no price')), 'none when 0');
});

test('the hours the statistics corrected, a sentence for each word, none when absent', async () => {
  const flags = { spread: 2, suspect: 1, noise: 3, rebased: 1, reset: 1, too_fast: 2, older: 1, gap: 1, no_power: 4, restarted: 1, replaced: 1, brought_in: 24 };
  const { lines } = await page(use({ flags }));
  for (const want of [
    '2 hours hold energy spread across a gap.',
    '1 hour has a reading that went back and was not counted.',
    '3 hours have a meter reading a little lower, which was ignored.',
    '1 hour has a meter that stayed lower for a day; it is counted on from there.',
    '1 hour has a meter that started again from zero; its new count was counted.',
    '2 hours have a jump faster than the device can draw, which was not counted.',
    '1 hour had a reading that came too late and was left out.',
    '1 hour holds the energy of a gap longer than 7 days.',
    '4 hours had no power reading for over an hour; nothing was counted for that time.',
    '1 hour is when HomeSM started again; counting went on from what was stored.',
    '1 hour is when a meter was replaced: the old one counts the hours before it, the new one from it.',
    '24 hours come from a file brought in, from before HomeSM counted them.',
  ])
    assert.ok(lines.includes(want), `${want}\n${lines.join('\n')}`);
  // In the order of the statistics' words.
  assert.ok(lines.indexOf('3 hours have a meter reading a little lower, which was ignored.') < lines.indexOf('2 hours hold energy spread across a gap.'));
  assert.ok(lines.indexOf('1 hour is when HomeSM started again; counting went on from what was stored.') < lines.indexOf('24 hours come from a file brought in, from before HomeSM counted them.'));
  const none = await page(use({ flags: { spread: 0 } }));
  assert.ok(!none.lines.some((l) => l.includes('gap')), none.lines.join('\n'));
});

test('every line in every language, with its plural forms', () => {
  const langs = { en, ...everyLanguage() };
  const keys = ['energy.over', 'energy.price_refused', 'energy.fixed_price_hours', ...['noise', 'rebased', 'reset', 'suspect', 'too_fast', 'older', 'spread', 'gap', 'no_power', 'restarted', 'replaced', 'brought_in'].map((w) => `energy.flag_${w}`)];
  for (const [l, d] of Object.entries(langs))
    for (const k of keys) {
      assert.ok(d[k], `${l}: ${k}`);
      if (k === 'energy.over' || k === 'energy.price_refused') continue;
      const forms = Object.keys(d[k]).sort();
      assert.deepEqual(forms, [...new Intl.PluralRules(l).resolvedOptions().pluralCategories].sort(), `${l}: ${k}`);
    }
  assert.equal(langs.pl['energy.flag_spread'].few, '{count} godziny zawierają energię rozłożoną na czas przerwy w danych.');
  assert.equal(langs.it['energy.fixed_price_hours'].many, '{count} ore erano senza prezzo da {device}; è stato usato il prezzo fisso della casa.');
});

test('a negative cost shows with its minus sign', async () => {
  const { text } = await page(use({ price: 'hourly', price_device: 'd_prices', fixed_price_hours: 0, energy_cost: -0.18, cost: -0.18, days: [{ start: '2026-11-26T23:00:00Z', measured_wh: 4000, estimated_wh: 0, cost: -0.18 }], parts: [{ device: 'd_plug', part: 'main', wh: 4000, cost: -0.18, estimated: false }] }));
  const minus = format.money(-0.18, 'EUR');
  assert.match(minus, /^[-−]/);
  assert.ok(text.includes(minus), text);
});

test('a price device’s page says its prices in their currency, with the rate', async () => {
  const at = '2026-11-27T10:00:00Z';
  const put = (p, value, data) => (live.reading('d_prices', p, 'electricity_price', value).value = { device: 'd_prices', part: p, capability: 'electricity_price', value, data, at, quality: 'fresh' });
  put('now', 'price', 0.312);
  put('now', 'currency', 'DKK');
  put('now', 'exchange_rate', 7.4737);
  put('now', 'exchange_rate_day', '2026-11-26');
  put('hour_1', 'price', 0.2985);
  put('hour_1', 'starts', '2026-11-27T11:00:00Z');
  const { PriceForecast } = await load('/src/pages/Forecast.tsx');
  let page = await draw(h(PriceForecast, { device: prices }));
  assert.ok(page.textContent.includes(`${format.money(0.312, 'DKK', 4)}/kWh`), page.textContent);
  assert.ok(format.money(0.312, 'DKK', 4).includes('0.3120'));
  // The hours say their currency once, above them.
  assert.ok(page.textContent.includes('The next hours DKK/kWh') && page.textContent.includes('0.2985'), page.textContent);
  assert.ok(page.textContent.includes(`Converted at 7.4737 DKK per euro, the European Central Bank’s rate of ${format.date('2026-11-26T12:00:00Z')}.`), page.textContent);
  // A typed rate has no day; euros say no rate.
  live.reading('d_prices', 'now', 'electricity_price', 'exchange_rate_day').value = undefined;
  page = await draw(h(PriceForecast, { device: prices }));
  assert.ok(page.textContent.includes('Converted at 7.4737 DKK per euro, as given when it was set up.'), page.textContent);
  put('now', 'currency', 'EUR');
  page = await draw(h(PriceForecast, { device: prices }));
  assert.ok(page.textContent.includes(`${format.money(0.312, 'EUR', 4)}/kWh`) && !page.textContent.includes('Converted'), page.textContent);
  // Elsewhere a price reads in hundredths, as cents read before.
  assert.equal(format.quantity(0.2867, 'money_per_kilowatt_hour'), format.quantity(28.67, 'hundredth_per_kilowatt_hour'));
});

test('a price a kilowatt-hour is in pence where the home pays in pounds, in cents elsewhere', () => {
  const says = (currency) => {
    system.setSystem({ ...system.system.value, energy: { price_per_kwh: 0.2867, currency } });
    return format.quantity(0.2867, 'money_per_kilowatt_hour').replace(/\s/g, ' ');
  };
  assert.equal(says('GBP'), '28.67 p/kWh');
  assert.equal(says('EUR'), '28.67 c/kWh');
});

test('a price device the person does not see is "A device", never its id', async () => {
  system.setSystem({ ...system.system.value, energy: { price_per_kwh: 0.3, currency: 'DKK' } });
  const { lines } = await page(use({ currency: 'DKK', price_refused: { device: 'd_hidden', currency: 'EUR', home_currency: 'DKK' } }));
  assert.ok(lines.includes('Prices from A device are in EUR and the home’s price is in DKK, so the home’s fixed price was used.'), lines.join('\n'));
  assert.ok(!lines.some((l) => l.includes('d_hidden')), lines.join('\n'));
});
