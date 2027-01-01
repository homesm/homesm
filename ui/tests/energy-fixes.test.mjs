// Corrections (docs/development/ui.md, "Energy"), with the core's
// answers played by the test, as `POST /energy/fixes` and its list give
// them: on Electricity's day view, "Correct an hour" for whoever may
// configure a meter's device opens a sheet (the meters they may configure, the
// grid's first; the day's ended hours with their energy, the largest chosen;
// mark it wrong, set it to zero, or spread it over a stretch chosen, from the
// empty hours before it to its end at first); each action sends its body, the
// answer shown as the hours before and after, and the period read again; the
// meter's corrections of the day each with Undo, which sends DELETE and reads
// again; a corrected hour reads "Corrected on Dec 3 by Amy" in the hour bars'
// readout and table, the fixes asked only when the answer counts corrected
// hours; the Overview's notes count them; and nothing of it in the first load.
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
const HOUR = 3600e3;
/** Friday 4 December 2026, 11:00 in London, and its midnight. */
const NOW = Date.parse('2026-12-04T11:00:00Z');
const TODAY = Date.parse('2026-12-04T00:00:00Z');
const realNow = Date.now;
const iso = (ms) => new Date(ms).toISOString();

let live, system, format, dialog, EnergyPage;
const part = (id, caps, more) => ({ id, capabilities: caps.map((capability) => ({ capability })), ...more });
const mains = { id: 'd_mains', name: 'Mains meter', module: 'shelly', kind: 'energy_meter', parts: [part('main', ['energy_meter'], { energy: { role: 'grid' } })] };
const plug = { id: 'd_plug', name: 'Fridge plug', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter'])] };
const lamp = { id: 'd_lamp', name: 'Lamp', module: 'zigbee', kind: 'light', parts: [part('main', ['onoff'])] };
const home = { name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'], energy: { price_per_kwh: 0.3, currency: 'EUR' } };
const configure = { person: { id: 'u_cy', name: 'Cy' }, rights: { home: 'configure' } };
const member = { person: { id: 'u_bo', name: 'Bo' }, rights: { home: 'control' } };

/** The mains meter's hours until 11:00: nothing from 00:00 to 03:00 while it was offline, then the gap's energy at 03:00. */
const METER = [0, 0, 0, 5000, 200, 210, 190, 300, 400, 350, 320];
/** Today's answer of `GET /energy`, with the home's figures from the grid meter. */
const today = (more) => ({
  from: iso(TODAY),
  to: iso(TODAY + 24 * HOUR),
  as_of: iso(NOW),
  currency: 'EUR',
  price: 'fixed',
  measured_wh: 7470,
  estimated_wh: 0,
  energy_cost: 2.2,
  cost: 2.2,
  grid: { drawn_wh: 7470, returned_wh: 0, cost: 2.2, parts: [{ device: 'd_mains', part: 'main' }], netted: false },
  home: { wh: 7470 },
  days: [{ start: iso(TODAY), measured_wh: 7470, estimated_wh: 0, cost: 2.2, drawn_wh: 7470, returned_wh: 0, home_wh: 7470 }],
  hours: METER.map((wh, i) => ({ start: iso(TODAY + i * HOUR), measured_wh: wh, estimated_wh: 0, drawn_wh: wh, returned_wh: 0, home_wh: wh })),
  parts: [{ device: 'd_plug', part: 'main', wh: 1000, cost: 0.3, estimated: false, role: 'consumer' }],
  unmetered: [],
  ...more,
});
/** A fix as the core answers it. */
const fix = (id, action, start, hours, more) => ({ id, device: 'd_mains', part: 'main', start: iso(start), action, hours, by: 'u_amy', at: '2026-12-03T09:15:00Z', ...more });

let energy = () => today();
let fixes = () => [];
let posted = (body) => fix('ef_new', body.action, Date.parse(body.start), [{ start: body.start, wh_before: 5000, wh_after: body.action === 'zero' ? 0 : 5000 }], { by: 'u_cy', at: iso(NOW) });
function core() {
  answers((method, path, body) => {
    if (path.startsWith('/energy/fixes')) return method === 'GET' ? fixes(new URL(`http://x${path}`).searchParams) : method === 'POST' ? posted(body) : {};
    if (path.startsWith('/energy/profile')) return refused(404, 'not_found');
    if (path.startsWith('/energy')) return energy(new URL(`http://x${path}`).searchParams);
    if (path.startsWith('/history/samples')) {
      const q = new URL(`http://x${path}`).searchParams;
      const wh = q.get('device') === 'd_mains' ? METER : METER.map(() => 100);
      return { unit: 'watt_hour', resolution: '1h', points: wh.map((v, i) => [TODAY + i * HOUR, v, ...(i === 5 ? [['corrected']] : [])]) };
    }
    if (path === '/people') return [{ id: 'u_amy', name: 'Amy' }, { id: 'u_cy', name: 'Cy' }];
    if (path === '/devices') return live.devices.value;
    if (path === '/places') return [];
    return {};
  });
}
const paths = (prefix) => requests.filter((r) => r.path.startsWith(prefix)).map((r) => `${r.method} ${r.path}`);

const drawn = [];
async function open(path = '/energy/electricity') {
  const loc = memoryLocation({ path, record: true });
  const at = await draw(h('div', null, h(Router, { hook: loc.hook }, h(Switch, null, h(Route, { path: '/energy', component: EnergyPage }), h(Route, { path: '/energy/:tab', component: EnergyPage }))), h(dialog.ConfirmHost, {})));
  drawn.push(at);
  await settle(500);
  return at;
}
const button = (scope, text) => scope.all((n) => n.localName === 'button' && n.textContent === text)[0];
const sheet = (at) => at.all((n) => n.localName === 'dialog' && n.open)[0];
function byLabel(scope, label) {
  const l = scope.all((n) => n.localName === 'label' && n.textContent === label)[0];
  assert.ok(l, `no field "${label}" in: ${scope.textContent.slice(0, 400)}`);
  return scope.all((n) => n.attributes.id === l.attributes.for)[0];
}
const valueOf = (select) => select.value ?? select.attributes.value;
const optionsOf = (select) => select.all((n) => n.localName === 'option').map((o) => [o.value ?? o.attributes.value, o.textContent]);
const choose = (select, value) => select.fire('change', { target: { value: String(value) } });
const action = (s, a) => s.all((n) => n.localName === 'input' && n.attributes.type === 'radio' && (n.value ?? n.attributes.value) === a)[0].fire('change', { target: { checked: true } });
const submit = async (s) => {
  await settle();
  s.all((n) => n.localName === 'form')[0].fire('submit');
  await settle(400);
};
const range = (ms) => `${format.time(ms)}–${format.time(ms + HOUR)}`;
/** The sheet opened from Electricity's day view. */
async function opened(at) {
  const b = button(at, 'Correct an hour');
  assert.ok(b, `no "Correct an hour" in: ${at.textContent.slice(0, 600)}`);
  b.click();
  await settle(500);
  const s = sheet(at);
  assert.ok(s, 'the sheet is open');
  return s;
}
const fixPosts = () => requests.filter((r) => r.method === 'POST' && r.path === '/energy/fixes').map((r) => r.body);

before(async () => {
  Date.now = () => NOW;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  dialog = await load('/src/kit/dialog.tsx');
  ({ EnergyPage } = await load('/src/pages/Energy.tsx'));
  // The chunks loaded when opened or needed, loaded here once so that each test draws them at once.
  await load('/src/energy/Electricity.tsx');
  await load('/src/energy/costs.tsx');
  await load('/src/energy/fixes/FixSheet.tsx');
  await load('/src/energy/fixes/hours.ts');
});
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  Date.now = realNow;
  await done();
});
beforeEach(() => {
  system.setSystem(home);
  system.session.value = configure;
  system.people.value = null;
  format.formatPrefs.value = { timeZone: Z, temperature: 'celsius' };
  format.unitTable.value = {
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
  };
  live.devices.value = [plug, mains, lamp];
  energy = () => today();
  fixes = () => [];
  posted = (body) => fix('ef_new', body.action, Date.parse(body.start), [{ start: body.start, wh_before: 5000, wh_after: body.action === 'zero' ? 0 : 5000 }], { by: 'u_cy', at: iso(NOW) });
  requests.length = 0;
  core();
});

