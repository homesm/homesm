// "Save as CSV" (docs/development/ui.md, "Charts" and "Energy"): the writer
// quotes as RFC 4180 says (a comma, a quote, a line end), writes a number as
// a number with a dot decimal whatever the region, a negative one too,
// begins the file with a byte order mark and keeps a text a spreadsheet
// would take for a formula a text; under every chart the file holds exactly
// the rows its table shows, the time as the table writes it in the home's
// zone and each value in the unit its heading names; the Energy page's
// Electricity tab and its ranked list name their files by what and which
// period, made in the page with no call to the core; beside the ranked
// list's, "All hours as CSV", the core's file of the period asked; none on a
// wall panel, and a save that fails says that it could not be loaded.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Router } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { done, draw, load, requests, settle } from './harness.mjs';

// The chart is drawn at its box's width; the test's page has none, so 600 px.
globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};

const Z = 'Europe/London';
const HOUR = 3600e3;
let csv, kit, format, system, live, panelState, toasts, Chart, Electricity, RankedCard;

/** Every file the page saved: its name and its Blob, as the browser's download would get them. */
const saved = [];
const blobs = new Map();
/** Set by a test: the browser refuses to make the file. */
let refuse = false;
URL.createObjectURL = (b) => {
  if (refuse) throw new Error('no file');
  const url = `blob:test/${blobs.size}`;
  blobs.set(url, b);
  return url;
};
URL.revokeObjectURL = () => {};
const append = document.body.append.bind(document.body);
document.body.append = (n) => {
  if (n.localName === 'a' && n.download) n.click = () => saved.push({ name: n.download, blob: blobs.get(n.href) });
  append(n);
};

/** A file's text as a spreadsheet reads it, RFC 4180: its rows, each of its fields. */
function parse(text) {
  const rows = [];
  let row = [];
  let f = '';
  let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quoted) {
      if (c === '"' && text[i + 1] === '"') (f += '"'), i++;
      else if (c === '"') quoted = false;
      else f += c;
    } else if (c === '"') quoted = true;
    else if (c === ',') row.push(f), (f = '');
    else if (c === '\r' && text[i + 1] === '\n') row.push(f), rows.push(row), (row = []), (f = ''), i++;
    else f += c;
  }
  assert.ok(f === '' && row.length === 0, 'every line ends with CR LF');
  return rows;
}
/** The last file saved: its name, its text after the byte order mark (which a decoder drops, so it is read as bytes), its rows. */
async function lastFile() {
  const { name, blob } = saved.at(-1);
  const bytes = new Uint8Array(await blob.arrayBuffer());
  assert.deepEqual([...bytes.slice(0, 3)], [0xef, 0xbb, 0xbf], 'the byte order mark first');
  const text = new TextDecoder('utf-8', { ignoreBOM: true }).decode(bytes.slice(3));
  return { name, type: blob.type, text, rows: parse(text) };
}

before(async () => {
  format = await load('/src/text/format.ts');
  csv = await load('/src/kit/csv.ts');
  kit = await load('/src/pages/chartKit.ts');
  system = await load('/src/state/system.ts');
  live = await load('/src/state/live.ts');
  panelState = await load('/src/state/panel.ts');
  ({ toasts } = await load('/src/state/toasts.ts'));
  ({ Chart } = await load('/src/pages/Chart.tsx'));
  ({ Electricity } = await load('/src/energy/Electricity.tsx'));
  ({ RankedCard } = await load('/src/energy/overview.tsx'));
});
after(done);
const drawn = [];
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
beforeEach(() => {
  saved.length = 0;
  refuse = false;
  panelState.panel.value = null;
  toasts.value = [];
  format.formatPrefs.value = { timeZone: Z, temperature: 'celsius' };
  format.unitTable.value = {
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
    watt: { symbol: 'W', quantity: 'power', factor: 1, offset: 0 },
    kilowatt: { symbol: 'kW', quantity: 'power', factor: 1000, offset: 0 },
    celsius: { symbol: '°C', quantity: 'temperature', factor: 1, offset: 0 },
    fahrenheit: { symbol: '°F', quantity: 'temperature', factor: 0.5555555555555556, offset: -17.77777777777778 },
  };
});
const put = async (vnode) => {
  const at = await draw(vnode);
  drawn.push(at);
  return at;
};
const button = (at, text) => at.all((n) => n.localName === 'button' && n.textContent === text)[0];
/** Presses "Save as CSV" (or the button given), waits for the writer, which loads when first asked for, and answers the one file it saved. */
async function saveFrom(at, press = button(at, 'Save as CSV')) {
  const before = saved.length;
  press.click();
  await settle();
  assert.equal(saved.length, before + 1, 'one file saved');
  return lastFile();
}

