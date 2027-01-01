// The chart kit (docs/development/ui.md, "Charts"): bars over their own
// periods, so the day still running is inside the chart; bars below zero and
// series stacked above and below it; the value axis naming its unit; time
// ticks at the home's clock across the days the clocks change; the readout
// naming each series; "Show as a table"; and the home card's hours as text a
// screen reader reads.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { Router } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, load, settle } from './harness.mjs';

// The chart is drawn at its box's width; the test's page has none, so 600 px.
globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};

let kit, Chart, format;
const Z = 'Europe/London';
const HOUR = 3600e3;

before(async () => {
  format = await load('/src/text/format.ts');
  format.formatPrefs.value = { timeZone: Z, temperature: 'celsius' };
  format.unitTable.value = {
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
    watt: { symbol: 'W', quantity: 'power', factor: 1, offset: 0 },
    kilowatt: { symbol: 'kW', quantity: 'power', factor: 1000, offset: 0 },
    celsius: { symbol: '°C', quantity: 'temperature', factor: 1, offset: 0 },
    fahrenheit: { symbol: '°F', quantity: 'temperature', factor: 0.5555555555555556, offset: -17.77777777777778 },
  };
  kit = await load('/src/pages/chartKit.ts');
  ({ Chart } = await load('/src/pages/Chart.tsx'));
});
after(done);

const num = (n, a) => Number(n.attributes[a]);
const bars = (root) => root.all((n) => n.localName === 'rect' && n.is('chart-bar'));
const zeroY = (root) => num(root.all((n) => n.is('chart-zero'))[0], 'y1');
/** The plot's right edge at the chart's 600 px: its width less the right padding. */
const RIGHT = 600 - 8;
const LEFT = 44;

test("time ticks stand at the home's clock on the day summer time ends: 06:00 is 7 hours after midnight", () => {
  // Sunday 25 October 2026 in London has 25 hours: 02:00 summer time is 01:00 again.
  const from = Date.parse('2026-10-24T23:00:00Z');
  const to = Date.parse('2026-10-26T00:00:00Z');
  const ticks = kit.timeTicks(from, to, 450, { tz: Z });
  assert.deepEqual(
    ticks.map((x) => new Date(x.at).toISOString()),
    ['2026-10-24T23:00:00.000Z', '2026-10-25T06:00:00.000Z', '2026-10-25T12:00:00.000Z', '2026-10-25T18:00:00.000Z', '2026-10-26T00:00:00.000Z'],
  );
  // Midnight names its day; the hours are the home's.
  assert.match(ticks[0].label, /25/);
  assert.match(ticks[1].label, /^0?6:00/);
  assert.match(ticks[4].label, /26/);
  // The browser's own offset plays no part: the same in New York's.
  assert.deepEqual(
    kit.timeTicks(from, to, 450, { tz: 'America/New_York' }).map((x) => new Date(x.at).toISOString()),
    ['2026-10-25T04:00:00.000Z', '2026-10-25T10:00:00.000Z', '2026-10-25T16:00:00.000Z', '2026-10-25T22:00:00.000Z'],
  );
});

