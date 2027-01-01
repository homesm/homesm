// The rule editor's text view (docs/contracts/rules.md, "The text view") with
// calendars in rules: a calendar trigger with its moment and its
// filters, the calendar and day functions, `calendars(…)` and the event's
// lists are printed and read back to the same document, the repository's
// own example rule included, which shows no "?" in the text.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, test } from 'node:test';
import { done, load } from './harness.mjs';

let parse;

before(async () => {
  const system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'] });
  system.people.value = [
    { id: 'u_amy', name: 'Amy' },
    { id: 'u_ben', name: 'Ben' },
    { id: 'u_mia', name: 'Mia' },
  ];
  const live = await load('/src/state/live.ts');
  live.devices.value = [
    { id: 'd_family', name: 'Family', kind: 'calendar', module: 'calendars', place: 'p_home', parts: [{ id: 'main', capabilities: [{ capability: 'calendar' }] }] },
    { id: 'd_school', name: 'School', kind: 'calendar', module: 'calsync', place: 'p_home', parts: [{ id: 'main', capabilities: [{ capability: 'calendar' }] }] },
    { id: 'd_shopping', name: 'Shopping', kind: 'list', module: 'lists', place: 'p_home', parts: [{ id: 'main', capabilities: [{ capability: 'list' }] }] },
  ];
  parse = await load('/src/editor/parse.ts');
});
after(done);

const roundTrip = (doc) => {
  const text = parse.printDoc(doc);
  const back = parse.parseDoc(text, doc);
  assert.ok('doc' in back, `${back.error}\n${text}`);
  return { text, back: back.doc };
};

test("the repository's example rule reads back from its text", () => {
  const doc = JSON.parse(readFileSync(new URL('../../contracts/examples/rules/what-to-buy-before-the-store.rule.json', import.meta.url), 'utf8'));
  const { text, back } = roundTrip(doc);
  assert.ok(text.includes('calendar [Family] starts 30 min before, words any ("store", "shop")  #soon'), text);
  assert.ok(text.includes('{trigger.event_title}: {list_items(trigger.event_lists)}'), text);
  assert.ok(!text.includes('?'), text);
  assert.deepEqual(back.when, doc.when);
  assert.deepEqual(back.then, doc.then);
});

test('every moment and filter of a calendar trigger, and the calendar and day functions, read back', () => {
  const triggers = [
    { id: 'a', kind: 'calendar', moment: 'ends', offset: 'PT1H', calendars: ['d_family', 'holidays:DE-MV'], people: ['u_mia', 'u_ben'], tags: ['swim'], place: 'Pool', all_day: false, busy: true, status: ['confirmed', 'tentative'], skip: 'any_rule', catch_up: { policy: 'late', within: 'PT30M' } },
    { id: 'b', kind: 'calendar', moment: 'day', day: -1, of: 'ends', at: '19:00', calendars: ['d_school'], words: { match: 'none', words: ['exam'] }, skip: 'none', catch_up: { policy: 'skip' } },
    { id: 'c', kind: 'calendar', moment: 'changed', fields: ['title', 'starts'], all_day: true, events: ['k2f9@homesm'] },
    { id: 'd', kind: 'calendar', moment: 'busy', person: 'u_amy', gap: 'PT10M', busy: false },
    { id: 'e', kind: 'calendar', moment: 'day_type', person: 'u_mia', to: 'school_holiday' },
    { id: 'f', kind: 'calendar', moment: 'reminder' },
    { id: 'g', kind: 'calendar', moment: 'starts', offset: '-P1D' },
  ];
  const doc = {
    format: 1,
    type: 'rule',
    id: 'cal_all',
    name: 'Calendars',
    enabled: true,
    when: triggers,
    if: { op: 'and', args: [{ fn: 'is_workday', args: [{ fn: 'now' }, { person: 'u_amy' }] }, { op: 'not', args: [{ fn: 'calendar_has', args: [{ calendars: ['d_family'] }, { fn: 'now' }, { fn: 'today_at', args: [{ time_of_day: '23:59' }] }, { text: 'dentist' }] }] }] },
    then: [
      {
        id: 'tell',
        do: 'notify',
        to: ['u_ben'],
        message: [
          { text: 'Today: ' },
          { expr: { fn: 'events', args: [{ calendars: ['d_family', 'holidays:DE-MV'] }, { fn: 'today_at', args: [{ time_of_day: '00:00' }] }, { fn: 'today_at', args: [{ time_of_day: '23:59' }] }] } },
          { text: '; next: ' },
          { expr: { fn: 'next_event', args: [{ calendars: [] }] } },
          { text: '; ' },
          { expr: { fn: 'list_items', args: [{ text: 'd_shopping' }] } },
        ],
      },
    ],
  };
  const { text, back } = roundTrip(doc);
  for (const line of ['calendar [Family], "holidays:DE-MV" ends 1 h after, for ([Mia], [Ben]), tags ("swim"), place "Pool", timed, busy only, status (confirmed, tentative), skip any rule, catch up late 30 min  #a', 'calendar [School] day -1 of ends at 19:00, words none ("exam"), skip none, catch up skip  #b', 'calendar busy [Amy] gap 10 min, free only  #d', 'calendar day type [Mia] to school_holiday  #e', 'list_items([Shopping])', 'calendars()'])
    assert.ok(text.includes(line), `${line}\n${text}`);
  assert.ok(!text.includes('?'), text);
  assert.deepEqual(back.when, doc.when);
  assert.deepEqual(back.if, doc.if);
  assert.deepEqual(back.then, doc.then);
});

