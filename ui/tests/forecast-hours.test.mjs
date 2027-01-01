// The hours of a forecast's page (src/pages/Forecast.tsx): the next ones on
// one line, as many as fit and at least six on a phone, "All hours" with the
// rest below, a day's name where it begins, and a price's cheapest hours
// marked and said in words.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { done, draw, load, settle } from './harness.mjs';
import { layout } from './layout.mjs';

const page = layout(['forecast-line']);
let pages, format, live;
before(async () => {
  pages = await load('/src/pages/Forecast.tsx');
  format = await load('/src/text/format.ts');
  live = await load('/src/state/live.ts');
  format.formatPrefs.value = { ...format.formatPrefs.value, timeZone: 'Europe/London', clock: 'h24' };
});
after(done);
beforeEach(() => (page.room = 294));

const HOUR = 3600e3;
/** The next whole hour, and the ones after it. */
const at = (i) => new Date(Math.ceil(Date.now() / HOUR) * HOUR + i * HOUR).toISOString();
let made = 0;
/** A device of `n` hours, each with what `of(i)` says. */
function device(capability, n, of) {
  const d = { id: `d_${++made}`, name: 'Forecast', module: 'x', kind: 'weather', parts: [{ id: 'now', capabilities: [{ capability, values: Object.keys(of(0)) }] }] };
  for (let i = 0; i < n; i++) {
    d.parts.push({ id: `hour_${i + 1}`, capabilities: [{ capability, values: Object.keys(of(i)) }] });
    for (const [value, data] of Object.entries(of(i))) live.reading(d.id, `hour_${i + 1}`, capability, value).value = { quality: 'fresh', data };
  }
  return d;
}
const cells = (x) => x.all((n) => n.is('forecast-hour'));
const button = (x) => x.all((n) => n.is('forecast-all'))[0];
const priceText = (x) => x.all((n) => n.is('forecast-cheapest'))[0]?.textContent;

test('a line holds as many hours as fit, six on a phone 360 px wide', () => {
  assert.equal(pages.perLine(294, 40), 6);
  // Wide words on a phone: six all the same, the words break.
  assert.equal(pages.perLine(294, 60), 6);
  assert.equal(pages.perLine(702, 40), 14);
  assert.equal(pages.perLine(702, 60), 11);
  assert.equal(pages.perLine(20, 40), 1);
  // Every hour on the line, closer to each other, rather than one of them behind the button.
  assert.equal(pages.perLine(542, 40), 11);
  assert.equal(pages.perLine(542, 40, 12), 12);
  assert.equal(pages.perLine(542, 48, 12), 10);
});

test('the first line alone, "All hours" opens the rest and closes them again', async () => {
  const p = await draw(h(pages.PriceForecast, { device: device('electricity_price', 30, (i) => ({ starts: at(i), price: 0.1 + i / 1000 })) }));
  assert.equal(cells(p).length, 6);
  assert.equal(button(p).textContent.trim(), 'All hours');
  assert.equal(button(p).attributes['aria-expanded'], 'false');
  button(p).click();
  await settle();
  assert.equal(cells(p).length, 30);
  assert.equal(button(p).attributes['aria-expanded'], 'true');
  assert.equal(button(p).attributes['aria-controls'], p.all((n) => n.is('forecast-hours'))[0].attributes.id);
  // A day's name stands where it begins and nowhere else: 30 hours reach into one more day or two.
  const days = p.all((n) => n.is('forecast-hour-day')).length;
  const names = new Set(Array.from({ length: 30 }, (_, i) => format.dayName(at(i))));
  names.delete(format.dayName(Date.now()));
  assert.equal(days, names.size);
  button(p).click();
  await settle();
  assert.equal(cells(p).length, 6);
});

test('the line follows its width, and with room for every hour there is no button', async () => {
  const p = await draw(h(pages.SolarForecast, { device: device('solar_forecast', 9, (i) => ({ starts: at(i), power: 100 + i })) }));
  // Few hours do not grow over the line: each keeps the width it has among many.
  assert.match(p.all((n) => n.is('forecast-hours'))[0].style.gridTemplateColumns, /^repeat\(6,/);
  assert.equal(cells(p).length, 6);
  await page.resize(900);
  assert.equal(cells(p).length, 9);
  assert.equal(button(p), undefined);
});

test('the cheapest hours are marked, and said in words with their day', async () => {
  const d = device('electricity_price', 30, (i) => ({ starts: at(i), price: i === 26 || i === 27 ? 0.05 : 0.2 }));
  live.reading(d.id, 'now', 'electricity_price', 'currency').value = { quality: 'fresh', data: 'GBP' };
  const p = await draw(h(pages.PriceForecast, { device: d }));
  assert.equal(p.all((n) => n.is('is-cheapest')).length, 0);
  const said = priceText(p);
  assert.ok(said.startsWith(`Cheapest: ${format.dayName(at(26))} ${format.time(at(26))}–${format.time(at(28))}, £0.0500/kWh`), said);
  button(p).click();
  await settle();
  const marked = p.all((n) => n.is('is-cheapest'));
  assert.equal(marked.length, 2);
  // Not by colour alone.
  assert.ok(marked.every((n) => n.textContent.includes('cheapest')));
});

test('one price for every hour: none is the cheapest', async () => {
  const p = await draw(h(pages.PriceForecast, { device: device('electricity_price', 10, (i) => ({ starts: at(i), price: 0.2 })) }));
  assert.equal(priceText(p), undefined);
  assert.equal(p.all((n) => n.is('is-cheapest')).length, 0);
});

test('two stretches of cheapest hours are both said', () => {
  const day = (i) => new Date(Date.parse('2030-01-10T00:00:00Z') + i * HOUR).toISOString();
  const c = pages.cheapestOf([0.3, 0.1, 0.1, 0.3, 0.1, 0.2].map((price, i) => ({ starts: day(i), price })));
  assert.equal(c.at.size, 3);
  assert.equal(c.price, 0.1);
  assert.equal(c.when, 'Thursday 01:00–03:00 and Thursday 04:00–05:00');
});