test("a phone's month of day bars is named by its days, never by one month's name: every second week, from 240 px every week", () => {
  // November 2026 in London, its 30 days as bars, from the plot of a 320 px
  // phone (about 204 px) and narrower up to a 360 or 375 px phone's (about
  // 259 px) and wider. The test's region starts its weeks on Sunday.
  const from = Date.parse('2026-11-01T00:00:00Z');
  const to = Date.parse('2026-12-01T00:00:00Z');
  const labels = (width) => kit.timeTicks(from, to, width, { tz: Z, spacing: 56, least: 'day' }).map((x) => x.label);
  for (const width of [180, 190, 204, 210, 220, 224, 230, 239, 240, 259, 280, 330, 420]) {
    const said = labels(width);
    assert.ok(said.length >= 3, `${width} px: ${said}`);
    assert.ok(said.every((x) => /\d/.test(x)), `${width} px: days, not a month: ${said}`);
  }
  // Every second week where a week's ticks would stand closer than 56 px, every week where they stand farther.
  for (const width of [180, 204, 220, 239]) assert.deepEqual(labels(width), ['1 Sun', '15 Sun', '29 Sun'], `${width} px`);
  for (const width of [240, 259, 330]) assert.deepEqual(labels(width), ['1 Sun', '8 Sun', '15 Sun', '22 Sun', '29 Sun'], `${width} px`);
  // The same weeks whatever the range: the second weeks follow the calendar, not the first day shown.
  const december = kit.timeTicks(Date.parse('2026-12-01T00:00:00Z'), Date.parse('2027-01-01T00:00:00Z'), 204, { tz: Z, spacing: 56, least: 'day' });
  assert.deepEqual(december.map((x) => x.label), ['13 Sun', '27 Sun']);
  const across = kit.timeTicks(Date.parse('2026-11-08T00:00:00Z'), Date.parse('2026-12-08T00:00:00Z'), 204, { tz: Z, spacing: 56, least: 'day' });
  assert.deepEqual(across.map((x) => x.label), ['15 Sun', '29 Sun']);
  // A year of month bars still steps by months.
  const year = kit.timeTicks(Date.parse('2026-01-01T00:00:00Z'), Date.parse('2027-01-01T00:00:00Z'), 259, { tz: Z, spacing: 56, least: 'month' });
  assert.ok(year.length >= 2 && year.length <= 5, `${year.map((x) => x.label)}`);
});

test('day bars over more than a month are named by their months, never only by days every second week', () => {
  const labels = (from, to, width) => kit.timeTicks(Date.parse(from), Date.parse(to), width, { tz: Z, spacing: 56, least: 'day' }).map((x) => x.label);
  // A day's tick reads its day and weekday ("6 Sun"), a month's its month ("Oct", "Jan 2027").
  const months = (said) => said.length >= 2 && said.every((x) => !/^\d{1,2} /.test(x));
  // October and November (61 days) on a phone's plot and a wider one.
  for (const width of [259, 480]) {
    const said = labels('2026-09-30T23:00:00Z', '2026-12-01T00:00:00Z', width);
    assert.ok(months(said) && said.includes('Oct') && said.includes('Nov'), `${width} px: ${said}`);
  }
  // 1 September to 30 November (91 days) on a 600 px chart, and half a year at 900 px.
  const autumn = labels('2026-08-31T23:00:00Z', '2026-12-01T00:00:00Z', 540);
  assert.ok(months(autumn) && ['Sep', 'Oct', 'Nov'].every((m) => autumn.includes(m)), `${autumn}`);
  const half = labels('2026-06-30T23:00:00Z', '2027-01-01T00:00:00Z', 900);
  assert.ok(months(half), `${half}`);
  // A month, its clock change and all, still steps by weeks or second weeks.
  const november = labels('2026-11-01T00:00:00Z', '2026-12-01T00:00:00Z', 204);
  assert.deepEqual(november, ['1 Sun', '15 Sun', '29 Sun']);
  const october = labels('2026-09-30T23:00:00Z', '2026-11-01T00:00:00Z', 204);
  assert.ok(october.every((x) => /\d/.test(x)) && october.length >= 2, `${october}`);
});

test('the hour the clocks skip in spring has no tick, and each tick is still the hour the home reads', () => {
  // Sunday 29 March 2026 in London: 01:00 becomes 02:00.
  const from = Date.parse('2026-03-29T00:00:00Z');
  const to = Date.parse('2026-03-29T04:00:00Z');
  const ticks = kit.timeTicks(from, to, 900, { tz: Z });
  assert.deepEqual(
    ticks.map((x) => new Date(x.at).toISOString()),
    ['2026-03-29T00:00:00.000Z', '2026-03-29T01:00:00.000Z', '2026-03-29T02:00:00.000Z', '2026-03-29T03:00:00.000Z', '2026-03-29T04:00:00.000Z'],
  );
  assert.deepEqual(
    ticks.map((x) => x.label.replace(/\s*[AP]M$/, '')),
    ['12:00', '2:00', '3:00', '4:00', '5:00'],
  );
});