test('a correction of each action sends its body, spread with its stretch; the answer as the hours before and after; the period read again', async () => {
  const at = await open();
  const s = await opened(at);
  // The meters the person may configure, the grid's first; the day's ended hours with their energy, the largest chosen.
  const meter = byLabel(s, 'Meter');
  assert.deepEqual(optionsOf(meter), [['d_mains/main', 'Mains meter'], ['d_plug/main', 'Fridge plug']]);
  assert.equal(valueOf(meter), 'd_mains/main');
  assert.deepEqual(paths('/history/samples'), [`GET /history/samples?device=d_mains&part=main&capability=energy_meter&value=imported&from=${encodeURIComponent(iso(TODAY))}&to=${encodeURIComponent(iso(NOW))}&resolution=1h`]);
  const hours = optionsOf(byLabel(s, 'Hour'));
  assert.equal(hours.length, 11, 'every ended hour, the running one not');
  assert.deepEqual(hours[3], [String(TODAY + 3 * HOUR), `${range(TODAY + 3 * HOUR)} · 5 kWh`]);
  assert.deepEqual(hours[5], [String(TODAY + 5 * HOUR), `${range(TODAY + 5 * HOUR)} · 210 Wh · corrected`], 'an hour corrected already says so');
  assert.equal(valueOf(byLabel(s, 'Hour')), String(TODAY + 3 * HOUR));
  // Each action with what it does in one sentence.
  for (const line of ['It keeps its energy and is marked wrong wherever it shows, so a bill check names it.', 'Its energy becomes 0.', 'Its energy is shared evenly over the hours chosen below; each of the others keeps its own.']) assert.ok(s.textContent.includes(line), line);

  requests.length = 0;
  await submit(s);
  assert.deepEqual(fixPosts(), [{ device: 'd_mains', part: 'main', start: iso(TODAY + 3 * HOUR), action: 'wrong' }]);
  const shown = s.all((n) => n.attributes.role === 'status')[0];
  assert.match(shown.textContent, /The hour is marked wrong\./);
  const row = shown.all((n) => n.localName === 'tbody')[0].all((n) => n.localName === 'tr')[0];
  assert.deepEqual(row.all((n) => n.localName === 'th' || n.localName === 'td').map((n) => n.textContent), [range(TODAY + 3 * HOUR), '5 kWh', '5 kWh']);
  assert.ok(requests.some((r) => r.method === 'GET' && r.path.startsWith('/energy?period=day')), 'the period read again');
  assert.ok(requests.some((r) => r.method === 'GET' && r.path.startsWith('/energy/fixes?device=d_mains&part=main')), "the meter's corrections read again");

  action(s, 'zero');
  requests.length = 0;
  await submit(s);
  assert.deepEqual(fixPosts(), [{ device: 'd_mains', part: 'main', start: iso(TODAY + 3 * HOUR), action: 'zero' }]);
  assert.match(s.all((n) => n.attributes.role === 'status')[0].textContent, /The hour is set to zero\./);

  // Spread: from the empty hours before it (00:00) to its end (04:00) at first, and as chosen.
  action(s, 'spread');
  await settle();
  const from = byLabel(s, 'Over the hours from');
  const to = byLabel(s, 'to');
  assert.equal(valueOf(from), String(TODAY));
  assert.equal(valueOf(to), String(TODAY + 4 * HOUR));
  assert.equal(optionsOf(from)[0][1], `${format.dayName(TODAY - 24 * HOUR, 'short')} ${format.time(TODAY - 24 * HOUR)}`, 'a day before, named by its weekday');
  assert.equal(optionsOf(to).at(-1)[0], String(NOW), 'up to the end of the last ended hour');
  posted = (body) => fix('ef_spread', 'spread', Date.parse(body.start), [0, 1, 2, 3].map((i) => ({ start: iso(TODAY + i * HOUR), wh_before: i === 3 ? 5000 : 0, wh_after: 1250 })), { spread_from: body.spread_from, spread_to: body.spread_to, by: 'u_cy', at: iso(NOW) });
  requests.length = 0;
  await submit(s);
  assert.deepEqual(fixPosts(), [{ device: 'd_mains', part: 'main', start: iso(TODAY + 3 * HOUR), action: 'spread', spread_from: iso(TODAY), spread_to: iso(TODAY + 4 * HOUR) }]);
  assert.match(s.all((n) => n.attributes.role === 'status')[0].textContent, /Its energy is spread over 4 hours\./);
  choose(byLabel(s, 'Over the hours from'), TODAY - 2 * HOUR);
  choose(byLabel(s, 'to'), TODAY + 6 * HOUR);
  requests.length = 0;
  await submit(s);
  assert.deepEqual(fixPosts(), [{ device: 'd_mains', part: 'main', start: iso(TODAY + 3 * HOUR), action: 'spread', spread_from: iso(TODAY - 2 * HOUR), spread_to: iso(TODAY + 6 * HOUR) }]);
});

