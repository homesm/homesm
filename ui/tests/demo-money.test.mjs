// A demo in the visitor's country (src/demo/place.ts and money.ts, docs/development/ui.md, "The visitor's
// country"): the home pays in pounds; a visitor sees its money in their own currency and its temperatures in
// the unit read there, and what they type goes back in pounds. A visitor in Britain loads nothing for it.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { after, before, test } from 'node:test';
import { answers, done, load, modulesRead, requests, settle, sockets } from './harness.mjs';

after(done);

const storage = () => {
  const m = new Map();
  return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, String(v)), removeItem: (k) => m.delete(k) };
};
globalThis.localStorage = storage();
globalThis.sessionStorage = storage();
const clicked = [];
globalThis.addEventListener = (what, f) => what === 'click' && clicked.push(f);
globalThis.location.reload = () => undefined;

const SYSTEM = { name: 'Our house', home: 'p_home', version: '1.0', time_zone: 'UTC', setup_needed: false, build: { built: '2027-01-01' }, demo: true, demo_since: '2027-01-01T00:00:00Z', units: { temperature: 'celsius' }, energy: { currency: 'GBP' }, energy_on: true };
const RULE = {
  id: 'cheap', name: 'Washing when it is cheap', when: [{ kind: 'becomes', expr: { op: 'lt', args: [{ value: { device: 'd_price', part: 'now', capability: 'electricity_price', value: 'price' } }, { number: 0.085, unit: 'money_per_kilowatt_hour' }] } }],
  then: [{ id: 'wait', do: 'wait', for: { number: 8.5, unit: 'hundredth_per_kilowatt_hour' } }, { id: 'warm', do: 'command', args: { target: { number: 21, unit: 'celsius' } } }],
};
const ANSWERS = {
  '/automation/rules/cheap': RULE,
  '/energy': { currency: 'GBP', price: 'time_of_use', cost: 5.04, fixed_cost: 0.53, measured_wh: 22366, quarter_priced_hours: 1, grid: { cost: 2.9328, credit: 0.12, drawn_wh: 16773 }, days: [{ start: '2027-01-01T00:00:00Z', cost: 2.9328 }], solar: { saved: 1.48, used_share: 0.6 }, battery: { mix: { cost_per_kwh: 0 } } },
  '/energy/headline': { cost: 2.93, currency: 'GBP', usual: { cost: 3.15, days: 6 }, change: { energy: 0.05, cost: -0.07, direction: 'less' } },
  '/energy/budget': { currency: 'GBP', budget: { limit: 200, spent: 186.75, left: 13.25, projected: 193.23, on_track: true }, goal: { limit: 300000, spent: 205000, left: 95000, projected: 331000, on_track: false } },
  '/energy/tariffs': { currency: 'GBP', media: { electricity: { billing_day: 1, tariffs: [{ price: { kind: 'time_of_use', bands: [{ from: '23:30', to: '05:30', per_unit: 0.085 }] }, standing_charge: { amount: 0.53, per: 'day' } }] } } },
  '/energy/tariffs/presets': [{ country: 'CH', currency: 'CHF', surcharge: 0.12 }, { country: 'GB', currency: 'GBP', surcharge: 0.1 }],
  '/lists/l_1': { id: 'l_1', items: [{ id: 'i_1', text: 'Milk', price: 2.35, stars: 3 }] },
  '/notifications': [{ id: 'n_1', message: 'Washing now, at 0.085 /kWh.' }, { id: 'n_2', message: 'At this pace December will cost GBP 1,193.20 (700 kWh).' }],
  '/history/samples': { unit: 'money_per_kilowatt_hour', resolution: '1h', points: [[1798660800000, 0.265, 0.085, 0.265, ['gap']]] },
  '/history/watts': { unit: 'watt', points: [[1798660800000, 265]] },
  '/system/screen': { pages: [{ add: [{ type: 'gauge', device: 'd_price', options: { capability: 'electricity_price', value: 'price', min: 0, max: 0.4 } }, { type: 'gauge', options: { capability: 'temperature', value: 'temperature', min: 0, max: 40 } }] }] },
  '/catalogue': { capabilities: [], kinds: [], units: { units: [{ id: 'money_per_kilowatt_hour', symbol: '/kWh', quantity: 'energy_price', factor: 1, offset: 0 }, { id: 'hundredth_per_kilowatt_hour', symbol: 'c/kWh', quantity: 'energy_price', factor: 0.01, offset: 0 }, { id: 'celsius', symbol: '°C', quantity: 'temperature', factor: 1, offset: 0 }, { id: 'fahrenheit', symbol: '°F', quantity: 'temperature', factor: 5 / 9, offset: -160 / 9 }] } },
};