test("the last time tick stays inside the chart: a day ending at the home's midnight names it whole at the right edge", async () => {
  const { textWidth } = await load('/src/kit/textWidth.ts');
  const from = Date.parse('2026-11-25T00:00:00Z');
  const to = Date.parse('2026-11-26T00:00:00Z');
  const points = Array.from({ length: 25 }, (_, i) => [from + i * HOUR, 20 + (i % 5)]);
  const root = await draw(h(Chart, { series: { unit: 'celsius', resolution: 'raw', points }, from, to, label: 'Temperature' }));
  const ticks = root.all((n) => n.localName === 'text' && n.is('chart-tick') && n.attributes['text-anchor'] === 'middle');
  assert.equal(ticks.length, 5, ticks.map((n) => n.textContent).join(' | '));
  const last = ticks[ticks.length - 1];
  assert.match(last.textContent, /^0?0?12:00|^0?0:00/, 'the last tick is kept, its words whole');
  // "12:00 AM" at 11 px is about 46 px wide: its middle at least 23 px in from the chart's 600 px.
  assert.ok(num(last, 'x') <= 600 - 23, `${num(last, 'x')}`);
  for (const n of ticks) {
    const half = textWidth(n.textContent, 11) / 2;
    assert.ok(num(n, 'x') - half >= 0 && num(n, 'x') + half <= 600, `${n.textContent} at ${num(n, 'x')}`);
  }
  // A tick away from the edges stays under its own moment.
  const noon = ticks[2];
  assert.ok(Math.abs(num(noon, 'x') - (LEFT + (RIGHT - LEFT) / 2)) < 0.01);
});

test("a day bar lasts the home's day, 25 hours when the clocks go back, and a month bar its month", () => {
  const sunday = Date.parse('2026-10-24T23:00:00Z');
  assert.equal(kit.periodEnd(sunday, 'day', Z) - sunday, 25 * HOUR);
  const november = Date.parse('2026-11-01T00:00:00Z');
  assert.equal(new Date(kit.periodEnd(november, 'month', Z)).toISOString(), '2026-12-01T00:00:00.000Z');
  assert.deepEqual(
    kit.periodsOf([sunday, sunday + 25 * HOUR], 'day', Z).map((p) => (p.end - p.start) / HOUR),
    [25, 24],
  );
});

test('series stack above and below zero, each on the one before it', () => {
  const s = kit.stack(
    [
      { values: [1000, -200, null] },
      { values: [500, -300, 0] },
      { values: [-100, 400, 50] },
    ],
    3,
  );
  assert.deepEqual(s.segments[0], [[0, 1000], [-200, 0], null]);
  assert.deepEqual(s.segments[1], [[1000, 1500], [-500, -200], null]);
  assert.deepEqual(s.segments[2], [[-100, 0], [0, 400], [0, 50]]);
  assert.equal(s.min, -500);
  assert.equal(s.max, 1500);
});

/** A week from Monday 23 November 2026 in London, its days by period, today the Wednesday still running. */
const monday = Date.parse('2026-11-23T00:00:00Z');
const week = (series) => ({ unit: 'watt_hour', periods: kit.periodsOf([monday, monday + 24 * HOUR, monday + 48 * HOUR], 'day', Z), series });

