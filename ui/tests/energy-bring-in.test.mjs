// Settings › Energy › Bring in history (docs/development/ui.md, "Energy"),
// with the core's answers played by the test (its route comes with T1's part
// 2): a quarter-hour file's preview in plain words, sent with its type; a
// wrong guess put right sending the preview again; Bring in only without a
// problem, then preview=false; what was left out named by why; a file over
// 16 MiB refused before it is sent; another file being read (409 in_use);
// Take them out again only after a question naming the part, then the preview
// read again; the part only for whoever may configure the home; nothing of it
// in the first load. And: a refusal said at the field it names beside the
// last preview's corrections, Try again where it may pass later; the column
// sent by its number; UTC offered; only the newest answer shown, nothing
// changed while a file is written; the file field emptied after each pick; a
// grid meter an energy-from-power helper counts sent as the helper; a 401
// and hours that ended taken as every request takes them. And: a file's
// statistics, listed with several_statistics, offered as a choice, a field to
// type another beside a full list; the meter's line that a supplier's or grid
// operator's file belongs on the grid meter.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Route, Router, Switch } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, load, refused, requests, settle } from './harness.mjs';

globalThis.ResizeObserver ??= class {
  observe() {}
  disconnect() {}
};
document.documentElement.classList ??= { add() {}, remove() {} };

const Z = 'Europe/London';
let live, system, format, menu, dialog, client, EnergySetupSection, SettingsPage;