test('a field with a comma, a quote or a line end is quoted, its quotes doubled; lines end with CR LF after the byte order mark', () => {
  assert.equal(csv.BOM, '\uFEFF');
  assert.equal(
    csv.csv([
      ['plain', 'a, b', 'say "hi"', 'two\nlines', 'cr\r\nlf', 'Nov 25, 2026, 2:00 PM–3:00 PM'],
      ['x', ''],
    ]),
    '\uFEFFplain,"a, b","say ""hi""","two\nlines","cr\r\nlf","Nov 25, 2026, 2:00 PM–3:00 PM"\r\nx,\r\n',
  );
  assert.equal(csv.csv([]), '\uFEFF', 'no rows: the mark alone');
  assert.equal(csv.csv([[null, undefined, 'x']]), '\uFEFF,,x\r\n', 'nothing is an empty field');
});

test('numbers as numbers: a dot decimal, no group separators, negative ones as they are, at most 6 decimals', () => {
  assert.equal(csv.csv([[-500, -0.25, 1234567.5, 0.1 + 0.2, -0, 1e-9, 21.123456789, Number.NaN]]), '\uFEFF-500,-0.25,1234567.5,0.3,0,0,21.123457,\r\n');
  // A region with a decimal comma and dots between thousands writes its own way on screen, never in the file.
  assert.equal(csv.csvNumber(-2000.5), '-2000.5');
  assert.equal(csv.csvNumber(1e22), '10000000000000000000000');
});

test('a text a spreadsheet would read as a formula stays text; a negative number stays a number', () => {
  assert.equal(csv.csv([['=SUM(A1:A9)', '+1', '-Lamp', '@me', '\tx', -5]]), "\uFEFF'=SUM(A1:A9),'+1,'-Lamp,'@me,'\tx,-5\r\n");
  assert.equal(csv.csv([['=a,b']]), `\uFEFF"'=a,b"\r\n`, 'quoted when it must be, after the apostrophe');
});

test("a heading with its unit, and a file's name by what and which period, in the home's zone", () => {
  assert.equal(
    csv.csv([[{ text: 'When' }, { text: 'Measured', unit: 'Wh' }, { text: 'Value', unit: '' }, { text: 'Drawn, grid', unit: 'kWh' }, { text: 'Temperature', unit: '°F' }]]),
    `${csv.BOM}When,Measured (Wh),Value,"Drawn, grid (kWh)",Temperature (°F)\r\n`,
    'no unit, no brackets; quoted as any field',
  );
  const at = (s) => Date.parse(s);
  assert.equal(csv.periodName(at('2026-11-28T00:00:00Z'), at('2026-11-29T00:00:00Z'), Z), '2026-11-28', 'a day');
  assert.equal(csv.periodName(at('2026-10-24T23:00:00Z'), at('2026-10-26T00:00:00Z'), Z), '2026-10-25', 'a day of 25 hours');
  assert.equal(csv.periodName(at('2026-11-01T00:00:00Z'), at('2026-12-01T00:00:00Z'), Z), '2026-11', 'a calendar month');
  assert.equal(csv.periodName(at('2026-01-01T00:00:00Z'), at('2027-01-01T00:00:00Z'), Z), '2026', 'a year');
  assert.equal(csv.periodName(at('2026-11-23T00:00:00Z'), at('2026-11-30T00:00:00Z'), Z), '2026-11-23_2026-11-29', 'a week: its first and last day');
  assert.equal(csv.fileWord('Energy per hour, estimates included'), 'energy-per-hour-estimates-included');
  assert.equal(csv.fileWord('Температура у вітальні'), 'температура-у-вітальні');
  assert.equal(csv.fileWord(' / '), 'chart');
  assert.equal(csv.fileName('Energy per hour', at('2026-11-28T00:00:00Z'), at('2026-11-29T00:00:00Z'), Z), 'energy-per-hour-2026-11-28.csv');
  assert.equal(csv.fileName('energy-hours', at('2026-11-28T00:00:00Z'), at('2026-11-29T00:00:00Z'), Z), 'energy-hours-2026-11-28.csv');
});