test('a bar below zero hangs from the zero line, and stacked bars stand on each other', async () => {
  const root = await draw(
    h(Chart, {
      bars: week([
        { name: 'Drawn', values: [3000, 2000, 1000] },
        { name: 'Sun', values: [1000, 500, 0] },
        { name: 'Returned', values: [-2000, -500, null] },
      ]),
      from: monday,
      to: monday + 7 * 24 * HOUR,
      label: 'Energy per day',
    }),
  );
  const zero = zeroY(root);
  const rects = bars(root);
  const tone = (k) => rects.filter((r) => r.is(`tone-${k}`));
  const [drawn, sun, returned] = [tone(1), tone(2), tone(3)];
  assert.equal(drawn.length, 3);
  assert.equal(sun.length, 2, 'nothing takes no room');
  assert.equal(returned.length, 2);
  for (const r of drawn) assert.ok(Math.abs(num(r, 'y') + num(r, 'height') - zero) < 0.01, 'drawn stands on zero');
  for (let i = 0; i < 2; i++) assert.ok(Math.abs(num(sun[i], 'y') + num(sun[i], 'height') - num(drawn[i], 'y')) < 0.01, 'the sun stands on what was drawn');
  for (const r of returned) {
    assert.ok(Math.abs(num(r, 'y') - zero) < 0.01, 'returned hangs from zero');
    assert.ok(num(r, 'height') > 0);
  }
  // Monday's 2 kWh below zero is half its 4 kWh above.
  assert.ok(Math.abs(num(returned[0], 'height') * 2 - (num(drawn[0], 'height') + num(sun[0], 'height'))) < 0.01);
});

test('the day still running is inside the chart, never cut, and a history total by the hour too', async () => {
  const root = await draw(h(Chart, { bars: week([{ name: 'Energy', values: [3000, 2000, 1000] }]), from: monday, to: monday + 7 * 24 * HOUR, label: 'Energy per day' }));
  const rects = bars(root);
  for (const r of rects) assert.ok(num(r, 'x') >= LEFT && num(r, 'x') + num(r, 'width') <= RIGHT, 'inside the plot');
  // Wednesday's bar stands in the middle of Wednesday: three sevenths of the week along.
  const wed = rects[2];
  const middle = num(wed, 'x') + num(wed, 'width') / 2;
  assert.ok(Math.abs(middle - (LEFT + ((RIGHT - LEFT) * 2.5) / 7)) < 0.5, `${middle}`);
  // The last 24 hours of a meter's total: the hour now runs past the chart's "to" and is still whole.
  const now = Date.parse('2026-11-25T11:20:00Z');
  const start = Date.parse('2026-11-24T11:00:00Z');
  const points = Array.from({ length: 25 }, (_, i) => [start + i * HOUR, 100 + i]);
  const day = await draw(h(Chart, { series: { unit: 'watt_hour', resolution: '1h', points }, from: now - 24 * HOUR, to: now, label: 'Energy' }));
  const hours = bars(day);
  assert.equal(hours.length, 25);
  for (const r of hours) assert.ok(num(r, 'x') >= LEFT && num(r, 'x') + num(r, 'width') <= RIGHT + 0.01, 'inside the plot');
});

test('the value axis names its unit, in kWh for large energy and in the home’s temperature unit', async () => {
  const root = await draw(h(Chart, { bars: week([{ name: 'Energy', values: [12000, 20000, 8000] }]), from: monday, to: monday + 7 * 24 * HOUR, label: 'Energy per day' }));
  assert.equal(root.all((n) => n.is('chart-unit'))[0].textContent, 'kWh');
  const ticks = root.all((n) => n.localName === 'text' && n.is('chart-tick') && !n.is('chart-unit') && n.attributes['text-anchor'] === 'end').map((n) => n.textContent);
  assert.ok(ticks.includes('10') && ticks.includes('20'), ticks.join(' '));
  format.formatPrefs.value = { timeZone: Z, temperature: 'fahrenheit' };
  const temp = await draw(
    h(Chart, {
      series: { unit: 'celsius', resolution: 'raw', points: [[monday, 10], [monday + HOUR, 20], [monday + 2 * HOUR, 25]] },
      from: monday,
      to: monday + 3 * HOUR,
      label: 'Temperature',
    }),
  );
  format.formatPrefs.value = { timeZone: Z, temperature: 'celsius' };
  assert.equal(temp.all((n) => n.is('chart-unit'))[0].textContent, '°F');
  const f = temp.all((n) => n.localName === 'text' && n.is('chart-tick') && !n.is('chart-unit') && n.attributes['text-anchor'] === 'end').map((n) => Number(n.textContent));
  assert.ok(f.every((v) => v % 5 === 0 && v >= 45 && v <= 80), `round in °F: ${f.join(' ')}`);
});