test("what the core refuses is said at its field (an hour with no row at the hour), and an hour it may not correct yet or another fix holds (409) with the core's reason", async () => {
  posted = () => ({ refusedWith: 422, error: { code: 'invalid', field: '/start', message: 'no hour of this part is written at this time' } });
  const at = await open();
  const s = await opened(at);
  await submit(s);
  let x = byLabel(s, 'Hour');
  while (x && !x.is('field')) x = x.parentNode;
  assert.match(x.textContent, /Not accepted: no hour of this part is written at this time/);
  posted = () => ({ refusedWith: 409, error: { code: 'conflict', message: 'the hour from 2026-12-04T03:00:00Z is corrected by another fix (ef_1): undo that one first' } });
  await submit(s);
  assert.match(s.textContent, /Not corrected: the hour from 2026-12-04T03:00:00Z is corrected by another fix \(ef_1\): undo that one first/);
});

test('a corrected hour reads "Corrected on Dec 3 by Amy" in the hour bars’ readout and table; the fixes are asked only when the answer counts corrected hours', async () => {
  // No corrected hour in the answer: nothing asked.
  await open();
  assert.deepEqual(paths('/energy/fixes'), []);
  energy = () => today({ flags: { corrected: 2 } });
  fixes = (q) =>
    q.get('device') === 'd_mains'
      ? [
          fix('ef_2', 'wrong', TODAY + 6 * HOUR, [{ start: iso(TODAY + 6 * HOUR), wh_before: 190, wh_after: 190 }], { at: '2026-12-04T08:00:00Z' }),
          fix('ef_1', 'spread', TODAY + 3 * HOUR, [0, 1, 2, 3].map((i) => ({ start: iso(TODAY + i * HOUR), wh_before: 0, wh_after: 1250 })), { spread_from: iso(TODAY), spread_to: iso(TODAY + 4 * HOUR), by: undefined }),
        ]
      : [];
  requests.length = 0;
  const at = await open();
  await settle(300);
  // Only the devices the home's figures come from (its grid meter), 7 days around the day for a spread reaching into it.
  assert.deepEqual(paths('/energy/fixes'), [`GET /energy/fixes?device=d_mains&from=${encodeURIComponent(iso(TODAY - 7 * 24 * HOUR))}&to=${encodeURIComponent(iso(TODAY + 8 * 24 * HOUR))}`]);
  const svg = () => at.all((n) => n.localName === 'svg' && n.attributes.role === 'img')[0];
  const readout = () => at.all((n) => n.is('chart-readout'))[0].textContent;
  /** Presses an arrow key `n` times, the page drawn again after each, as a browser does. */
  const press = async (key, n) => {
    for (let i = 0; i < n; i++) {
      svg().fire('keydown', { key });
      await settle(30);
    }
  };
  // The first press reads 10:00, the last hour with a value; then back to 06:00 (marked wrong by Amy, newest) and to 03:00
  // (spread by no one named).
  await press('ArrowLeft', 5);
  assert.ok(readout().startsWith(format.dateTime(TODAY + 6 * HOUR)) && readout().endsWith(' · Marked wrong on Dec 4 by Amy'), readout());
  await press('ArrowLeft', 3);
  assert.ok(readout().endsWith(' · Corrected on Dec 3'), readout());
  await press('ArrowRight', 1);
  assert.ok(readout().startsWith(format.dateTime(TODAY + 4 * HOUR)) && !readout().includes('·'), `an hour not corrected: ${readout()}`);
  // The table: a last column of notes.
  at.all((n) => n.localName === 'button' && n.is('chart-table-toggle'))[0].click();
  await settle();
  const table = at.all((n) => n.localName === 'table' && n.is('chart-table'))[0];
  assert.equal(table.all((n) => n.localName === 'th' && n.attributes.scope === 'col').at(-1).textContent, 'Note');
  const notes = table.all((n) => n.localName === 'tbody')[0].all((n) => n.localName === 'tr').map((tr) => tr.all((n) => n.localName === 'td').at(-1).textContent);
  assert.deepEqual(notes, ['Corrected on Dec 3', 'Corrected on Dec 3', 'Corrected on Dec 3', 'Corrected on Dec 3', '–', '–', 'Marked wrong on Dec 4 by Amy', '–', '–', '–', '–']);
});