let client, system, texts, format;
before(async () => {
  client = await load('/src/api/client.ts');
  system = await load('/src/state/system.ts');
  texts = await load('/src/text/t.ts');
  format = await load('/src/text/format.ts');
});

/** The demo as someone opens it whose browser says `tag`, in the language it says. */
async function visitor(tag, city, language = tag.split('-')[0]) {
  navigator.language = tag;
  navigator.languages = [tag];
  localStorage.removeItem('homesm.demo.city');
  if (city) localStorage.setItem('homesm.demo.city', JSON.stringify(city));
  system.demo.value = null;
  client.useDoor(undefined);
  answers((method, path) => (path.startsWith('/automation/check') ? { problems: [] } : ANSWERS[path] ?? {}));
  await texts.setLanguage(language);
  requests.length = 0;
  await system.openSystem({ ...SYSTEM });
  // The catalogue is read once a page: here its units for each visitor.
  format.unitTable.value = Object.fromEntries((await client.request('GET', '/catalogue')).units.units.map((u) => [u.id, u]));
}
const get = (path) => client.request('GET', path);
const plain = (s) => s.replace(/\s/g, ' ');

test('a visitor in Britain loads nothing for money, and every answer is the very one the core gave', async () => {
  await visitor('en-GB');
  assert.ok(modulesRead.has('/src/demo/start.tsx'));
  for (const m of ['money', 'file']) assert.ok(!modulesRead.has(`/src/demo/${m}.ts`), m);
  assert.deepEqual(await get('/energy'), ANSWERS['/energy']);
  const answer = { currency: 'GBP', cost: 1 };
  assert.equal(system.told(answer), answer);
  assert.equal(system.system.value.energy.currency, 'GBP');
  assert.equal(system.system.value.units.temperature, 'celsius');
  assert.equal(clicked.length, 0);
});

// Whom: the browser's tag; the total, the price a kilowatt-hour and the list's price as the app writes them; what a rule's price reads.
for (const [who, tag, currency, total, night, milk, said, warm] of [
  ['German', 'de-DE', 'EUR', '5,80 €', 0.0978, '2,70 €', '9,78 c/kWh', '21 °C'],
  ['Swiss', 'de-CH', 'CHF', 'CHF 5.54', 0.0935, 'CHF 2.59', '9.35 c/kWh', '21 °C'],
  ['Polish', 'pl-PL', 'PLN', '25,20 zł', 0.425, '11,75 zł', '0,425 zł/kWh', '21 st. C'],
  ['Japanese', 'ja-JP', 'JPY', '￥1,008', 17, '￥470', '17 ￥/kWh', '21 °C'],
  ['American', 'en-US', 'USD', '$6.55', 0.1105, '$3.06', '11.05 c/kWh', '69.8 °F'],
])
  test(`a ${who} visitor sees the home's money as theirs, on Energy, on the cards and in a rule`, async () => {
    await visitor(tag);
    const { cost, currency: is, grid, price, quarter_priced_hours, measured_wh, solar } = await get('/energy');
    assert.equal(is, currency);
    assert.equal(plain(format.money(cost, is)), total);
    assert.deepEqual([price, quarter_priced_hours, measured_wh, grid.drawn_wh, solar.used_share], ['time_of_use', 1, 22366, 16773, 0.6]);
    assert.equal(system.system.value.energy.currency, currency);
    // A share stays one.
    assert.deepEqual((await get('/energy/headline')).change, { energy: 0.05, cost: -0.07, direction: 'less' });
    const { budget, goal } = await get('/energy/budget');
    assert.ok(budget.limit > 200 && budget.spent > 186.75 && budget.left > 13.25 && budget.projected > 193.23);
    assert.deepEqual(goal, ANSWERS['/energy/budget'].goal);
    const tariffs = await get('/energy/tariffs');
    assert.equal(tariffs.media.electricity.tariffs[0].price.bands[0].per_unit, night);
    assert.deepEqual(await get('/energy/tariffs/presets'), ANSWERS['/energy/tariffs/presets']);
    assert.equal(plain(format.money((await get('/lists/l_1')).items[0].price, currency)), milk);
    // The card's scale and the chart's points move with the price; another value's do not.
    const cards = (await get('/system/screen')).pages[0].add.map((c) => c.options);
    assert.ok(cards[0].max > 0.4 && cards[0].min === 0);
    assert.deepEqual([cards[1].min, cards[1].max], [0, 40]);
    const { points } = await get('/history/samples');
    assert.deepEqual([points[0][0], points[0][2], points[0][4]], [1798660800000, night, ['gap']]);
    assert.deepEqual(await get('/history/watts'), ANSWERS['/history/watts']);
    // A rule: its number reads in the unit prices are said in there, and goes back as it came.
    const rule = await get('/automation/rules/cheap');
    const { number, unit } = rule.when[0].expr.args[1];
    assert.equal(number, night);
    assert.equal(plain(format.quantity(number, unit, 1, true)), said);
    assert.equal(plain(format.quantity(rule.then[0].for.number, rule.then[0].for.unit, 1, true)), said);
    assert.equal(plain(format.quantity(21, 'celsius', 1)).replace(/(\d)°/, '$1 °'), warm);
    requests.length = 0;
    await client.request('POST', '/automation/check', rule);
    assert.deepEqual(requests.find((r) => r.path === '/automation/check').body, RULE);
    // What the home wrote.
    const [washing, pace] = (await get('/notifications')).map((n) => n.message);
    assert.equal(washing, `Washing now, at ${night} /kWh.`);
    assert.match(pace, new RegExp(`will cost ${currency} [\\d.]+ \\(700 kWh\\)\\.$`));
    assert.ok(!JSON.stringify([rule, tariffs, budget, pace]).includes('GBP'));
  });