test('energy and power read in kWh and kW from 1,000, with two decimals below 10 and one from 10', async () => {
  const q = format.quantity;
  assert.equal(q(999, 'watt_hour', 0), '999 Wh');
  assert.equal(q(1000, 'watt_hour', 0), '1 kWh');
  assert.equal(q(1600, 'watt_hour', 0), '1.6 kWh');
  assert.equal(q(6400, 'watt_hour', 0), '6.4 kWh', 'the trailing zero dropped');
  assert.equal(q(6640, 'watt_hour', 0), '6.64 kWh');
  assert.equal(q(12345, 'watt_hour', 0), '12.3 kWh');
  assert.equal(q(-2000, 'watt_hour', 0), '-2 kWh');
  assert.equal(q(2300, 'watt', 0), '2.3 kW');
  assert.equal(q(850, 'watt', 0), '850 W');
  // A day of 9,000 Wh: the axis in kWh, its ticks round in kWh.
  const root = await draw(h(Chart, { bars: week([{ name: 'Energy', values: [9000, 8000, 4000] }]), from: monday, to: monday + 7 * 24 * HOUR, label: 'Energy per day' }));
  assert.equal(root.all((n) => n.is('chart-unit'))[0].textContent, 'kWh');
  const ticks = root.all((n) => n.localName === 'text' && n.is('chart-tick') && !n.is('chart-unit') && n.attributes['text-anchor'] === 'end').map((n) => n.textContent);
  assert.ok(ticks.includes('2') && ticks.includes('8') && !ticks.includes('2,000'), ticks.join(' '));
});

test("the day bars' days are named under their middles, in the home's zone", async () => {
  const root = await draw(h(Chart, { bars: week([{ name: 'Energy', values: [3000, 2000, 1000] }]), from: monday, to: monday + 7 * 24 * HOUR, label: 'Energy per day' }));
  const labels = root.all((n) => n.localName === 'text' && n.is('chart-tick') && n.attributes['text-anchor'] === 'middle');
  const first = labels.find((n) => /23/.test(n.textContent));
  assert.ok(first, labels.map((n) => n.textContent).join(' | '));
  const rect = bars(root)[0];
  assert.ok(Math.abs(num(first, 'x') - (num(rect, 'x') + num(rect, 'width') / 2)) < 0.01);
  // Each day of the week once, those with no bar yet under their middles too, and nothing past the end.
  assert.equal(labels.length, 7, labels.map((n) => n.textContent).join(' | '));
  const day = (RIGHT - LEFT) / 7;
  labels.forEach((n, i) => assert.ok(Math.abs(num(n, 'x') - (LEFT + day * (i + 0.5))) < 0.01, n.textContent));
});