test("the preview with no moment in its 14 days lists the first one within the horizon (the evening before school holidays)", async () => {
  const card = await load('/src/editor/calendar.tsx');
  const next = { trigger: 't', calendar: 'holidays:DE-MV:bbs', occurrence: 'school_20261221', moment: 'day', at: '2026-12-20T19:00:00Z', title: 'Christmas holidays' };
  const one = { ...next, at: '2026-11-26T19:00:00Z' };
  assert.deepEqual(card.momentsShown({ from: '', to: '', moments: [], more: false, next }), [next]);
  assert.deepEqual(card.momentsShown({ from: '', to: '', moments: [one], more: false }), [one]);
  assert.deepEqual(card.momentsShown({ from: '', to: '', moments: [], more: false }), []);
  assert.deepEqual(card.momentsShown(null), []);
});

test('a rule names the school layer by its id in quotes: the evening before school holidays', () => {
  const doc = {
    format: 1,
    type: 'rule',
    id: 'school_eve',
    name: 'School holidays tomorrow',
    enabled: true,
    when: [{ id: 's', kind: 'calendar', moment: 'day', day: -1, at: '19:00', calendars: ['holidays:DE-MV:bbs'] }],
    then: [{ id: 'tell', do: 'notify', to: ['u_ben'], message: [{ expr: { fn: 'events', args: [{ calendars: ['holidays:DE-MV:bbs'] }, { fn: 'now' }, { fn: 'today_at', args: [{ time_of_day: '23:59' }] }] } }] }],
  };
  const { text, back } = roundTrip(doc);
  for (const line of ['calendar "holidays:DE-MV:bbs" day -1 at 19:00  #s', 'events(calendars(\\"holidays:DE-MV:bbs\\")']) assert.ok(text.includes(line), `${line}\n${text}`);
  assert.deepEqual(back.when, doc.when);
  assert.deepEqual(back.then, doc.then);
});

test("a rule's sentence states the number it holds: a power typed in watts reads in kW, never rounded", async () => {
  const home = await load('/src/editor/home.ts');
  const format = await load('/src/text/format.ts');
  format.unitTable.value = {
    ...format.unitTable.value,
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
    watt: { symbol: 'W', quantity: 'power', factor: 1, offset: 0 },
    kilowatt: { symbol: 'kW', quantity: 'power', factor: 1000, offset: 0 },
  };
  for (const [w, said] of [
    [1999, '1.999 kW'],
    [1234, '1.234 kW'],
    [1050, '1.05 kW'],
    [2000, '2 kW'],
    [1995, '1.995 kW'],
    [2004, '2.004 kW'],
    [850, '850 W'],
  ]) {
    assert.equal(home.literalText({ number: w, unit: 'watt' }), said, `${w} W`);
  }
  assert.equal(home.literalText({ number: 12345 }, { unit: 'watt_hour' }), '12.345 kWh');
  // A reading shown elsewhere is rounded as energy and power are.
  assert.equal(format.quantity(1999, 'watt', 2), '2 kW');
});