test('the Blob is UTF-8 with the byte order mark and a CSV type', async () => {
  csv.saveCsv('energy-parts', Date.parse('2026-11-28T00:00:00Z'), Date.parse('2026-11-29T00:00:00Z'), [['Gerät', 'Ünit'], ['Wärmepumpe', 1]]);
  const { blob, name } = saved.at(-1);
  assert.equal(name, 'energy-parts-2026-11-28.csv');
  assert.equal(blob.type, 'text/csv;charset=utf-8');
  const bytes = new Uint8Array(await blob.arrayBuffer());
  assert.deepEqual([...bytes.slice(0, 3)], [0xef, 0xbb, 0xbf]);
  assert.equal(new TextDecoder().decode(bytes.slice(3)), 'Gerät,Ünit\r\nWärmepumpe,1\r\n');
});

const monday = Date.parse('2026-11-23T00:00:00Z');
const week = (series) => ({ unit: 'watt_hour', periods: kit.periodsOf([monday, monday + 24 * HOUR, monday + 48 * HOUR], 'day', Z), series });
/** The table's rows as a person reads them: the period's words, then each cell. */
async function tableRows(at) {
  at.all((n) => n.is('chart-table-toggle'))[0].click();
  await settle();
  const table = at.all((n) => n.localName === 'table')[0];
  return {
    head: table.all((n) => n.localName === 'th' && n.attributes.scope === 'col').map((n) => n.textContent),
    rows: table.all((n) => n.localName === 'tr').slice(1).map((r) => r.all((c) => c.localName === 'th' || c.localName === 'td').map((c) => c.textContent)),
  };
}

test('"Save as CSV" under a chart of bars: the table\'s rows, the periods as it writes them, each value a number in Wh with the unit in the heading', async () => {
  const at = await put(
    h(Chart, {
      bars: week([
        { name: 'Drawn', values: [3000, 2000, 1000] },
        { name: 'Returned', values: [-2000, -500, null] },
      ]),
      from: monday,
      to: monday + 7 * 24 * HOUR,
      label: 'Energy per day',
      file: 'energy-days',
    }),
  );
  requests.length = 0;
  const save = button(at, 'Save as CSV');
  assert.ok(save, 'beside "Show as a table"');
  assert.equal(save.parentNode, at.all((n) => n.is('chart-table-toggle'))[0].parentNode);
  const file = await saveFrom(at, save);
  assert.deepEqual(requests, [], 'made in the page, no call');
  assert.equal(file.name, 'energy-days-2026-11-23_2026-11-29.csv');
  const table = await tableRows(at);
  assert.deepEqual(file.rows[0], ['When', 'Drawn (Wh)', 'Returned (Wh)']);
  assert.deepEqual(
    file.rows.slice(1).map((r) => r[0]),
    table.rows.map((r) => r[0]),
    "the periods as the table writes them, in the home's zone",
  );
  assert.deepEqual(
    file.rows.slice(1).map((r) => r.slice(1)),
    [
      ['3000', '-2000'],
      ['2000', '-500'],
      ['1000', ''],
    ],
  );
  assert.deepEqual(table.rows.map((r) => r.slice(1)), [['3 kWh', '-2 kWh'], ['2 kWh', '-500 Wh'], ['1 kWh', '–']], 'the table as it was');
});