test("a chart of several series has a legend above it, each colour with its name, and energy series take the flow picture's colours", async () => {
  const root = await draw(
    h(Chart, {
      bars: week([
        { name: 'Drawn', values: [3000, 2000, 1000], tone: 'grid' },
        { name: 'Sun', values: [1000, 500, 0], tone: 'sun' },
        { name: 'Returned', values: [-2000, -500, null], tone: 'grid' },
        { name: 'Other', values: [100, 100, 100] },
      ]),
      from: monday,
      to: monday + 7 * 24 * HOUR,
      label: 'Energy per day',
    }),
  );
  const box = root.all((n) => n.is('chart'))[0];
  const legend = box.all((n) => n.localName === 'ul' && n.is('chart-legend'))[0];
  assert.ok(legend, 'a legend');
  const kids = box.childNodes.map((n) => n.localName);
  assert.ok(kids.indexOf('ul') < kids.indexOf('svg'), 'above the chart');
  const items = legend.all((n) => n.localName === 'li');
  assert.deepEqual(items.map((n) => n.textContent), ['Drawn', 'Sun', 'Returned', 'Other']);
  const swatch = (li) => li.all((n) => n.is('chart-swatch'))[0];
  assert.deepEqual(items.map((li) => ['grid', 'sun', '4'].find((k) => swatch(li).is(`tone-${k}`))), ['grid', 'sun', 'grid', '4']);
  assert.equal(swatch(items[0]).attributes['aria-hidden'], 'true');
  // The bars in the same colours: the sun's is the sun's of the picture.
  const rects = bars(root);
  assert.equal(rects.filter((r) => r.is('tone-sun')).length, 2);
  assert.equal(rects.filter((r) => r.is('tone-grid')).length, 5);
  // One series: no legend.
  const one = await draw(h(Chart, { bars: week([{ name: 'Energy', values: [3000, 2000, 1000], tone: 'home' }]), from: monday, to: monday + 7 * 24 * HOUR, label: 'Energy per day' }));
  assert.equal(one.all((n) => n.is('chart-legend')).length, 0);
  assert.ok(bars(one).every((r) => r.is('tone-home')));
  // Each of the picture's colours is a colour of the bars and of the legend, the picture's own token in both themes.
  const { readFileSync } = await import('node:fs');
  const css = readFileSync(new URL('../src/pages/chart.css', import.meta.url), 'utf8');
  const tokens = readFileSync(new URL('../src/energy/colors.css', import.meta.url), 'utf8');
  for (const tone of ['grid', 'sun', 'battery', 'car', 'home', 'rest', 'estimated']) {
    assert.match(css, new RegExp(`\\.tone-${tone}\\s*\\{\\s*--tone:\\s*var\\(--flow-${tone}\\)`), tone);
    assert.equal(tokens.match(new RegExp(`--flow-${tone}:`, 'g'))?.length, 2, `--flow-${tone} light and dark`);
  }
});

test('the readout names each series’ value at the cursor', async () => {
  const root = await draw(
    h(Chart, {
      bars: week([
        { name: 'Drawn', values: [3000, 2000, 1000] },
        { name: 'Returned', values: [-2000, -500, null] },
      ]),
      from: monday,
      to: monday + 7 * 24 * HOUR,
      label: 'Energy per day',
    }),
  );
  const svg = root.all((n) => n.localName === 'svg')[0];
  // The arrow keys move the cursor: the first press reads the last period, the next one back.
  svg.fire('keydown', { key: 'ArrowLeft' });
  await settle();
  assert.match(root.all((n) => n.is('chart-readout'))[0].textContent, /25.*: Drawn 1 kWh$/);
  svg.fire('keydown', { key: 'ArrowLeft' });
  await settle();
  const readout = root.all((n) => n.is('chart-readout'))[0].textContent;
  assert.match(readout, /24.*: Drawn 2 kWh and Returned -500 Wh$/, readout);
});

test('"Show as a table" gives the same values as a table, and hides it again', async () => {
  const root = await draw(
    h(Chart, {
      bars: week([
        { name: 'Drawn', values: [3000, 2000, 1000] },
        { name: 'Returned', values: [-2000, -500, null] },
      ]),
      from: monday,
      to: monday + 7 * 24 * HOUR,
      label: 'Energy per day',
    }),
  );
  const toggle = () => root.all((n) => n.localName === 'button' && n.is('chart-table-toggle'))[0];
  assert.equal(toggle().textContent, 'Show as a table');
  assert.equal(toggle().attributes['aria-expanded'], 'false');
  assert.equal(root.all((n) => n.localName === 'table').length, 0);
  toggle().click();
  await settle();
  assert.equal(toggle().attributes['aria-expanded'], 'true');
  const table = root.all((n) => n.localName === 'table')[0];
  assert.equal(toggle().attributes['aria-controls'], root.all((n) => n.is('chart-table-wrap'))[0].attributes.id);
  assert.deepEqual(table.all((n) => n.localName === 'th' && n.attributes.scope === 'col').map((n) => n.textContent), ['When', 'Drawn', 'Returned']);
  const rows = table.all((n) => n.localName === 'tr').slice(1).map((r) => r.all((c) => c.localName === 'td').map((c) => c.textContent));
  assert.deepEqual(rows, [['3 kWh', '-2 kWh'], ['2 kWh', '-500 Wh'], ['1 kWh', '–']]);
  assert.match(table.all((n) => n.localName === 'th' && n.attributes.scope === 'row')[0].textContent, /23/);
  toggle().click();
  await settle();
  assert.equal(toggle().textContent, 'Show as a table');
  assert.equal(root.all((n) => n.localName === 'table').length, 0);
});