test("Undo sends DELETE and reads the meter's corrections, its hours and the period again", async () => {
  fixes = (q) => (q.get('part') === 'main' && q.get('device') === 'd_mains' ? [fix('ef_9', 'zero', TODAY + 3 * HOUR, [{ start: iso(TODAY + 3 * HOUR), wh_before: 5000, wh_after: 0 }])] : []);
  const at = await open();
  const s = await opened(at);
  const list = s.all((n) => n.localName === 'ul' && n.is('efix-list'))[0];
  assert.equal(list.all((n) => n.localName === 'li')[0].textContent.replace('Undo', ''), `${range(TODAY + 3 * HOUR)}: set to zeroCorrected on Dec 3 by Amy`);
  fixes = () => [];
  requests.length = 0;
  button(list, 'Undo').click();
  await settle(400);
  assert.equal(requests[0].method, 'DELETE');
  assert.equal(requests[0].path, '/energy/fixes/ef_9');
  const after = requests.map((r) => `${r.method} ${r.path.split('?')[0]}`);
  for (const p of ['GET /energy/fixes', 'GET /history/samples', 'GET /energy']) assert.ok(after.includes(p), `${p} in ${after.join(', ')}`);
  assert.match(s.textContent, /Corrections of this day/);
  assert.match(s.textContent, /None yet\./);
});

