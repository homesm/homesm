// Check against a bill (docs/development/ui.md, "Energy"), with the
// core's answers played by the test: under "What it cost", for whoever sees the
// home's whole figures, a sheet to type a bill; its check said in words ("HomeSM
// counted €84.20 for Nov 1 – 30; your bill says €86.00: €1.80 more (2.1%).")
// with the energy and standing charges beside it and each reason in a sentence;
// the % never with a zero figure, nor where the difference reads as nothing;
// what is wrong said at its field; the bills kept listed by their days with their
// difference, each removed only after a question; the sheet only for whoever
// sees the whole figures and Check only for configure; the same sheet from
// Settings › Energy's prices for last month's bill; and nothing of it in the
// first load.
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
/** Friday 4 December 2026, 11:00 in London, and its midnight. */
const NOW = Date.parse('2026-12-04T11:00:00Z');
const TODAY = Date.parse('2026-12-04T00:00:00Z');
const realNow = Date.now;
const iso = (ms) => new Date(ms).toISOString();

let live, system, format, dialog, EnergyPage, EnergySetupSection;
const part = (id, caps, more) => ({ id, capabilities: caps.map((capability) => ({ capability })), ...more });
const mains = { id: 'd_mains', name: 'Mains meter', module: 'shelly', kind: 'energy_meter', parts: [part('main', ['energy_meter'], { energy: { role: 'grid' } })] };
const plug = { id: 'd_plug', name: 'Fridge plug', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter'])] };
const home = { name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: Z, languages: ['en'], energy: { price_per_kwh: 0.3, currency: 'EUR' } };
const admin = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
const configure = { person: { id: 'u_cy', name: 'Cy' }, rights: { home: 'configure' } };
const member = { person: { id: 'u_bo', name: 'Bo' }, rights: { home: 'control' } };

/** Today's answer of `GET /energy`, with the home's figures from the grid meter unless a test says otherwise. */
const today = (more) => ({
  from: iso(TODAY),
  to: iso(TODAY + 24 * 3600e3),
  as_of: iso(NOW),
  currency: 'EUR',
  price: 'fixed',
  measured_wh: 4000,
  estimated_wh: 0,
  energy_cost: 1.2,
  cost: 1.2,
  grid: { drawn_wh: 4000, returned_wh: 0, cost: 1.2, parts: [{ device: 'd_mains', part: 'main' }], netted: false },
  home: { wh: 4000 },
  days: [{ start: iso(TODAY), measured_wh: 4000, estimated_wh: 0, cost: 1.2 }],
  parts: [{ device: 'd_plug', part: 'main', wh: 1000, cost: 0.3, estimated: false, role: 'consumer' }],
  unmetered: [],
  ...more,
});
/** A check of November's days as the core answers it, with what a test says of it. */
const check = (more) => ({ from: '2026-11-01T00:00:00Z', to: '2026-12-01T00:00:00Z', currency: 'EUR', wh: 301200, energy_cost: 74.7, fixed_cost: 9.5, cost: 84.2, difference: { cost: 1.8, share: 2.093, energy_kwh: 10.8, fixed: 0 }, ...more });
/** A bill kept, as `GET /energy/bills` lists it. */
const bill = (id, from, to, amount, c, more) => ({ id, medium: 'electricity', from, to, amount, added: '2026-12-01T09:00:00Z', by: 'u_amy', check: c, ...more });

let energy = () => today();
let bills = () => [];
/** The parts' roles `GET /energy/roles` gives Settings › Energy. */
let roleParts = [];
let posted = (body) => bill('eb_nov', body.from, body.to, body.amount, check({ fixed_price_hours: 3, flags: { spread: 2 }, estimated_wh: 4100, days_without_data: 2 }), { energy_kwh: body.energy_kwh, fixed: body.fixed, note: body.note });
function core() {
  answers((method, path, body) => {
    if (path.startsWith('/energy/bills')) return method === 'GET' ? bills() : method === 'POST' ? posted(body) : {};
    if (path.startsWith('/energy/roles')) return { parts: roleParts, questions: [], unassigned: [], settings: { phases_apart: false } };
    if (path === '/energy/tariffs') return { own: true, currency: 'EUR', media: { electricity: { tariffs: [{ valid_from: null, price: { kind: 'fixed', per_unit: 0.3 } }] } } };
    if (path === '/energy/tariffs/presets') return [];
    if (path.startsWith('/energy')) return energy(new URL(`http://x${path}`).searchParams);
    if (path === '/devices') return live.devices.value;
    if (path === '/places') return [];
    return {};
  });
}
const billCalls = () => requests.filter((r) => r.path.startsWith('/energy/bills'));

const drawn = [];
async function open(path = '/energy') {
  const loc = memoryLocation({ path, record: true });
  const at = await draw(h('div', null, h(Router, { hook: loc.hook }, h(Switch, null, h(Route, { path: '/energy', component: EnergyPage }), h(Route, { path: '/energy/:tab', component: EnergyPage }))), h(dialog.ConfirmHost, {})));
  drawn.push(at);
  await settle(500);
  return at;
}
const button = (scope, text) => scope.all((n) => n.localName === 'button' && n.textContent === text)[0];
const sheet = (at) => at.all((n) => n.localName === 'dialog' && n.open && n.all((x) => x.localName === 'h2' && x.textContent === 'Check against a bill').length)[0];
const question = (at) => at.all((n) => n.localName === 'dialog' && n.open && !n.all((x) => x.localName === 'h2' && x.textContent === 'Check against a bill').length)[0];
function byLabel(scope, label) {
  const l = scope.all((n) => n.localName === 'label' && n.textContent === label)[0];
  assert.ok(l, `no field "${label}" in: ${scope.textContent.slice(0, 400)}`);
  return scope.all((n) => n.attributes.id === l.attributes.for)[0];
}
const fieldOf = (scope, label) => {
  let x = byLabel(scope, label);
  while (x && !x.is('field')) x = x.parentNode;
  return x;
};
const type = (input, value) => input.fire('input', { target: { value } });
/** Words as a test writes them: Intl's thin and no-break spaces (around a range's dash) as plain ones. */
const plain = (s) => s.replace(/[   ]/g, ' ');
const status = (s) => plain(s.all((n) => n.attributes.role === 'status')[0].textContent);
/** Sends the sheet's form, once what was typed is drawn, as a person presses Check. */
const submit = async (s) => {
  await settle();
  s.all((n) => n.localName === 'form')[0].fire('submit');
  await settle(300);
};
/** The sheet opened from "What it cost". */
async function opened(at) {
  const b = button(at, 'Check against a bill');
  assert.ok(b, `no "Check against a bill" in: ${at.textContent.slice(0, 600)}`);
  b.click();
  await settle(400);
  const s = sheet(at);
  assert.ok(s, 'the sheet is open');
  return s;
}
const rows = (s) => s.all((n) => n.localName === 'table' && n.is('ebill-table'))[0]?.all((n) => n.localName === 'tbody')[0].all((n) => n.localName === 'tr') ?? [];
const cells = (tr) => tr.all((n) => (n.localName === 'th' || n.localName === 'td') && n.parentNode === tr).map((n) => plain(n.textContent));

before(async () => {
  Date.now = () => NOW;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  dialog = await load('/src/kit/dialog.tsx');
  ({ EnergyPage } = await load('/src/pages/Energy.tsx'));
  ({ EnergySetupSection } = await load('/src/pages/settings/EnergySetup.tsx'));
  // The chunks loaded when shown or opened, loaded here once so that each test draws them at once.
  await load('/src/energy/costs.tsx');
  await load('/src/energy/bills/BillSheet.tsx');
});
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  Date.now = realNow;
  await done();
});
beforeEach(() => {
  system.setSystem(home);
  system.session.value = configure;
  format.formatPrefs.value = { timeZone: Z, temperature: 'celsius' };
  format.unitTable.value = {
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
  };
  live.devices.value = [mains, plug];
  energy = () => today();
  bills = () => [];
  posted = (body) => bill('eb_nov', body.from, body.to, body.amount, check({ fixed_price_hours: 3, flags: { spread: 2 }, estimated_wh: 4100, days_without_data: 2 }), { energy_kwh: body.energy_kwh, fixed: body.fixed, note: body.note });
  requests.length = 0;
  core();
});