test('a measured value’s table has its average, lowest and highest; a long one says it shows the latest 1,000', async () => {
  const start = Date.parse('2026-11-20T01:00:00Z');
  const stats = await draw(h(Chart, { series: { unit: 'watt', resolution: '1h', points: [[start, 50, 40, 70], [start + HOUR, 60, 55, 65]] }, from: start, to: start + 2 * HOUR, label: 'Power' }));
  stats.all((n) => n.is('chart-table-toggle'))[0].click();
  await settle();
  assert.deepEqual(stats.all((n) => n.localName === 'th' && n.attributes.scope === 'col').map((n) => n.textContent), ['When', 'Average', 'Lowest', 'Highest']);
  assert.deepEqual(stats.all((n) => n.localName === 'td').map((n) => n.textContent).slice(0, 3), ['50 W', '40 W', '70 W']);
  const points = Array.from({ length: 1200 }, (_, i) => [start + i * 60e3, i % 7]);
  const raw = await draw(h(Chart, { series: { unit: 'watt', resolution: 'raw', points }, from: start, to: start + 1200 * 60e3, label: 'Power' }));
  raw.all((n) => n.is('chart-table-toggle'))[0].click();
  await settle();
  assert.equal(raw.all((n) => n.localName === 'tr').length, 1001);
  assert.match(raw.all((n) => n.is('chart-table-wrap'))[0].textContent, /The table shows the latest 1,000 of 1,200 values\./);
});

test("the home card's hours are text a screen reader reads, each hour with its energy", async () => {
  const system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_mia', name: 'Mia' }, rights: { home: 'control' } };
  // Energy on in the home: the card shows only then.
  system.system.value = { ...system.system.peek(), energy_on: true };
  const live = await load('/src/state/live.ts');
  live.devices.value = [];
  const { EnergyCard } = await load('/src/home/cards/energy.tsx');
  const start = Date.parse('2026-11-25T09:00:00Z');
  answers((method, path) =>
    path.startsWith('/energy')
      ? {
          from: new Date(start).toISOString(),
          to: new Date(start + 3 * HOUR).toISOString(),
          measured_wh: 600,
          estimated_wh: 0,
          days: [{ start: new Date(start).toISOString(), measured_wh: 600, estimated_wh: 0 }],
          hours: [0, 1, 2].map((i) => ({ start: new Date(start + i * HOUR).toISOString(), measured_wh: 100 * (i + 1), estimated_wh: 0 })),
          parts: [],
          unmetered: [],
        }
      : {},
  );
  const root = await draw(h(EnergyCard, { card: { id: 'c1', type: 'energy' }, size: 'large' }));
  const svg = root.all((n) => n.localName === 'svg' && n.is('energy-hours'))[0];
  assert.equal(svg.attributes['aria-hidden'], 'true');
  const list = root.all((n) => n.localName === 'ul' && n.is('visually-hidden'))[0];
  assert.equal(list.attributes['aria-label'], 'Energy in each of the last 24 hours');
  const items = list.all((n) => n.localName === 'li').map((n) => n.textContent);
  assert.equal(items.length, 3);
  assert.match(items[0], /^0?9:00.*: 100 Wh$/);
  assert.match(items[2], /: 300 Wh$/);
});