test("a measured value's file: in the home's temperature unit, the average, lowest and highest, a state's words, the latest 1,000 as the table; named by the label without a name given", async () => {
  format.formatPrefs.value = { timeZone: Z, temperature: 'fahrenheit' };
  const start = Date.parse('2026-11-20T11:00:00Z');
  const temp = await put(h(Chart, { series: { unit: 'celsius', resolution: 'raw', points: [[start, 20], [start + HOUR, 21.5], [start + 2 * HOUR, null]] }, from: start, to: start + 3 * HOUR, label: 'Temperature of Hall' }));
  let file = await saveFrom(temp);
  assert.equal(file.name, 'temperature-of-hall-2026-11-20.csv');
  assert.deepEqual(file.rows.map((r) => r.slice(1)), [['Value (°F)'], ['68'], ['70.7'], ['']]);
  assert.deepEqual(file.rows.slice(1).map((r) => r[0]), (await tableRows(temp)).rows.map((r) => r[0]));
  format.formatPrefs.value = { timeZone: Z, temperature: 'celsius' };
  const stats = await put(h(Chart, { series: { unit: 'watt', resolution: '1h', points: [[start, 50, 40, 70], [start + HOUR, 1500, 1200, 1800]] }, from: start, to: start + 2 * HOUR, label: 'Power' }));
  file = await saveFrom(stats);
  assert.deepEqual(file.rows[0], ['When', 'Average (W)', 'Lowest (W)', 'Highest (W)']);
  assert.deepEqual(file.rows.slice(1).map((r) => r.slice(1)), [['50', '40', '70'], ['1500', '1200', '1800']], 'in W, as the heading says, though the table shows kW');
  assert.deepEqual(file.rows.slice(1).map((r) => r[0]), (await tableRows(stats)).rows.map((r) => r[0]));
  const band = await put(h(Chart, { series: { resolution: 'raw', points: [[start, true], [start + HOUR, false]] }, from: start, to: start + 2 * HOUR, label: 'Door', words: ['Open', 'Closed'] }));
  file = await saveFrom(band);
  assert.deepEqual(file.rows.map((r) => r.slice(1)), [['Value'], ['Open'], ['Closed']], 'words, and no unit');
  const points = Array.from({ length: 1200 }, (_, i) => [start + i * 60e3, i]);
  const long = await put(h(Chart, { series: { unit: 'watt', resolution: 'raw', points }, from: start, to: start + 1200 * 60e3, label: 'Power' }));
  file = await saveFrom(long);
  assert.equal(file.rows.length, 1001, 'the latest 1,000, as the table shows them');
  assert.deepEqual(file.rows[1].slice(1), ['200']);
  assert.deepEqual(file.rows.slice(1).map((r) => r[0]), (await tableRows(long)).rows.map((r) => r[0]));
});

test("the Electricity tab's file: energy-hours-<day> for today's hours, energy-days-<period> for a month's days", async () => {
  const today = Date.parse('2026-11-28T00:00:00Z');
  const hours = { from: new Date(today).toISOString(), to: new Date(today + 24 * HOUR).toISOString(), measured_wh: 800, estimated_wh: 0, days: [], hours: [0, 1].map((i) => ({ start: new Date(today + i * HOUR).toISOString(), measured_wh: 400, estimated_wh: 0 })), parts: [], unmetered: [] };
  let at = await put(h(Electricity, { ctx: { use: hours } }));
  let file = await saveFrom(at);
  assert.equal(file.name, 'energy-hours-2026-11-28.csv');
  assert.deepEqual(file.rows.map((r) => r.slice(1)), [['Measured (Wh)'], ['400'], ['400']]);
  const first = Date.parse('2026-11-01T00:00:00Z');
  const month = { from: new Date(first).toISOString(), to: '2026-12-01T00:00:00.000Z', measured_wh: 9000, estimated_wh: 500, days: [{ start: new Date(first).toISOString(), measured_wh: 9000, estimated_wh: 500 }], parts: [], unmetered: [] };
  at = await put(h(Electricity, { ctx: { use: month } }));
  file = await saveFrom(at);
  assert.equal(file.name, 'energy-days-2026-11.csv');
  assert.deepEqual(file.rows.map((r) => r.slice(1)), [['Measured (Wh)', 'Estimated (Wh)'], ['9000', '500']]);
});