const part = (id, caps) => ({ id, capabilities: caps.map((capability) => ({ capability })) });
const mains = { id: 'd_mains', name: 'Mains meter', module: 'zigbee', kind: 'power_meter', home: 'p_home', parts: [part('main', ['energy_meter'])] };
const plug = { id: 'd_plug', name: 'Fridge plug', module: 'zigbee', kind: 'plug', home: 'p_home', parts: [part('main', ['onoff', 'energy_meter'])] };
const METER = ['grid', 'solar', 'battery', 'charger', 'consumer', 'home'];
let roles;
const ROLES = {
  parts: [
    { device: 'd_mains', part: 'main', role: 'grid', source: 'set', fits: METER, invert: false, excluded: false, net: false },
    { device: 'd_plug', part: 'main', role: 'consumer', source: 'default', fits: METER, invert: false, excluded: false, net: false },
  ],
  questions: [],
  unassigned: [],
  settings: { phases_apart: false },
};
const home = { name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'], energy: { price_per_kwh: 0.3, currency: 'EUR' } };
const configure = { person: { id: 'u_cy', name: 'Cy' }, rights: { home: 'configure' } };
const member = { person: { id: 'u_bo', name: 'Bo' }, rights: { home: 'control' } };

const none = { stored: 0, out_of_range: 0, unreadable: 0, resets: 0, gaps: 0, other: 0, lines: [] };
/** A German grid operator's quarter-hour file of 2025, as the core reads it. */
const quarter = (more) => ({
  format: 'supplier_csv',
  separator: 'semicolon',
  decimal: 'comma',
  unit: 'kilowatt_hour',
  unit_named: true,
  energy: 'interval',
  times: 'start',
  time_zone: Z,
  interval_minutes: 15,
  header: ['Datum', 'Von', 'Bis', 'Verbrauch (kWh)', 'Einspeisung (kWh)'],
  columns: [
    { index: 1, name: 'Datum', use: 'start' },
    { index: 2, name: 'Von', use: 'start' },
    { index: 3, name: 'Bis', use: 'end' },
    { index: 4, name: 'Verbrauch (kWh)', use: 'energy' },
  ],
  first: '2025-01-01T00:00:00Z',
  last: '2025-12-31T23:00:00Z',
  hours: 8760,
  wh: 3412000,
  skipped: none,
  sample: [
    { start: '2025-01-01T00:00:00Z', wh: 412 },
    { start: '2025-01-01T01:00:00Z', wh: 388 },
  ],
  ...more,
});

/** What the page sent to /energy/import, with the type each said. */
const types = [];
let previewOf;
/** What the meter holds brought in, as `GET /energy/import` says it. */
let heldOf;
function core(over) {
  answers((method, path, body) => {
    const said = over?.(method, path, body);
    if (said !== undefined) return said;
    if (path.startsWith('/energy/import') && method === 'GET') return heldOf(new URL(`http://x${path}`).searchParams);
    if (path.startsWith('/energy/import')) return method === 'DELETE' ? { removed: 8760 } : previewOf(new URL(`http://x${path}`).searchParams);
    if (path.startsWith('/energy/roles')) return roles;
    if (path === '/energy/tariffs') return { own: true, currency: 'EUR', media: {} };
    if (path === '/energy/tariffs/presets') return [];
    if (path === '/devices') return live.devices.value;
    if (path === '/places') return [];
    return {};
  });
}
/** What the page sent to /energy/import, the reads of what a meter holds left out. */
const imports = () => requests.filter((r) => r.path.startsWith('/energy/import') && r.method !== 'GET');

const drawn = [];
async function shown(vnode, ms = 400) {
  const at = await draw(vnode);
  drawn.push(at);
  await settle(ms);
  return at;
}
const button = (scope, text) => scope.all((n) => n.localName === 'button' && n.textContent === text)[0];
const card = (at, title) => at.all((n) => n.localName === 'section' && n.is('card')).find((c) => c.all((x) => x.is('card-title'))[0]?.textContent === title);
function byLabel(scope, label) {
  const l = scope.all((n) => n.localName === 'label' && n.textContent === label)[0];
  assert.ok(l, `no field "${label}" in: ${scope.textContent.slice(0, 400)}`);
  return scope.all((n) => n.attributes.id === l.attributes.for)[0];
}
const choose = (select, value) => select.fire('change', { target: { value } });
const type = (input, value) => input.fire('input', { target: { value } });
const options = (select) => select.all((n) => n.localName === 'option');
const optionValues = (select) => options(select).map((o) => o.value ?? o.attributes.value);
/** The value of the option a select shows with these words: one there must be. */
function optionValue(select, label) {
  const o = options(select).find((x) => x.textContent === label);
  assert.ok(o, `no option "${label}" in: ${options(select).map((x) => x.textContent).join(', ')}`);
  return o.value ?? o.attributes.value;
}
/** Whether a control is off, as Preact set it. */
const off = (n) => n.disabled === true || (n.attributes.disabled !== undefined && n.attributes.disabled !== 'false');
/** The whole field (label, control, hint or error) a label names. */
function fieldOf(scope, label) {
  let x = byLabel(scope, label);
  while (x && !x.is('field')) x = x.parentNode;
  return x;
}
/** The section with Bring in history opened. */
async function opened() {
  const at = await shown(h('div', null, h(EnergySetupSection, {}), h(dialog.ConfirmHost, {})));
  button(card(at, 'Bring in history'), 'Bring in a file…').click();
  await settle(300);
  return { at, history: () => card(at, 'Bring in history') };
}
const fileOf = (name, text = 'Datum;Von;Bis;Verbrauch (kWh)\n01.01.2025;00:00;00:15;0,103\n', type = '') => new File([text], name, { type });
/** Picks a file in the file field, as a browser hands it over (its value the file's path); answers the input as the page left it. */
async function give(scope, file) {
  const target = { files: [file], value: `C:\\fakepath\\${file.name}` };
  scope.all((n) => n.localName === 'input' && n.attributes.type === 'file')[0].fire('change', { target });
  await settle(300);
  return target;
}

before(async () => {
  live = await load('/src/state/live.ts');
  client = await load('/src/api/client.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  menu = await load('/src/state/menu.ts');
  dialog = await load('/src/kit/dialog.tsx');
  ({ EnergySetupSection } = await load('/src/pages/settings/EnergySetup.tsx'));
  ({ SettingsPage } = await load('/src/pages/Settings.tsx'));
  // The part loaded when opened, loaded here once so that each test draws it at once.
  await load('/src/pages/settings/energySetup/BringIn.tsx');
  const harnessFetch = globalThis.fetch;
  globalThis.fetch = (url, init = {}) => {
    if (String(url).includes('/energy/import') && init.method === 'POST') types.push(init.headers?.['Content-Type']);
    return harnessFetch(url, init);
  };
});
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(done);
beforeEach(() => {
  system.setSystem(home);
  system.session.value = configure;
  menu.menu.value = { hidden: [], order: [], folded: false, more_options: false, technical: false, screens: {}, presets: [], left_out: [], not_shown: { menu: [], settings: [], home_screen: [] } };
  format.unitTable.value = {
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
  };
  live.devices.value = [mains, plug];
  roles = ROLES;
  previewOf = () => quarter();
  heldOf = () => ({ hours: 0 });
  types.length = 0;
  requests.length = 0;
  core();
});

test("a quarter-hour file's preview in plain words: its hours, its energy, its columns and its first hours, sent with its type", async () => {
  const { history } = await opened();
  assert.equal(byLabel(history(), 'The meter').value ?? byLabel(history(), 'The meter').attributes.value, JSON.stringify(['d_mains', 'main']), 'the grid part by default');
  await give(history(), fileOf('lastgang-2025.csv'));
  assert.deepEqual(imports().map((r) => r.path), ['/energy/import?device=d_mains&part=main&preview=true'], "the home's time zone is left out");
  assert.deepEqual(types, ['text/csv']);
  const words = history().all((n) => n.is('energy-import-preview'))[0];
  assert.ok(words.textContent.includes(`8,760 hours from ${format.date('2025-01-01T00:00:00Z')} to ${format.date('2025-12-31T23:00:00Z')}, 3,412 kWh; quarter hours summed into hours`), words.textContent);
  assert.match(words.textContent, /Verbrauch \(kWh\): energy per interval/);
  assert.match(words.textContent, /Its times without an offset were read in Europe\/London\./);
  // A short line is said when the preview comes, not the whole preview.
  assert.equal(words.attributes['aria-live'], undefined, 'the preview is no live region');
  const status = history().all((n) => n.localName === 'p' && n.attributes.role === 'status')[0];
  assert.ok(status?.textContent.startsWith('Read: 8,760 hours from '), status?.textContent);
  assert.match(words.textContent, /Bis: the interval’s end/);
  const rows = words.all((n) => n.localName === 'tbody')[0].all((n) => n.localName === 'tr');
  assert.deepEqual(
    rows.map((r) => r.all((c) => c.localName === 'td').map((c) => c.textContent)[1]),
    ['412 Wh', '388 Wh'],
  );
  assert.ok(byLabel(history(), 'Unit'), 'the unit as read, with a way to put it right');
  assert.match(history().textContent, /As the file names it\./);
  // A tab-separated or text file is sent as CSV too; Home Assistant's JSON as JSON.
  for (const name of ['export.tsv', 'export.txt']) await give(history(), fileOf(name));
  await give(history(), fileOf('statistics.json', '[]', 'application/json'));
  assert.deepEqual(types, ['text/csv', 'text/csv', 'text/csv', 'application/json']);
});

test('a wrong guess put right sends the preview again with it: the unit, the time zone', async () => {
  const { history } = await opened();
  await give(history(), fileOf('lastgang.csv'));
  previewOf = (q) => quarter({ unit: q.get('unit') ?? 'kilowatt_hour', unit_named: false, wh: q.get('unit') === 'watt_hour' ? 3412 : 3412000 });
  requests.length = 0;
  choose(byLabel(history(), 'Unit'), 'watt_hour');
  await settle(300);
  assert.deepEqual(imports().map((r) => r.path), ['/energy/import?device=d_mains&part=main&preview=true&unit=watt_hour']);
  assert.ok(history().textContent.includes(`${format.quantity(3412, 'watt_hour', 0)}; quarter hours`), 'the figures as read in Wh');
  requests.length = 0;
  const zone = byLabel(history(), 'Its times are in');
  assert.deepEqual(optionValues(zone).slice(0, 2), [Z, 'UTC'], "UTC offered, next after the home's zone");
  choose(zone, optionValue(zone, 'UTC'));
  await settle(300);
  assert.deepEqual(imports().map((r) => r.path), ['/energy/import?device=d_mains&part=main&time_zone=UTC&preview=true&unit=watt_hour']);
});

test('Bring in only when the preview has no problem: then preview=false, and what was written is said', async () => {
  previewOf = (q) => (q.get('column') ? quarter({ columns: [{ index: 4, name: 'Verbrauch (kWh)', use: 'energy' }] }) : quarter({ problem: 'several_energy', hours: 0, wh: 0, first: undefined, last: undefined, sample: [] }));
  const { history } = await opened();
  await give(history(), fileOf('lastgang.csv'));
  assert.match(history().textContent, /More than one column could be the energy: choose it below\./);
  assert.equal(button(history(), 'Bring in'), undefined, 'not with a problem');
  choose(byLabel(history(), 'The energy’s column'), optionValue(byLabel(history(), 'The energy’s column'), 'Verbrauch (kWh)'));
  await settle(300);
  assert.equal(imports().at(-1).path, '/energy/import?device=d_mains&part=main&preview=true&column=4');
  previewOf = (q) => quarter({ ...(q.get('preview') === 'false' ? { written: 8760 } : {}) });
  requests.length = 0;
  button(history(), 'Bring in').click();
  await settle(300);
  assert.deepEqual(imports().map((r) => r.path), ['/energy/import?device=d_mains&part=main&preview=false&column=4']);
  assert.match(history().textContent, /8,760 hours brought in: they are marked “brought in” wherever they show\./);
  assert.equal(button(history(), 'Bring in'), undefined, 'once');
});

test('what was left out is said, each line by why', async () => {
  previewOf = () =>
    quarter({
      skipped: {
        ...none,
        unreadable: 2,
        resets: 1,
        out_of_range: 24,
        lines: [
          { line: 14, why: 'time' },
          { line: 15, why: 'twice' },
          { line: 90, why: 'reset' },
        ],
      },
    });
  const { history } = await opened();
  await give(history(), fileOf('lastgang.csv'));
  const text = history().textContent;
  for (const line of [
    '2 lines could not be read or were refused.',
    '1 reading was lower than the one before: counting went on from it.',
    '24 hours are from the days HomeSM counted itself, or more than 3 years before them, and are left out.',
    'Line 14: its time could not be read',
    'Line 15: an interval read already',
    'Line 90: a reading lower than the one before',
  ])
    assert.ok(text.includes(line), `${line}\n${text}`);
});

test('a file over 16 MiB is refused before it is sent, with the limit in words', async () => {
  const { history } = await opened();
  await give(history(), { name: 'big.csv', size: 16 * 1024 * 1024 + 1, type: 'text/csv' });
  assert.deepEqual(imports(), [], 'nothing sent');
  assert.ok(history().textContent.includes(`This file is ${format.bytes(16 * 1024 * 1024 + 1)}: HomeSM reads files of at most 16 MiB.`), history().textContent);
});

test('another file being read (409 in_use) is said so', async () => {
  core((method, path) => (path.startsWith('/energy/import') ? refused(409, 'in_use') : undefined));
  const { history } = await opened();
  await give(history(), fileOf('lastgang.csv'));
  assert.match(history().textContent, /Another file is being brought in; try again in a moment\./);
  assert.equal(button(history(), 'Bring in'), undefined);
});

test('Take them out again sends DELETE only after a question naming the part and the hours', async () => {
  previewOf = (q) => quarter({ ...(q.get('preview') === 'false' ? { written: 8760 } : {}) });
  const { at, history } = await opened();
  await give(history(), fileOf('lastgang.csv'));
  button(history(), 'Bring in').click();
  await settle(300);
  requests.length = 0;
  button(history(), 'Take them out again').click();
  await settle();
  const asked = at.all((n) => n.localName === 'dialog' && n.open)[0];
  assert.match(asked.textContent, /Take the hours brought in for Mains meter out again\?/);
  assert.match(asked.textContent, /The 8,760 hours brought in just now go, with any brought in before; the hours HomeSM counted itself stay\./);
  assert.deepEqual(imports(), [], 'not before the answer');
  button(asked, 'Cancel').click();
  await settle();
  assert.deepEqual(imports(), []);
  button(history(), 'Take them out again').click();
  await settle();
  button(at.all((n) => n.localName === 'dialog' && n.open)[0], 'Take them out again').click();
  await settle(300);
  assert.deepEqual(
    imports().map((r) => `${r.method} ${r.path}`),
    ['DELETE /energy/import?device=d_mains&part=main', 'POST /energy/import?device=d_mains&part=main&preview=true'],
    'then the preview read again: the hours taken out may be brought in again',
  );
  assert.ok(button(history(), 'Bring in'), 'and Bring in offered again');
});

test('Bring in history only for whoever may configure the home', async () => {
  const routed = async (path) => {
    const loc = memoryLocation({ path, record: true });
    return { at: await shown(h(Router, { hook: loc.hook }, h(Switch, null, h(Route, { path: '/settings', component: SettingsPage }), h(Route, { path: '/settings/:section', component: SettingsPage }))), 500), where: () => loc.history.at(-1) };
  };
  let { at } = await routed('/settings/energy');
  assert.ok(card(at, 'Bring in history'));
  system.session.value = member;
  const seen = await routed('/settings/energy');
  assert.equal(seen.where(), '/settings');
  assert.equal(card(seen.at, 'Bring in history'), undefined);
});

test('nothing of it is in the first load: it is a chunk of its own, loaded when opened', () => {
  const src = new URL('../src/', import.meta.url);
  const walk = (dir) => readdirSync(dir).flatMap((n) => (statSync(join(dir, n)).isDirectory() ? walk(join(dir, n)) : [join(dir, n)]));
  const naming = walk(src.pathname.replace(/^\/([A-Za-z]:)/, '$1'))
    .filter((f) => /\.(ts|tsx)$/.test(f) && !f.endsWith('BringIn.tsx'))
    .filter((f) => /energySetup\/BringIn/.test(readFileSync(f, 'utf8')));
  assert.deepEqual(
    naming.map((f) => f.replace(/\\/g, '/').replace(/^.*\/src\//, '')),
    ['pages/settings/EnergySetup.tsx'],
  );
  assert.match(readFileSync(new URL('../src/pages/settings/EnergySetup.tsx', import.meta.url), 'utf8'), /lazyPart\(\(\) => import\('\.\/energySetup\/BringIn'\)/);
});

// ---------------------------------------------------------------- after the review

const preview = (scope) => scope.all((n) => n.is('energy-import-preview'))[0];
const valueOf = (select) => select.value ?? select.attributes.value;

test('a refusal leaves the last preview and its corrections on the page, said at the field it names, with Try again where it may pass later', async () => {
  const { history } = await opened();
  await give(history(), fileOf('lastgang.csv'));
  // Another file being read: the preview and the correction stay, and Try again sends the same again.
  let other = true;
  core((method, path) => (method === 'POST' && path.startsWith('/energy/import') && other ? refused(409, 'in_use') : undefined));
  choose(byLabel(history(), 'Unit'), 'watt_hour');
  await settle(300);
  assert.match(history().textContent, /Another file is being brought in; try again in a moment\./);
  assert.ok(preview(history()), 'the last preview stays');
  assert.equal(valueOf(byLabel(history(), 'Unit')), 'watt_hour', 'with the correction as chosen');
  other = false;
  requests.length = 0;
  button(history(), 'Try again').click();
  await settle(300);
  assert.deepEqual(imports().map((r) => r.path), ['/energy/import?device=d_mains&part=main&preview=true&unit=watt_hour']);
  assert.ok(!history().textContent.includes('Another file is being brought in'), history().textContent);
  // A column the file does not have: said at the column's field, where another choice sends the preview again.
  core((method, path) => (path.includes('column=5') ? { refusedWith: 422, error: { code: 'invalid', field: '/column', message: 'the file has no column 5' } } : undefined));
  const column = () => byLabel(history(), 'The energy’s column');
  choose(column(), optionValue(column(), 'Einspeisung (kWh)'));
  await settle(300);
  assert.match(fieldOf(history(), 'The energy’s column').textContent, /Not accepted: the file has no column 5/);
  assert.ok(preview(history()), 'the preview stays');
  assert.ok(!button(history(), 'Try again'), 'put right at its field, not tried again as it is');
  choose(column(), optionValue(column(), 'Verbrauch (kWh)'));
  await settle(300);
  assert.match(imports().at(-1).path, /&column=4$/);
  assert.ok(!history().textContent.includes('Not accepted'), history().textContent);
});

test("Home Assistant's statistics: a statistic refused is said at its field, whose form stays for another; its own time zone said", async () => {
  previewOf = () =>
    quarter({
      format: 'ha_statistics',
      separator: 'comma',
      decimal: 'point',
      unit_named: false,
      energy: 'reading',
      time_zone: undefined,
      interval_minutes: 60,
      header: ['statistic_id', 'start', 'sum'],
      columns: [
        { index: 1, name: 'statistic_id', use: 'statistic' },
        { index: 2, name: 'start', use: 'start' },
        { index: 3, name: 'sum', use: 'reading' },
      ],
      statistic: 'sensor.grid',
    });
  core((method, path) => (path.includes('statistic=sensor.nope') ? { refusedWith: 422, error: { code: 'invalid', field: '/statistic', message: 'the file has no statistic sensor.nope' } } : undefined));
  const { history } = await opened();
  await give(history(), fileOf('statistics.csv'));
  assert.match(preview(history()).textContent, /Its times carry their offset or are in UTC, so no time zone was needed\./);
  assert.match(fieldOf(history(), 'Its times are in').textContent, /A Home Assistant file that names its own time zone is read in it, unless a zone other than the home’s is chosen here\./);
  const form = () => history().all((n) => n.localName === 'form')[0];
  type(byLabel(history(), 'Home Assistant’s statistic'), 'sensor.nope');
  await settle();
  form().fire('submit');
  await settle(300);
  assert.match(imports().at(-1).path, /&statistic=sensor\.nope$/);
  assert.ok(form(), 'the form stays');
  assert.match(fieldOf(history(), 'Home Assistant’s statistic').textContent, /Not accepted: the file has no statistic sensor\.nope/);
  type(byLabel(history(), 'Home Assistant’s statistic'), 'sensor.grid_import');
  await settle();
  form().fire('submit');
  await settle(300);
  assert.match(imports().at(-1).path, /&statistic=sensor\.grid_import$/);
  assert.ok(!history().textContent.includes('Not accepted'), history().textContent);
});

test('the energy’s column is sent by its number, a header the file repeats named with it', async () => {
  const header = ['Zeitstempel', 'Wert', 'Wert'];
  previewOf = (q) =>
    q.get('column') === '3'
      ? quarter({ header, columns: [{ index: 1, name: 'Zeitstempel', use: 'start' }, { index: 3, name: 'Wert', use: 'energy' }] })
      : { problem: 'several_energy', separator: 'semicolon', decimal: 'comma', header, hours: 0, wh: 0, skipped: none, sample: [] };
  const { history } = await opened();
  await give(history(), fileOf('werte.csv'));
  const column = () => byLabel(history(), 'The energy’s column');
  assert.deepEqual(options(column()).map((o) => o.textContent), ['Choose a column', 'Zeitstempel', 'Wert (column 2)', 'Wert (column 3)']);
  assert.deepEqual(optionValues(column()), ['', '1', '2', '3'], 'each by its number, so that each can be chosen');
  choose(column(), optionValue(column(), 'Wert (column 3)'));
  await settle(300);
  assert.equal(imports().at(-1).path, '/energy/import?device=d_mains&part=main&preview=true&column=3');
  assert.match(preview(history()).textContent, /Wert \(column 3\): energy per interval/);
  assert.equal(valueOf(column()), '3');
});

test('the file field is emptied after each pick, so that the same file can be chosen again and is read again', async () => {
  const { history } = await opened();
  const f = fileOf('lastgang.csv');
  const input = await give(history(), f);
  assert.equal(input.value, '', 'emptied after the pick');
  assert.match(history().textContent, /lastgang\.csv, /, 'the file chosen named beside the button');
  await give(history(), f);
  assert.equal(imports().length, 2, 'the same file read again');
});

test('only the newest preview is shown: an older answer come last, one for a file before a file too large', async () => {
  let late;
  core((method, path, body) => (method === 'POST' && body?.name === 'slow.csv' ? new Promise((r) => (late = r)) : undefined));
  previewOf = () => quarter({ hours: 100, wh: 40000 });
  const { history } = await opened();
  await give(history(), fileOf('slow.csv'));
  await give(history(), fileOf('fast.csv'));
  assert.match(preview(history()).textContent, /100 hours from /);
  late(quarter());
  await settle(300);
  assert.match(preview(history()).textContent, /100 hours from /, 'the older answer, come last, is not shown');
  assert.ok(!history().textContent.includes('8,760 hours'), history().textContent);
  // A file too large picked while another is read: the answer for the one before is not shown, nor its Bring in.
  await give(history(), fileOf('slow.csv'));
  await give(history(), { name: 'big.csv', size: 16 * 1024 * 1024 + 1, type: 'text/csv' });
  late(quarter());
  await settle(300);
  assert.ok(!preview(history()), 'no preview');
  assert.ok(!button(history(), 'Bring in'), 'nor its Bring in');
  assert.match(history().textContent, /HomeSM reads files of at most 16 MiB\./);
});

test('nothing is changed while a file is written: the corrections, the file and the time zone wait for it', async () => {
  let wrote;
  core((method, path) => (method === 'POST' && path.includes('preview=false') ? new Promise((r) => (wrote = r)) : undefined));
  const { history } = await opened();
  await give(history(), fileOf('lastgang.csv'));
  button(history(), 'Bring in').click();
  await settle(200);
  for (const label of ['The energy’s column', 'Its times are', 'Unit', 'Decimal mark', 'Its times are in']) assert.ok(off(byLabel(history(), label)), `${label} waits`);
  assert.ok(off(button(history(), 'Choose a file…')), 'the file waits');
  wrote(quarter({ written: 8760 }));
  await settle(300);
  assert.ok(!off(byLabel(history(), 'Unit')), 'free again');
  assert.match(history().textContent, /8,760 hours brought in/);
});

test('a grid meter an energy-from-power helper counts is sent as the helper, whose hours are counted, named by the meter it counts', async () => {
  const power = { id: 'd_power', name: 'Mains meter', module: 'zigbee', kind: 'power_meter', home: 'p_home', parts: [part('main', ['power_measurement'])] };
  const helper = { id: 'd_counter', name: 'Mains energy', module: 'helpers', kind: 'helper', home: 'p_home', parts: [part('main', ['energy_meter'])] };
  live.devices.value = [power, helper, plug];
  const counted = { device: 'd_power', part: 'main' };
  roles = {
    ...ROLES,
    parts: [
      { ...counted, role: 'grid', source: 'set', fits: METER, invert: false, excluded: false, net: false },
      { device: 'd_counter', part: 'main', role: 'grid', source: 'set', fits: METER, invert: false, excluded: false, net: false, counts: counted },
      ROLES.parts[1],
    ],
  };
  const { history } = await opened();
  assert.deepEqual(options(byLabel(history(), 'The meter')).map((o) => o.textContent), ['Mains meter (energy from power)', 'Fridge plug'], 'the grid first, the part it counts not offered');
  await give(history(), fileOf('lastgang.csv'));
  assert.deepEqual(imports().map((r) => r.path), ['/energy/import?device=d_counter&part=main&preview=true'], "the helper's own part, the one with the meter");
});

test('a sign-in that ended, and hours that ended, are taken as every request takes them', async () => {
  let ended = 0;
  const why = [];
  client.whenUnauthorized(() => (ended += 1));
  client.whenRefused((e) => why.push(e.code));
  try {
    core((method, path) => (method === 'POST' && path.startsWith('/energy/import') ? refused(401, 'unauthorized') : undefined));
    const { history } = await opened();
    await give(history(), fileOf('lastgang.csv'));
    assert.equal(ended, 1, 'signing in again');
    core((method, path) => (method === 'POST' && path.startsWith('/energy/import') ? refused(403, 'outside_hours') : undefined));
    await give(history(), fileOf('lastgang.csv'));
    assert.deepEqual(why, ['outside_hours'], 'the sign-in page says why');
    // The other files sent as they are (a picture, a backup) share the same error path.
    core((method, path) => (path.endsWith('/picture') || path === '/system/restore' ? refused(401, 'unauthorized') : undefined));
    await assert.rejects(client.api.setPicture('u_cy', new Blob(['x'], { type: 'image/webp' })));
    const { moving } = await load('/src/api/moving.ts');
    await assert.rejects(moving.restoreFile(new Blob(['x'])));
    assert.equal(ended, 3, 'a picture and a backup refused with 401 lead to signing in too');
  } finally {
    client.whenUnauthorized(() => {});
    client.whenRefused(() => {});
  }
});

// ---------------------------------------------------------------- T1's answers

/** Home Assistant's statistics table of several sensors: with no statistic named, the problem and the sensors listed; with one, its hours. */
const several = (listed) => (q) =>
  q.get('statistic')
    ? quarter({ format: 'ha_statistics', separator: 'comma', decimal: 'point', energy: 'reading', time_zone: undefined, interval_minutes: 60, header: ['statistic_id', 'start', 'sum'], statistic: q.get('statistic') })
    : { format: 'ha_statistics', problem: 'several_statistics', separator: 'comma', decimal: 'point', header: ['statistic_id', 'start', 'sum'], hours: 0, wh: 0, skipped: none, sample: [], statistics: listed };

test("with several_statistics, the file's statistics are offered as a choice in place of the typed one, kept while it is the file", async () => {
  previewOf = several([{ id: 'sensor.grid_import', unit: 'kWh' }, { id: 'sensor.solar', unit: 'Wh' }, { id: 'sensor.heat' }]);
  const { history } = await opened();
  await give(history(), fileOf('statistics.csv'));
  assert.match(preview(history()).textContent, /The file holds the statistics of several sensors: choose the one to read below\./);
  const statistic = () => byLabel(history(), 'Home Assistant’s statistic');
  assert.equal(statistic().localName, 'select', 'a choice, not a field to type in');
  assert.deepEqual(options(statistic()).map((o) => o.textContent), ['Choose a statistic', 'sensor.grid_import (kWh)', 'sensor.solar (Wh)', 'sensor.heat']);
  assert.equal(valueOf(statistic()), '', 'none chosen yet');
  assert.equal(history().all((n) => n.localName === 'form').length, 0, 'nothing to type');
  choose(statistic(), optionValue(statistic(), 'sensor.solar (Wh)'));
  await settle(300);
  assert.equal(imports().at(-1).path, '/energy/import?device=d_mains&part=main&preview=true&statistic=sensor.solar');
  // Its answer lists none, as it read the one chosen: the choice stays, with it chosen.
  assert.equal(statistic().localName, 'select');
  assert.equal(valueOf(statistic()), 'sensor.solar');
  assert.ok(button(history(), 'Bring in'), 'and its hours may be brought in');
  // Another file: its own statistics, none of the last one's.
  previewOf = several([{ id: 'sensor.mains', unit: 'kWh' }, { id: 'sensor.car', unit: 'kWh' }]);
  await give(history(), fileOf('other.csv'));
  assert.deepEqual(options(statistic()).map((o) => o.textContent), ['Choose a statistic', 'sensor.mains (kWh)', 'sensor.car (kWh)']);
  assert.equal(valueOf(statistic()), '');
});

test('a list of statistics as long as the answer gives keeps a field to type another beside it', async () => {
  previewOf = several(Array.from({ length: 100 }, (_, i) => ({ id: `sensor.s${i + 1}` })));
  const { history } = await opened();
  await give(history(), fileOf('statistics.csv'));
  assert.equal(options(byLabel(history(), 'Home Assistant’s statistic')).length, 101, 'the 100 listed and the prompt');
  const other = fieldOf(history(), 'Another statistic');
  assert.match(other.textContent, /The file’s first 100 sensors are listed; type another’s statistic_id or metadata_id here\./);
  type(byLabel(history(), 'Another statistic'), 'sensor.s77');
  await settle();
  history().all((n) => n.localName === 'form')[0].fire('submit');
  await settle(300);
  assert.equal(imports().at(-1).path, '/energy/import?device=d_mains&part=main&preview=true&statistic=sensor.s77');
});

test("the meter's choice says that a supplier's or grid operator's file belongs on the grid meter", async () => {
  // A home without meter roles: every part with an energy meter is offered, the line beside them.
  roles = { ...ROLES, parts: [] };
  const { history } = await opened();
  assert.deepEqual(options(byLabel(history(), 'The meter')).map((o) => o.textContent), ['Mains meter', 'Fridge plug']);
  assert.match(fieldOf(history(), 'The meter').textContent, /A file from the supplier or grid operator belongs on the grid meter\./);
});

test('every part that counts energy is offered, whatever its role, the grid part first and chosen', async () => {
  live.devices.value = [plug, mains];
  const { history } = await opened();
  const meter = byLabel(history(), 'The meter');
  assert.deepEqual(options(meter).map((o) => o.textContent), ['Mains meter', 'Fridge plug']);
  assert.equal(meter.value ?? meter.attributes.value, JSON.stringify(['d_mains', 'main']));
  assert.match(fieldOf(history(), 'The meter').textContent, /A file from the supplier or grid operator belongs on the grid meter\./);
  // A consumer's own file may be brought in too.
  choose(meter, JSON.stringify(['d_plug', 'main']));
  await settle();
  await give(history(), fileOf('plug.csv'));
  assert.deepEqual(imports().map((r) => r.path), ['/energy/import?device=d_plug&part=main&preview=true']);
});

test('what a meter holds brought in is read from the core: named under it and in the question of Take them out again after a reload too; nothing held, nothing to take out', async () => {
  heldOf = (q) => (q.get('part') === 'main' && q.get('device') === 'd_mains' ? { hours: 8760, first: '2025-01-01T00:00:00Z', last: '2025-12-31T23:00:00Z' } : { hours: 0 });
  const { at, history } = await opened();
  assert.ok(requests.some((r) => r.method === 'GET' && r.path === '/energy/import?device=d_mains&part=main'));
  const from = format.date('2025-01-01T00:00:00Z');
  const to = format.date('2025-12-31T23:00:00Z');
  assert.ok(history().textContent.includes(`It holds 8,760 hours brought in, from ${from} to ${to}.`), history().textContent);
  button(history(), 'Take them out again').click();
  await settle();
  const asked = at.all((n) => n.localName === 'dialog' && n.open)[0];
  assert.ok(asked.textContent.includes(`The 8,760 hours brought in, from ${from} to ${to}, go; the hours HomeSM counted itself stay.`), asked.textContent);
  heldOf = () => ({ hours: 0 });
  button(asked, 'Take them out again').click();
  await settle(300);
  assert.deepEqual(imports().map((r) => r.method), ['DELETE']);
  assert.equal(button(history(), 'Take them out again'), undefined, 'read again: nothing held, nothing to take out');
  assert.doesNotMatch(history().textContent, /It holds/);
});