test('a price typed in goes back as pounds that are shown as it was typed', async () => {
  const { moneyIn } = await load('/src/demo/money.ts');
  for (const currency of ['EUR', 'CHF', 'PLN', 'JPY', 'USD', 'HUF', 'KRW', 'UAH']) {
    const m = moneyIn('GBP', currency, 'en');
    for (const price of [0.05, 0.1, 0.3, 1, 12.5, 30, 250]) {
      const sent = m.back({ currency, media: { electricity: { tariffs: [{ price: { kind: 'fixed', per_unit: price } }] } } });
      assert.equal(sent.currency, 'GBP');
      const pounds = sent.media.electricity.tariffs[0].price.per_unit;
      assert.ok(pounds < price, `${currency} ${price}: ${pounds}`);
      assert.equal(m.into({ per_unit: pounds }).per_unit, m.into(m.back({ per_unit: price })).per_unit);
      if (currency !== 'JPY' && currency !== 'KRW' && currency !== 'HUF') assert.equal(m.into({ per_unit: pounds }).per_unit, price, currency);
    }
    // Every price of four decimals, and every amount in pence, comes back to itself.
    for (let i = 1; i < 6000; i += 7) assert.equal(m.back(m.into({ per_unit: i / 10_000 })).per_unit, i / 10_000);
    for (let i = 1; i < 60_000; i += 77) assert.equal(m.back(m.into({ amount: i / 100 })).amount, i / 100);
  }
  // A budget set, in euros; one in another currency than the one shown is left as it was typed.
  const m = moneyIn('GBP', 'EUR', 'de-DE');
  assert.deepEqual(m.back({ cost: 230, energy_wh: 300000 }), { cost: 200, energy_wh: 300000 });
  assert.deepEqual(m.back({ currency: 'CHF', media: { water: { tariffs: [{ price: { per_unit: 2 } }] } } }), { currency: 'CHF', media: { water: { tariffs: [{ price: { per_unit: 2 } }] } } });
  assert.equal(moneyIn('EUR', 'USD', 'en'), undefined);
});

test('events bring no pounds back', async () => {
  await visitor('de-DE');
  const { EventConnection } = await load('/src/api/events.ts');
  const heard = [];
  const conn = new EventConnection({ open() {}, message: (m) => heard.push(m), state() {}, failed() {} }, () => '');
  conn.start();
  sockets.at(-1).open();
  const say = (m) => sockets.at(-1).onmessage({ data: JSON.stringify(m) });
  say({ type: 'event', topic: 'states', data: { device: 'd_price', part: 'now', capability: 'electricity_price', value: 'price', data: 0.265 } });
  say({ type: 'event', topic: 'states', data: { device: 'd_price', part: 'now', capability: 'electricity_price', value: 'currency', data: 'GBP' } });
  say({ type: 'event', topic: 'energy', data: { today: { cost: 2.93, currency: 'GBP' }, home_w: 420 } });
  conn.stop();
  assert.deepEqual(heard.map((m) => m.data), [
    { device: 'd_price', part: 'now', capability: 'electricity_price', value: 'price', data: 0.3047 },
    { device: 'd_price', part: 'now', capability: 'electricity_price', value: 'currency', data: 'EUR' },
    { today: { cost: 3.3695, currency: 'EUR' }, home_w: 420 },
  ]);
});