test("the ranked list's file: each row as shown, its energy in Wh, whether estimated, its cost and currency; no cost without a price", async () => {
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'], energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  const plug = (id, name) => ({ id, name, module: 'zigbee', kind: 'plug', parts: [{ id: 'main', capabilities: [{ capability: 'energy_meter' }] }] });
  live.devices.value = [plug('d_dryer', 'Dryer, upstairs'), plug('d_lamp', 'Lamp "Moon"')];
  const use = {
    from: '2026-11-28T00:00:00Z',
    to: '2026-11-29T00:00:00Z',
    currency: 'EUR',
    measured_wh: 3000,
    estimated_wh: 120,
    days: [],
    parts: [
      { device: 'd_dryer', part: 'main', wh: 2000, cost: 0.9, estimated: false },
      { device: 'd_lamp', part: 'main', wh: 120, cost: -0.01, estimated: true, watts: 10 },
    ],
    grid: { drawn_wh: 5000, returned_wh: 0, cost: 1.5, parts: [{ device: 'd_mains', part: 'main', net: false }], netted: false },
    home: { wh: 5000 },
    rest: { wh: 2880, cost: 0.61 },
    unmetered: [],
  };
  const ctx = (u) => ({ use: u, period: 'day', query: { period: 'day' }, current: true, reload() {} });
  requests.length = 0;
  let at = await put(h(Router, { hook: memoryLocation({ path: '/energy' }).hook }, h(RankedCard, { ctx: ctx(use) })));
  const save = button(at, 'Save as CSV');
  assert.ok(save.parentNode.is('energy-actions'), 'a 44 px target');
  let file = await saveFrom(at, save);
  assert.deepEqual(requests, []);
  assert.equal(file.name, 'energy-parts-2026-11-28.csv');
  assert.match(file.text, /^Device,Energy \(Wh\),Estimated,Cost,Currency\r\n"Dryer, upstairs",2000,No,0\.9,EUR\r\n/);
  assert.deepEqual(file.rows, [
    ['Device', 'Energy (Wh)', 'Estimated', 'Cost', 'Currency'],
    ['Dryer, upstairs', '2000', 'No', '0.9', 'EUR'],
    ['Everything else', '2880', 'No', '0.61', 'EUR'],
    ['Lamp "Moon"', '120', 'Yes', '-0.01', 'EUR'],
  ]);
  // By energy, as shown.
  at.all((n) => n.attributes.role === 'radio')[1].click();
  await settle();
  file = await saveFrom(at);
  assert.deepEqual(file.rows.slice(1).map((r) => r[0]), ['Everything else', 'Dryer, upstairs', 'Lamp "Moon"']);
  at = await put(h(Router, { hook: memoryLocation({ path: '/energy' }).hook }, h(RankedCard, { ctx: ctx({ ...use, currency: undefined, grid: undefined, home: undefined, rest: undefined, parts: use.parts.map(({ cost, ...p }) => p) }) })));
  file = await saveFrom(at);
  assert.deepEqual(file.rows, [
    ['Device', 'Energy (Wh)', 'Estimated'],
    ['Dryer, upstairs', '2000', 'No'],
    ['Lamp "Moon"', '120', 'Yes'],
  ]);
});