test('a bill typed is sent as typed, and its check is said in words: the difference with its share, the energy and the standing charges beside it, each reason in a sentence', async () => {
  const at = await open();
  const s = await opened(at);
  assert.deepEqual(billCalls().map((r) => `${r.method} ${r.path}`), ['GET /energy/bills'], 'the bills kept are read');
  assert.match(s.textContent, /No bill typed in yet\./);
  // The period shown is its first guess: today.
  assert.equal(byLabel(s, 'First day').value ?? byLabel(s, 'First day').attributes.value, '2026-12-04');
  type(byLabel(s, 'First day'), '2026-11-01');
  type(byLabel(s, 'Last day'), '2026-11-30');
  type(byLabel(s, 'Amount'), '86,00');
  type(byLabel(s, 'Energy on the bill (optional)'), '312');
  type(byLabel(s, 'Standing charges (optional)'), '9.50');
  type(byLabel(s, 'Note (optional)'), ' November ');
  assert.equal(byLabel(s, 'Amount').parentNode.all((n) => n.is('input-suffix'))[0]?.textContent, 'EUR', "in the home's currency");
  requests.length = 0;
  await submit(s);
  assert.deepEqual(billCalls().map((r) => [r.method, r.path, r.body]), [['POST', '/energy/bills', { medium: 'electricity', from: '2026-11-01', to: '2026-11-30', amount: 86, energy_kwh: 312, fixed: 9.5, note: 'November' }]]);
  const said = status(s);
  for (const line of [
    'HomeSM counted €84.20 for Nov 1 – 30; your bill says €86.00: €1.80 more (2.1%).',
    'Energy: your bill says 312 kWh, HomeSM counted 301.2 kWh: 10.8 kWh more.',
    'Standing charges: your bill says €9.50, as HomeSM counted.',
    'What may explain a difference:',
    '3 hours took the fixed price, as the price device gave none.',
    '2 hours hold energy spread across a gap.',
    'Estimates hold 4.1 kWh.',
    '2 days had no figures.',
  ])
    assert.ok(said.includes(line), `${line}\n${said}`);
  // And it is kept, listed by its days with its difference.
  assert.deepEqual(rows(s).map(cells), [['Nov 1 – 30November', '€86.00', '€1.80 more (2.1%)', 'Remove']]);
  // One day and a bill below HomeSM's figures, its reasons singular.
  posted = (body) => bill('eb_one', body.from, body.to, body.amount, check({ cost: 2.5, difference: { cost: -0.5, share: -25 }, days_without_tariff: 1, fixed_price_hours: 1 }));
  type(byLabel(s, 'First day'), '2026-12-01');
  type(byLabel(s, 'Last day'), '2026-12-01');
  type(byLabel(s, 'Amount'), '2');
  type(byLabel(s, 'Energy on the bill (optional)'), '');
  type(byLabel(s, 'Standing charges (optional)'), '');
  await submit(s);
  const one = status(s);
  assert.ok(one.includes('HomeSM counted €2.50 for Dec 1; your bill says €2.00: €0.50 less (25%).'), one);
  assert.ok(one.includes('1 hour took the fixed price, as the price device gave none.') && one.includes('1 day was before the first price was set, so nothing priced it.'), one);
  assert.ok(!one.includes('Energy:') && !one.includes('Standing charges:'), 'nothing of what the bill does not give');
  assert.deepEqual(rows(s).map((r) => cells(r)[0]), ['Dec 1', 'Nov 1 – 30November'], 'the newest last day first');
});