test('the correction sheet only for whoever may configure a meter’s device, offering those meters alone; only on a day', async () => {
  system.session.value = member;
  let at = await open();
  assert.ok(at.textContent.includes('Electricity per hour') || at.all((n) => n.localName === 'svg').length, 'the tab is drawn');
  assert.equal(button(at, 'Correct an hour'), undefined);
  // Configure for the plug alone: that meter only.
  system.session.value = { ...member, rights: { home: 'control', devices: { d_plug: 'configure' } } };
  at = await open();
  const s = await opened(at);
  assert.deepEqual(optionsOf(byLabel(s, 'Meter')), [['d_plug/main', 'Fridge plug']]);
  // Configure for a device with no meter: none.
  system.session.value = { ...member, rights: { home: 'control', devices: { d_lamp: 'configure' } } };
  at = await open();
  assert.equal(button(at, 'Correct an hour'), undefined);
});

test("the Overview's notes count the corrected hours", async () => {
  energy = () => today({ flags: { corrected: 2 } });
  const at = await open('/energy');
  assert.ok(at.textContent.includes('2 hours were corrected by hand.'), at.textContent.slice(0, 800));
});

test('nothing of it is in the first load: the sheet and the hour words are chunks of their own, loaded by Electricity when opened or needed', () => {
  const src = new URL('../src/', import.meta.url);
  const walk = (dir) => readdirSync(dir).flatMap((n) => (statSync(join(dir, n)).isDirectory() ? walk(join(dir, n)) : [join(dir, n)]));
  const all = walk(src.pathname.replace(/^\/([A-Za-z]:)/, '$1')).filter((f) => /\.(ts|tsx)$/.test(f) && !f.replace(/\\/g, '/').includes('/energy/fixes/'));
  const naming = all.filter((f) => /fixes\/(FixSheet|hours|words)'/.test(readFileSync(f, 'utf8'))).map((f) => f.replace(/\\/g, '/').replace(/^.*\/src\//, ''));
  assert.deepEqual(naming, ['energy/Electricity.tsx']);
  const electricity = readFileSync(new URL('../src/energy/Electricity.tsx', import.meta.url), 'utf8');
  assert.match(electricity, /lazyPart\(\(\) => import\('\.\/fixes\/FixSheet'\)/);
  assert.match(electricity, /import\('\.\/fixes\/hours'\)/);
  assert.doesNotMatch(electricity, /from '\.\/fixes\//, 'no static import of them');
});

test("Spread's first stretch is at least two hours: the hour before it where no empty hour comes first", async () => {
  const at = await open();
  const s = await opened(at);
  choose(byLabel(s, 'Hour'), TODAY + 7 * HOUR);
  await settle();
  action(s, 'spread');
  await settle();
  assert.equal(valueOf(byLabel(s, 'Over the hours from')), String(TODAY + 6 * HOUR), 'from the hour before');
  assert.equal(valueOf(byLabel(s, 'to')), String(TODAY + 8 * HOUR));
});

test("an hours answer is taken only for the meter that asked, the newest read's: an older one coming last is dropped", async () => {
  /** The history's answers held by meter, given by the test in the order it chooses. */
  const held = new Map();
  answers((method, path) => {
    if (path.startsWith('/history/samples')) {
      const q = new URL(`http://x${path}`).searchParams;
      return new Promise((r) => held.set(q.get('device'), r));
    }
    if (path.startsWith('/energy/fixes')) return [];
    if (path.startsWith('/energy/profile')) return refused(404, 'not_found');
    if (path.startsWith('/energy')) return energy(new URL(`http://x${path}`).searchParams);
    if (path === '/people') return [];
    if (path === '/devices') return live.devices.value;
    if (path === '/places') return [];
    return {};
  });
  const at = await open();
  const s = await opened(at);
  choose(byLabel(s, 'Meter'), 'd_plug/main');
  await settle(200);
  // The plug's hours come first, then the mains meter's, asked before them.
  held.get('d_plug')({ unit: 'watt_hour', resolution: '1h', points: METER.map((_, i) => [TODAY + i * HOUR, 100]) });
  await settle(200);
  held.get('d_mains')({ unit: 'watt_hour', resolution: '1h', points: METER.map((v, i) => [TODAY + i * HOUR, v]) });
  await settle(300);
  const hours = optionsOf(byLabel(sheet(at), 'Hour'));
  assert.deepEqual(hours[3], [String(TODAY + 3 * HOUR), `${range(TODAY + 3 * HOUR)} · 100 Wh`], "the plug's hours, not the mains meter's");
});