test("the home card has a power now where a device of the home measures power, a home battery aside; a device's card adds its own parts, signed as they measure", async () => {
  const live = await load('/src/state/live.ts');
  const { powerParts, addedPower, homeMeasuresPower } = await load('/src/home/cards/energy.tsx');
  const part = (id, caps) => ({ id, capabilities: caps.map((capability) => ({ capability })) });
  // A Shelly Pro 3EM in three phases: the meter, and each phase's power.
  const em = { id: 'd_em', name: 'Pro 3EM', module: 'shelly', parts: [part('em_0', ['power_measurement', 'energy_meter']), ...['a', 'b', 'c'].map((p) => part(`em_0_${p}`, ['power_measurement', 'reading']))] };
  const solar = { id: 'd_pv', name: 'Inverter', module: 'sim', parts: [part('main', ['power_measurement', 'energy_meter'])] };
  const battery = { id: 'd_bat', name: 'Battery', module: 'sim', parts: [part('main', ['energy_storage', 'energy_meter', 'power_measurement'])] };
  const lamp = { id: 'd_lamp', name: 'Lamp', module: 'zigbee', parts: [part('main', ['onoff'])] };
  const helper = { id: 'd_count', name: 'Heater energy', module: 'helpers', parts: [part('main', ['power_measurement', 'energy_meter'])] };
  // The home's power now is the live topic's (tests/energy-picture.test.mjs); the card shows it where something measures power.
  assert.ok(homeMeasuresPower([lamp, em]));
  assert.ok(!homeMeasuresPower([lamp, battery, helper]), 'a home battery, an estimate and a helper measure no power of the home');
  // One device's card is its own power, signed as it measures it: all its parts that measure power, or the one it names.
  const watts = { d_em: { em_0: 3000, em_0_a: 1000, em_0_b: 1000, em_0_c: 1000 }, d_pv: { main: -2500 } };
  live.devices.value = [solar, em];
  assert.equal(addedPower(powerParts('d_pv', undefined), (m) => watts[m.device.id][m.part.id]), -2500);
  assert.equal(addedPower(powerParts('d_em', 'em_0'), (m) => watts[m.device.id][m.part.id]), 3000);
  assert.deepEqual(powerParts('d_gone', undefined), []);
});

test("the Energy page's week on its Electricity tab: each day's bar over its day, the day still running inside the chart, the axis naming its unit", async () => {
  const live = await load('/src/state/live.ts');
  // Energy on in the home: the page shows its tabs only then.
  const system = await load('/src/state/system.ts');
  system.system.value = { ...system.system.peek(), energy_on: true };
  const plug = { id: 'd_plug', name: 'Plug', module: 'zigbee', kind: 'plug', place: null, parts: [{ id: 'main', capabilities: [{ capability: 'energy_meter' }] }] };
  live.devices.value = [plug];
  const day = (i, wh) => ({ start: new Date(monday + i * 24 * HOUR).toISOString(), measured_wh: wh, estimated_wh: 0 });
  answers((method, path) => {
    if (path.startsWith('/energy'))
      return { from: new Date(monday).toISOString(), to: new Date(monday + 7 * 24 * HOUR).toISOString(), measured_wh: 21000, estimated_wh: 0, days: [day(0, 9000), day(1, 8000), day(2, 4000)], parts: [], unmetered: [] };
    if (path.startsWith('/devices')) return [plug];
    if (path.startsWith('/places') || path.startsWith('/modules')) return [];
    return {};
  });
  const { EnergyPage } = await load('/src/pages/Energy.tsx');
  const root = await draw(h(Router, { hook: memoryLocation({ path: '/energy/electricity' }).hook }, h(EnergyPage, {})));
  await settle(300);
  root.all((n) => n.localName === 'button' && n.textContent === 'This week')[0].click();
  await settle(300);
  const rects = bars(root);
  assert.equal(rects.length, 3);
  for (const r of rects) assert.ok(num(r, 'x') >= LEFT && num(r, 'x') + num(r, 'width') <= RIGHT, 'inside the plot');
  // Wednesday, today, in the middle of its day, three sevenths along the week.
  const wed = rects[2];
  assert.ok(Math.abs(num(wed, 'x') + num(wed, 'width') / 2 - (LEFT + ((RIGHT - LEFT) * 2.5) / 7)) < 0.5);
  assert.equal(root.all((n) => n.is('chart-unit'))[0].textContent, 'kWh');
  assert.ok(root.all((n) => n.is('chart-table-toggle')).length === 1);
});