test('the % is never said with a zero figure, nor where the difference reads as nothing; a bill with no price says so', async () => {
  bills = () => [
    bill('eb_credit', '2026-10-01', '2026-10-31', 0, check({ cost: 3.1, difference: { cost: -3.1 } })),
    bill('eb_odd', '2026-09-01', '2026-09-30', 0, check({ cost: 3.1, difference: { cost: -3.1, share: -100 } })),
    bill('eb_same', '2026-08-01', '2026-08-31', 86, check({ cost: 86.004, difference: { cost: -0.004, share: -0.005, energy_kwh: 0.01 } }), { energy_kwh: 301.2 }),
    bill('eb_none', '2025-12-01', '2026-01-31', 50, check({ currency: undefined, energy_cost: undefined, fixed_cost: undefined, cost: undefined, difference: {}, days_without_tariff: 62 })),
  ];
  const at = await open();
  const s = await opened(at);
  assert.deepEqual(
    rows(s).map((r) => cells(r).slice(0, 3)),
    [
      ['Oct 1 – 31', '€0.00', '€3.10 less'],
      ['Sep 1 – 30', '€0.00', '€3.10 less'],
      ['Aug 1 – 31', '€86.00', 'as counted'],
      ['Dec 1, 2025 – Jan 31, 2026', '€50.00', 'no price'],
    ],
  );
  const show = async (days) => {
    rows(s).find((r) => cells(r)[0] === days).all((n) => n.localName === 'button')[0].click();
    await settle();
    return status(s);
  };
  assert.ok((await show('Oct 1 – 31')).startsWith('HomeSM counted €3.10 for Oct 1 – 31; your bill says €0.00: €3.10 less.'));
  assert.ok(!(await show('Sep 1 – 30')).includes('%'), 'no share of a bill of 0, whatever the answer says');
  const same = await show('Aug 1 – 31');
  assert.ok(same.includes('HomeSM counted €86.00 for Aug 1 – 31, as your bill says.') && same.includes('Energy: your bill says 301.2 kWh, as HomeSM counted.') && !same.includes('%'), same);
  const none = await show('Dec 1, 2025 – Jan 31, 2026');
  assert.ok(none.includes('HomeSM has no price for Dec 1, 2025 – Jan 31, 2026, so your bill’s €50.00 cannot be compared.') && none.includes('62 days were before the first price was set, so nothing priced them.'), none);
});