test('on a touch screen and off it, "Save as CSV" and "Show as a table" are 44 px targets', async () => {
  const { readFileSync } = await import('node:fs');
  const chart = readFileSync(new URL('../src/pages/chart.css', import.meta.url), 'utf8');
  const energy = readFileSync(new URL('../src/energy/energy.css', import.meta.url), 'utf8');
  assert.match(chart, /\.chart-actions \.btn \{\s*min-block-size: var\(--tap\);/);
  assert.match(energy, /\.energy-actions \.btn \{\s*min-block-size: var\(--tap\);/);
});

/** The ranked list's card for today, two parts priced, its period asked of `GET /energy` with `query`. */
async function rankedCard(query = { period: 'day' }) {
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'], energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  live.devices.value = [{ id: 'd_dryer', name: 'Dryer', module: 'zigbee', kind: 'plug', parts: [{ id: 'main', capabilities: [{ capability: 'energy_meter' }] }] }];
  const use = { from: '2026-11-28T00:00:00Z', to: '2026-11-29T00:00:00Z', currency: 'EUR', measured_wh: 2000, estimated_wh: 0, days: [], parts: [{ device: 'd_dryer', part: 'main', wh: 2000, cost: 0.9, estimated: false }], unmetered: [] };
  return put(h(Router, { hook: memoryLocation({ path: '/energy' }).hook }, h(RankedCard, { ctx: { use, period: 'day', query, current: true, reload() {} } })));
}
const chartOfBars = () => put(h(Chart, { bars: week([{ name: 'Drawn', values: [3000, 2000, 1000] }]), from: monday, to: monday + 7 * 24 * HOUR, label: 'Energy per day' }));
/** The ranked list's "All hours as CSV", the core's file. */
const allHours = (at) => at.all((n) => n.localName === 'a' && n.textContent === 'All hours as CSV')[0];

test('"All hours as CSV" under the ranked list: the core\'s file of a chosen period by its dates, as GET /energy was asked, the comparison left out; no call from the page', async () => {
  const from = '2026-11-23T00:00:00.000Z';
  const to = '2026-11-30T00:00:00.000Z';
  requests.length = 0;
  const link = allHours(await rankedCard({ from, to, compare: 'previous' }));
  assert.equal(link.attributes.href, `/api/v1/energy/export?${new URLSearchParams({ from, to })}`);
  assert.equal(link.attributes.download, '');
  assert.ok(link.parentNode.is('energy-actions'), 'a 44 px target');
  assert.deepEqual(requests, [], 'the browser fetches it when pressed');
});

test('no "Save as CSV" on a wall panel: not under a chart, one opened over the panel too, nor under the ranked list, nor "All hours as CSV"; the table stays', async () => {
  panelState.panel.value = { page: '' };
  const chart = await chartOfBars();
  assert.ok(!button(chart, 'Save as CSV'), 'none under a chart');
  assert.ok(button(chart, 'Show as a table'), 'the table is for reading, on a panel too');
  const ranked = await rankedCard();
  assert.ok(!button(ranked, 'Save as CSV'), 'none under the ranked list');
  assert.ok(!allHours(ranked), "nor the core's file");
  // Off a panel, all three.
  panelState.panel.value = null;
  assert.ok(button(await chartOfBars(), 'Save as CSV'));
  const off = await rankedCard();
  assert.ok(button(off, 'Save as CSV'));
  assert.ok(allHours(off));
});

test('a save that fails says "This could not be loaded." under a chart and under the ranked list', async () => {
  refuse = true;
  for (const at of [await chartOfBars(), await rankedCard()]) {
    toasts.value = [];
    button(at, 'Save as CSV').click();
    await settle();
    assert.deepEqual(
      toasts.value.map((x) => [x.tone, x.text]),
      [['warn', 'This could not be loaded.']],
    );
  }
  assert.equal(saved.length, 0);
});