test("a typed number reads with every decimal in its own unit or its 1,000-multiple; converted to another temperature unit, with two", async () => {
  const home = await load('/src/editor/home.ts');
  const format = await load('/src/text/format.ts');
  format.unitTable.value = {
    ...format.unitTable.value,
    watt: { symbol: 'W', quantity: 'power', factor: 1, offset: 0 },
    kilowatt: { symbol: 'kW', quantity: 'power', factor: 1000, offset: 0 },
    celsius: { symbol: '°C', quantity: 'temperature', factor: 1, offset: 0 },
    fahrenheit: { symbol: '°F', quantity: 'temperature', factor: 0.5555555555555556, offset: -17.77777777777778 },
  };
  const prefs = format.formatPrefs.value;
  // Intl writes "21.11°C" where the region does; the number is what is compared.
  const said = (e, info) => home.literalText(e, info).replace(/\s/g, ' ');
  try {
    format.formatPrefs.value = { ...prefs, temperature: 'celsius' };
    assert.equal(said({ number: 1999, unit: 'watt' }), '1.999 kW');
    assert.match(said({ number: 70, unit: 'fahrenheit' }), /^21\.11 ?°C$/);
    assert.match(said({ number: 21.375, unit: 'celsius' }), /^21\.375 ?°C$/);
    format.formatPrefs.value = { ...prefs, temperature: 'fahrenheit' };
    assert.match(said({ number: 21.3, unit: 'celsius' }), /^70\.34 ?°F$/);
    assert.match(said({ number: 21.37 }, { unit: 'celsius' }), /^70\.47 ?°F$/);
    assert.match(said({ number: 70.125, unit: 'fahrenheit' }), /^70\.125 ?°F$/);
  } finally {
    format.formatPrefs.value = prefs;
  }
});

test("a typed number keeps every decimal in a unit that only moves its decimal point: a price in hundredths, a data rate, milliseconds", async () => {
  const home = await load('/src/editor/home.ts');
  const format = await load('/src/text/format.ts');
  format.unitTable.value = {
    ...format.unitTable.value,
    money_per_kilowatt_hour: { symbol: '/kWh', quantity: 'energy_price', factor: 1, offset: 0 },
    hundredth_per_kilowatt_hour: { symbol: 'c/kWh', quantity: 'energy_price', factor: 0.01, offset: 0 },
    bit_per_second: { symbol: 'bit/s', quantity: 'data_rate', factor: 1, offset: 0 },
    kilobit_per_second: { symbol: 'kbit/s', quantity: 'data_rate', factor: 1000, offset: 0 },
    megabit_per_second: { symbol: 'Mbit/s', quantity: 'data_rate', factor: 1000000, offset: 0 },
    gigabit_per_second: { symbol: 'Gbit/s', quantity: 'data_rate', factor: 1000000000, offset: 0 },
    millisecond: { symbol: 'ms', quantity: 'time', factor: 0.001, offset: 0 },
    second: { symbol: 's', quantity: 'time', factor: 1, offset: 0 },
  };
  const said = (e) => home.literalText(e).replace(/\s/g, ' ');
  assert.equal(said({ number: 0.08125, unit: 'money_per_kilowatt_hour' }), '8.125 c/kWh');
  assert.equal(said({ number: 0.28675, unit: 'money_per_kilowatt_hour' }), '28.675 c/kWh');
  assert.match(said({ number: 1550000, unit: 'bit_per_second' }), /^1\.55 ?Mb/);
  assert.match(said({ number: 1234567, unit: 'bit_per_second' }), /^1\.234567 ?Mb/);
  assert.match(said({ number: 0.0125, unit: 'second' }), /^12\.5 ?ms$/);
  // A reading shown elsewhere is rounded as such readings are.
  assert.equal(format.quantity(0.08125, 'money_per_kilowatt_hour'), '8.13 c/kWh');
});

test('a condition on how many of a group are open is shown as its formula, not taken for one value of a device', async () => {
  const say = await load('/src/editor/say.tsx');
  const open = { target: { place: 'p_home', kind: 'contact_sensor' }, capability: 'contact', value: 'open' };
  const count = { count: open.target, capability: open.capability, value: open.value };
  const names = { names: open.target, capability: open.capability, value: open.value };
  for (const e of [{ op: 'gt', args: [count, { number: 0 }] }, { op: 'between', args: [count, { number: 1 }, { number: 3 }] }]) assert.equal(say.condKind(e), 'expr');
  assert.equal(say.condKind({ op: 'gt', args: [{ value: { device: 'd_family', part: 'main', capability: 'calendar', value: 'now' } }, { number: 0 }] }), 'compare');
  // In a message they stand in angle quotes, as every value.
  assert.match(say.textShown([{ text: 'Open now: ' }, { expr: names }, { text: ', ' }, { expr: count }]), /^Open now: ‹names\(.*contact\.open\)›, ‹count\(.*contact\.open\)›$/);
});