test('what is wrong is said at its field, before sending and as the core refuses it; a full home says so', async () => {
  const at = await open();
  const s = await opened(at);
  type(byLabel(s, 'Last day'), '2026-11-30');
  type(byLabel(s, 'First day'), '2026-12-01');
  type(byLabel(s, 'Energy on the bill (optional)'), 'lots');
  requests.length = 0;
  await submit(s);
  assert.deepEqual(billCalls(), [], 'nothing sent');
  assert.match(fieldOf(s, 'Amount').textContent, /Type the bill’s amount\./);
  assert.match(fieldOf(s, 'Last day').textContent, /The last day is before the first\./);
  assert.match(fieldOf(s, 'Energy on the bill (optional)').textContent, /Type a number, such as 86\.50\./);
  type(byLabel(s, 'First day'), '2026-11-01');
  type(byLabel(s, 'Energy on the bill (optional)'), '');
  type(byLabel(s, 'Amount'), '86');
  posted = () => refused(422, 'invalid', '/to');
  await submit(s);
  assert.match(fieldOf(s, 'Last day').textContent, /Not accepted: invalid/);
  posted = () => refused(409, 'conflict');
  await submit(s);
  assert.match(s.textContent, /A home keeps at most 500 bills: remove one first\./);
});

test('a bill is removed only after a question naming its days', async () => {
  bills = () => [bill('eb_nov', '2026-11-01', '2026-11-30', 86, check()), bill('eb_oct', '2026-10-01', '2026-10-31', 98.4, check())];
  const at = await open();
  const s = await opened(at);
  requests.length = 0;
  button(rows(s)[1], 'Remove').click();
  await settle();
  const q = question(at);
  assert.equal(plain(q.all((n) => n.localName === 'h2')[0].textContent), 'Remove the bill for Oct 1 – 31?');
  assert.match(q.textContent, /Only the bill typed in goes; HomeSM’s figures stay as they are\./);
  assert.deepEqual(billCalls(), [], 'not before the answer');
  button(q, 'Cancel').click();
  await settle();
  assert.deepEqual(billCalls(), []);
  assert.equal(rows(s).length, 2);
  button(rows(s)[1], 'Remove').click();
  await settle();
  button(question(at), 'Remove').click();
  await settle(300);
  assert.deepEqual(billCalls().map((r) => `${r.method} ${r.path}`), ['DELETE /energy/bills/eb_oct']);
  assert.deepEqual(rows(s).map((r) => cells(r)[0]), ['Nov 1 – 30']);
});