test('the country is the chosen city’s first, then the browser’s, then the language’s own', async () => {
  const { country, currencyIn, fahrenheitIn } = await load('/src/demo/place.ts');
  await visitor('de-DE', { name: 'Chicago', country: 'US', latitude: 41.85, longitude: -87.65 });
  assert.equal(country(), 'US');
  assert.equal((await get('/energy')).currency, 'USD');
  assert.equal(system.system.value.units.temperature, 'fahrenheit');
  // Numbers and the clock stay the browser's own.
  assert.equal(format.num(1234.5, 1), '1.234,5');
  await visitor('en-US', undefined, 'de');
  assert.equal(country(), 'DE');
  assert.equal(system.system.value.units.temperature, 'celsius');
  await visitor('de-DE', { name: 'Nowhere', country: 'nowhere' });
  assert.equal(country(), 'DE');
  // The unit chosen in Settings wins.
  await visitor('en-US');
  assert.equal(system.system.value.units.temperature, 'fahrenheit');
  await client.request('PATCH', '/system', { name: 'Our house', units: { temperature: 'celsius' } });
  await system.readSystem().catch(() => undefined);
  system.setSystem({ ...SYSTEM });
  assert.equal(system.system.value.units.temperature, 'celsius');
  sessionStorage.removeItem('homesm.demo.kept');
  assert.deepEqual(['GB', 'IM', 'AT', 'BG', 'CZ', 'IS', 'RS', 'LI', 'TR', 'VN', 'MX', 'NG', '419', '150'].map((c) => currencyIn(c)), ['GBP', 'GBP', 'EUR', 'EUR', 'CZK', 'EUR', 'RSD', 'CHF', 'TRY', 'USD', 'MXN', 'USD', 'USD', 'EUR']);
  assert.deepEqual(['US', 'PR', 'BS', 'CA', 'GB'].map((c) => fahrenheitIn(c)), [true, true, true, false, false]);
});

test('a region chosen in Settings comes before the city and the browser, and the page is read once more for its money', async () => {
  const { country, currencyIn, fahrenheitIn } = await load('/src/demo/place.ts');
  const { chooseRegion } = await load('/src/state/region.ts');
  await visitor('de-DE', { name: 'Vienna', country: 'AT', latitude: 48.2, longitude: 16.4 });
  let loads = 0;
  location.reload = () => loads++;
  // Paid with the same money: nothing to read again.
  await chooseRegion({ country: 'FR' });
  await settle(20);
  assert.deepEqual([country(), currencyIn(), loads], ['FR', 'EUR', 0]);
  await chooseRegion({ country: 'US' });
  await settle(20);
  assert.deepEqual([country(), currencyIn(), fahrenheitIn(), loads], ['US', 'USD', true, 1]);
  assert.equal(format.num(1234.5, 1), '1,234.5', 'numbers follow it at once');
  await chooseRegion({ country: null });
  await settle(20);
  assert.equal(country(), 'AT');
});

test('every currency a country has here has its figure for a pound', async () => {
  const { currencyIn } = await load('/src/demo/place.ts');
  const { moneyIn } = await load('/src/demo/money.ts');
  const letters = [...'ABCDEFGHIJKLMNOPQRSTUVWXYZ'];
  for (const a of letters) for (const b of letters) {
    const c = currencyIn(a + b);
    assert.ok(c === 'GBP' || moneyIn('GBP', c, 'en'), c);
  }
});

test('the devices’ values that are money are the contract’s', async () => {
  const dir = new URL('../../contracts/capabilities/', import.meta.url);
  const source = readFileSync(new URL('../src/demo/money.ts', import.meta.url), 'utf8');
  for (const f of readdirSync(dir)) {
    const id = f.replace('.yaml', '');
    for (const [, value, body] of readFileSync(new URL(f, dir), 'utf8').matchAll(/^  - id: (\w+)\n((?: {4}.*\n)*)/gm)) {
      const isMoney = /^ {4}unit: (money|money_per_kilowatt_hour|hundredth_per_kilowatt_hour)$/m.test(body);
      assert.equal(source.includes(`'${id}.${value}'`), isMoney || value === 'currency', `${id}.${value}`);
    }
  }
});

test('the file of hours has the page’s money and names', async () => {
  const { turned } = await load('/src/demo/file.ts');
  const { moneyIn } = await load('/src/demo/money.ts');
  const m = moneyIn('GBP', 'PLN', 'pl-PL');
  const csv = 'start,device,device_name,part,estimated,wh,cost,price,currency,flags\r\n2027-01-01T00:00:00Z,d_1,Car charger,main,false,3373,0.2867,0.085,GBP,\r\n2027-01-01T00:00:00Z,d_2,"Lamp, ""big""",main,true,5,,,GBP,reset gap\r\n';
  assert.equal(
    turned(csv, { ...m.columns, device_name: (s) => (s === 'Car charger' ? 'Ładowarka' : s) }),
    'start,device,device_name,part,estimated,wh,cost,price,currency,flags\r\n2027-01-01T00:00:00Z,d_1,Ładowarka,main,false,3373,1.4335,0.425,PLN,\r\n2027-01-01T00:00:00Z,d_2,"Lamp, ""big""",main,true,5,,,PLN,reset gap\r\n',
  );
});