test('the sheet only for whoever sees the home’s whole figures, Check and Remove only for configure', async () => {
  bills = () => [bill('eb_nov', '2026-11-01', '2026-11-30', 86, check())];
  // A member who sees the grid meter: the bills and their checks, nothing to type, nothing to remove.
  system.session.value = member;
  let at = await open();
  let s = await opened(at);
  assert.equal(rows(s).length, 1);
  assert.equal(button(s, 'Check'), undefined);
  assert.ok(!s.all((n) => n.localName === 'label' && n.textContent === 'Amount').length, 'no form');
  assert.equal(button(s, 'Remove'), undefined);
  assert.match(s.textContent, /The bills typed in, each beside HomeSM’s figures for its days\./);
  // Without the home's figures (no grid or home part seen), no sheet, unless an administrator.
  energy = () => today({ grid: undefined, home: undefined });
  at = await open();
  assert.ok(at.textContent.includes('What it cost'), 'the card is drawn');
  assert.equal(button(at, 'Check against a bill'), undefined);
  system.session.value = configure;
  at = await open();
  assert.equal(button(at, 'Check against a bill'), undefined, 'configure is not enough');
  system.session.value = admin;
  at = await open();
  s = await opened(at);
  assert.ok(button(s, 'Check'));
  // Refused the bills (403): said, and nothing to type.
  system.session.value = configure;
  energy = () => today();
  bills = () => refused(403, 'forbidden');
  at = await open();
  s = await opened(at);
  assert.match(s.textContent, /Bills are kept for whoever sees the whole home’s figures\./);
  assert.equal(button(s, 'Check'), undefined);
  assert.equal(button(s, 'Try again'), undefined);
});

test("Settings › Energy's prices open the same sheet for last month's bill", async () => {
  const at = await draw(h('div', null, h(EnergySetupSection, {}), h(dialog.ConfirmHost, {})));
  drawn.push(at);
  await settle(400);
  button(at, 'Check against a bill').click();
  await settle(400);
  const s = sheet(at);
  assert.ok(s);
  const value = (label) => byLabel(s, label).value ?? byLabel(s, label).attributes.value;
  assert.deepEqual([value('First day'), value('Last day')], ['2026-11-01', '2026-11-30']);
  assert.ok(!s.all((n) => n.localName === 'label' && n.textContent === 'The bill is for').length, 'electricity alone: no choice of medium');
  assert.ok(billCalls().some((r) => r.method === 'GET'));
});

test('nothing of it is in the first load: the sheet is a chunk of its own, loaded when opened from What it cost or Settings › Energy', () => {
  const src = new URL('../src/', import.meta.url);
  const walk = (dir) => readdirSync(dir).flatMap((n) => (statSync(join(dir, n)).isDirectory() ? walk(join(dir, n)) : [join(dir, n)]));
  const all = walk(src.pathname.replace(/^\/([A-Za-z]:)/, '$1')).filter((f) => /\.(ts|tsx)$/.test(f));
  const naming = (re, self) => all.filter((f) => !f.replace(/\\/g, '/').endsWith(self) && re.test(readFileSync(f, 'utf8'))).map((f) => f.replace(/\\/g, '/').replace(/^.*\/src\//, '')).sort();
  assert.deepEqual(naming(/bills\/BillSheet'/, 'bills/BillSheet.tsx'), ['energy/costs.tsx', 'pages/settings/energySetup/Tariffs.tsx']);
  assert.match(readFileSync(new URL('../src/energy/costs.tsx', import.meta.url), 'utf8'), /lazyPart\(\(\) => import\('\.\/bills\/BillSheet'\)/);
  assert.match(readFileSync(new URL('../src/pages/settings/energySetup/Tariffs.tsx', import.meta.url), 'utf8'), /lazyPart\(\(\) => import\('\.\.\/\.\.\/\.\.\/energy\/bills\/BillSheet'\)/);
  // costs.tsx names the sheet's type only (import type), so its chunk does not carry the sheet.
  assert.doesNotMatch(readFileSync(new URL('../src/energy/costs.tsx', import.meta.url), 'utf8'), /^import (?!type).*bills\/BillSheet/m);
});

test('the sheet offers electricity only, the one medium the core checks, in a home with gas and water too; a medium refused is said in its own words, never the core’s', async () => {
  roleParts = [
    { device: 'd_gas', part: 'main', role: 'gas', source: 'set', fits: ['gas'], invert: false, excluded: false, net: false },
    { device: 'd_water', part: 'main', role: 'water', source: 'set', fits: ['water'], invert: false, excluded: false, net: false },
  ];
  try {
    const at = await draw(h('div', null, h(EnergySetupSection, {}), h(dialog.ConfirmHost, {})));
    drawn.push(at);
    await settle(400);
    button(at, 'Check against a bill').click();
    await settle(400);
    const s = sheet(at);
    assert.ok(!s.all((n) => n.localName === 'label' && n.textContent === 'The bill is for').length, 'no choice of medium');
    assert.match(s.textContent, /HomeSM checks electricity bills\./);
    type(byLabel(s, 'Amount'), '86');
    requests.length = 0;
    posted = () => ({ refusedWith: 422, error: { code: 'invalid', field: '/medium', message: 'electricity: only an electricity bill can be checked' } });
    await submit(s);
    assert.equal(billCalls()[0].body.medium, 'electricity');
    assert.doesNotMatch(s.textContent, /only an electricity bill can be checked/);
    assert.ok(s.all((n) => n.attributes.role === 'alert' && n.textContent === 'HomeSM checks electricity bills.').length, s.textContent);
  } finally {
    roleParts = [];
  }
});

test('no form before the bills list has answered, so none flashes before a 403', async () => {
  system.session.value = admin;
  let answer;
  bills = () => new Promise((r) => (answer = r));
  const at = await open();
  const s = await opened(at);
  assert.equal(button(s, 'Check'), undefined, 'nothing to type while the list is read');
  assert.ok(!s.all((n) => n.localName === 'label' && n.textContent === 'Amount').length);
  answer([]);
  await settle(300);
  assert.ok(button(sheet(at), 'Check'), 'then the form');
});

test('a typed amount read two ways is read by the locale: its grouping mark between groups of three, else a decimal mark', async () => {
  const { typedNumber } = await load('/src/energy/bills/BillSheet.tsx');
  assert.equal(typedNumber('1,234', 'en-US'), 1234);
  assert.equal(typedNumber('1,234', 'de-DE'), 1.234);
  assert.equal(typedNumber('1.234', 'en-US'), 1.234);
  assert.equal(typedNumber('1.234', 'de-DE'), 1234);
  assert.equal(typedNumber('1,234,567', 'en-US'), 1234567);
  assert.equal(typedNumber('86,5', 'en-US'), 86.5, 'not groups of three: a decimal mark');
  assert.equal(typedNumber('1.234,56', 'en-US'), 1234.56, 'both marks: the later is the decimal');
  assert.equal(typedNumber('1 234,50', 'pl-PL'), 1234.5);
  assert.equal(typedNumber('1 234,5', 'fr-FR'), 1234.5);
  assert.equal(typedNumber('1,2,3', 'de-DE'), null);
});
