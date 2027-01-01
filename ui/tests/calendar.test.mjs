// The Calendar tab (docs/development/ui.md, "The Calendar tab"): the add
// field's calendar mode (people, a short weekday, a repeat, a length, no
// quantity) in several languages, Lists' reading unchanged; days and times in
// the home's zone across summer time; the first day of the week by region
// (a de-DE or fr-FR browser on Monday) unless chosen; an item of several
// days as one bar and once in Upcoming; both times of an event in another
// zone, a flight's, and times where the person is while away;
// UNTIL as a UTC date-time for a timed event; overlapping events side by
// side; the phone's bar by rights; the weather at an event's place in its
// sheet and on the agenda card, never asked for an item at `busy`; clashes
// (clash.ts, clash-read.ts): the rules, the marks, the sheet's note and the
// typed field's chip; and the canary: an item the core gives at `busy` never
// shows a title on the agenda card, the wall panel's board or the tab, nor in
// a clash's words, whatever else came with it.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, everyLanguage, load, refused, requests, servedTexts, settle } from './harness.mjs';

const CANARY = 'CANARY-7f3 doctor';
let system, read, time, words, views, parts, bar;

before(async () => {
  system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_kitchen', name: 'Kitchen panel' }, rights: { home: 'see' } };
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'] });
  read = await load('/src/lists/shop/read.ts');
  time = await load('/src/calendar/time.ts');
  words = await load('/src/lists/todo/words.ts');
  views = await load('/src/calendar/views.tsx');
  parts = await load('/src/calendar/parts.tsx');
  bar = await load('/src/shell/bar.ts');
});
after(done);
beforeEach(() => {
  requests.length = 0;
});

// Wednesday 25 November 2026, 10:00 in London.
const NOW = Date.UTC(2026, 10, 25, 9, 0);
const people = [
  { id: 'u_amy', name: 'Amy' },
  { id: 'u_ben', name: 'Ben' },
];
const reading = async (lang, text) => read.read(text, { words: await read.loadWords(lang), people, now: NOW, calendar: true });

test('the add field’s example names one of the home’s own people, and reads as what it says, in every language', async () => {
  const system = await load('/src/state/system.ts');
  const { exampleFor } = await load('/src/lists/example.ts');
  const { setLanguage } = await load('/src/text/t.ts');
  const session = system.session.value;
  system.session.value = { person: { id: 'u_eva', name: 'Eva Miller' } };
  const eva = { id: 'u_eva', name: 'Eva Miller' };
  const mia = { id: 'u_mia', name: 'Mia Miller', child: true };
  const leo = { id: 'u_leo', name: 'Leo Miller' };
  for (const lang of [...Object.keys(everyLanguage()), 'en']) {
    servedTexts(lang);
    await setLanguage(lang);
    system.people.value = [eva, leo, mia];
    const r = read.read(exampleFor('cal.add_hint'), { words: await read.loadWords(lang), people: system.people.value, now: NOW, calendar: true });
    assert.deepEqual([r.people?.[0]?.id, r.due, r.repeat?.freq], ['u_mia', { day: '2026-11-27', at: '17:00' }, 'WEEKLY'], lang);
  }
  assert.equal(exampleFor('shop.placeholder.chores'), 'Water the plants @Mia…');
  system.people.value = [{ id: 'u_panel', name: 'Kitchen', panel: 'pn_kitchen' }, eva, leo];
  assert.equal(exampleFor('cal.add_hint'), 'Swimming @Leo Fri 17:00 weekly');
  system.people.value = [eva];
  assert.equal(exampleFor('cal.add_hint'), 'Swimming @Eva Fri 17:00 weekly');
  system.people.value = null;
  assert.equal(exampleFor('cal.add_hint'), 'Swimming Fri 17:00 weekly');
  assert.equal(exampleFor('shop.placeholder.chores'), 'Water the plants…');
  system.session.value = session;
});

test('the add field reads an event in the calendar mode, in several languages', async () => {
  const en = await reading('en', 'Swimming @Amy Fri 17:00 weekly');
  assert.deepEqual(en, { text: 'Swimming', people: [{ id: 'u_amy', name: 'Amy' }], due: { day: '2026-11-27', at: '17:00' }, repeat: { freq: 'WEEKLY', every: 1, days: [] } });
  assert.deepEqual(await reading('en', 'Football @Amy @Ben Fri 16:30 1 h every 2 weeks'), {
    text: 'Football',
    people: [
      { id: 'u_amy', name: 'Amy' },
      { id: 'u_ben', name: 'Ben' },
    ],
    due: { day: '2026-11-27', at: '16:30' },
    minutes: 60,
    repeat: { freq: 'WEEKLY', every: 2, days: [] },
  });
  // "every Monday" gives the day too; a length beside a time written with minutes.
  assert.deepEqual(await reading('en', 'Piano every Monday 16:00 45 min'), { text: 'Piano', due: { day: '2026-11-30', at: '16:00' }, minutes: 45, repeat: { freq: 'WEEKLY', every: 1, days: ['MO'] } });
  assert.deepEqual(await reading('de', 'Schwimmen Fr 17:00 wöchentlich 1,5 Std'), { text: 'Schwimmen', due: { day: '2026-11-27', at: '17:00' }, minutes: 90, repeat: { freq: 'WEEKLY', every: 1, days: [] } });
  assert.deepEqual(await reading('pl', 'Basen pt 17:00 co tydzień 2 godz'), { text: 'Basen', due: { day: '2026-11-27', at: '17:00' }, minutes: 120, repeat: { freq: 'WEEKLY', every: 1, days: [] } });
  assert.deepEqual(await reading('it', 'Nuoto ven 17:00 ogni settimana 30 min'), { text: 'Nuoto', due: { day: '2026-11-27', at: '17:00' }, minutes: 30, repeat: { freq: 'WEEKLY', every: 1, days: [] } });
  // No quantity in the calendar's mode: "2 tickets" stays words.
  assert.equal((await reading('en', 'Buy 2 tickets')).text, 'Buy 2 tickets');
  // A reading dropped stays in the text.
  const kept = read.read('Swimming weekly', { words: await read.loadWords('en'), now: NOW, calendar: true, kept: { repeat: true } });
  assert.deepEqual(kept, { text: 'Swimming weekly' });
});

test('words that belong together are read as one', async () => {
  const monday = { text: 'Yoga', due: { day: '2026-11-30' }, repeat: { freq: 'WEEKLY', every: 1, days: ['MO'] } };
  for (const [lang, said] of [['fr', 'tous les lundis'], ['es', 'todos los lunes'], ['es', 'los lunes'], ['it', 'tutti i lunedì'], ['pt', 'todas as segundas'], ['sv', 'varje måndag']]) assert.deepEqual(await reading(lang, `Yoga ${said}`), monday, said);
  assert.deepEqual(await reading('fr', 'Yoga tous les 2 jours'), { text: 'Yoga', repeat: { freq: 'DAILY', every: 2, days: [] } });
  for (const [lang, said, day] of [['sv', 'i dag', 25], ['sv', 'i morgon', 26], ['da', 'i morgen', 26], ['nb', 'i dag', 25], ['fr', 'après demain', 27]]) assert.deepEqual(await reading(lang, `Yoga ${said}`), { text: 'Yoga', due: { day: `2026-11-${day}` } }, said);
});

test('every language reads its own today, tomorrow and every Tuesday', async () => {
  const { languages } = await load('/src/text/t.ts');
  for (const lang of languages) {
    const words = await read.loadWords(lang);
    const first = (list) => list.split(' ')[0].replaceAll('_', ' ');
    const said = (what) => read.read(`Yoga ${what}`, { words, now: NOW, calendar: true });
    assert.deepEqual(said(first(words.words.today)), { text: 'Yoga', due: { day: '2026-11-25' } }, lang);
    assert.deepEqual(said(first(words.words.tomorrow)), { text: 'Yoga', due: { day: '2026-11-26' } }, lang);
    assert.deepEqual(said(`${first(words.words.repeat.every)} ${words.days[1]}`), { text: 'Yoga', repeat: { freq: 'WEEKLY', every: 1, days: ['TU'] }, due: { day: '2026-12-01' } }, lang);
  }
});

test("Lists' add field reads as before", async () => {
  const w = await read.loadWords('en');
  assert.deepEqual(read.read('2 kg flour', { words: w, now: NOW }), { text: 'flour', quantity: '2 kg' });
  // "Fri" alone is no day for a list; "Friday" is.
  assert.equal(read.read('milk Fri', { words: w, now: NOW }).due, undefined);
  assert.deepEqual(read.read('milk Friday', { words: w, now: NOW }).due, { day: '2026-11-27' });
});

test("days and times are the home's, across summer time", () => {
  // London: summer time begins 29 March 2026 at 01:00 (to 02:00), ends 25 October at 02:00 (to 01:00).
  assert.equal(new Date(time.instant('2026-03-28', 9 * 60)).toISOString(), '2026-03-28T09:00:00.000Z');
  assert.equal(new Date(time.instant('2026-03-29', 9 * 60)).toISOString(), '2026-03-29T08:00:00.000Z');
  // A time the change skips is the hour after.
  assert.equal(new Date(time.instant('2026-03-29', 60 + 30)).toISOString(), '2026-03-29T01:30:00.000Z');
  assert.equal(time.dayOf(Date.UTC(2026, 10, 25, 0, 30)), '2026-11-25');
  assert.equal(time.minuteOf(Date.UTC(2026, 10, 25, 0, 30)), 30);
  // The day summer time ends lasts 25 hours.
  assert.equal(time.startOf('2026-10-26') - time.startOf('2026-10-25'), 25 * 3600_000);
  assert.equal(time.isoWeek('2026-11-25'), 48);
  assert.equal(time.isoWeek('2027-01-01'), 53);
});

test('the week starts as the region says', () => {
  assert.equal(time.firstDay(), 6, 'English (the United States): Sunday');
  assert.equal(time.weekStart('2026-11-25', 0), '2026-11-23');
  assert.equal(time.weekStart('2026-11-25', 6), '2026-11-22');
});

test('a timed repeat ends with UNTIL in UTC, read back as the home day', () => {
  const endOf = (d) => time.startOf(time.addDays(d, 1)) - 1000;
  const r = words.writeRule({ freq: 'WEEKLY', every: 1, days: ['FR'], after: false, until: '2026-12-31' }, endOf);
  assert.equal(r.rule, 'FREQ=WEEKLY;BYDAY=FR;UNTIL=20261231T235959Z');
  assert.equal(words.readRule(r).until, '2026-12-31');
  // An all-day one keeps a date.
  assert.equal(words.writeRule({ freq: 'YEARLY', every: 1, days: [], after: false, until: '2030-01-01' }).rule, 'FREQ=YEARLY;UNTIL=20300101');
});

test('events that overlap stand side by side', () => {
  const at = (h, m) => new Date(time.instant('2026-11-25', h * 60 + m)).toISOString();
  const it = (id, a, b) => ({ kind: 'event', calendar: 'd_x', event: id, occurrence: id, starts: a, ends: b, all_day: false, detail: 'full', busy: true });
  const placed = views.pack([it('a', at(9, 0), at(10, 0)), it('b', at(9, 30), at(11, 0)), it('c', at(10, 0), at(10, 30)), it('d', at(12, 0), at(13, 0))], '2026-11-25');
  const by = Object.fromEntries(placed.map((p) => [p.it.event, [p.top, p.bottom, p.col, p.cols]]));
  assert.deepEqual(by, { a: [540, 600, 0, 2], b: [570, 660, 1, 2], c: [600, 630, 0, 2], d: [720, 780, 0, 1] });
});

test("the phone's bar follows the person's rights, and Chat takes Notifications' place", () => {
  const ids = (list) => list.map((n) => n.id);
  const items = ['home', 'lists', 'calendar', 'plan', 'automation', 'notifications', 'settings'].map((id) => ({ id, phone: true }));
  assert.deepEqual(ids(bar.phoneBar(items, false).bar), ['home', 'lists', 'calendar', 'notifications']);
  const admin = bar.phoneBar([...items.slice(0, 5), { id: 'devices', phone: true }, ...items.slice(5)], true);
  assert.deepEqual(ids(admin.bar), ['home', 'lists', 'automation', 'notifications']);
  assert.ok(ids(admin.more).includes('calendar'));
  const chat = items.map((n) => (n.id === 'notifications' ? { id: 'chat', phone: true } : n));
  assert.deepEqual(ids(bar.phoneBar(chat, false).bar), ['home', 'lists', 'calendar', 'chat']);
  // What the person's menu leaves out is not there: the next one takes its place.
  assert.deepEqual(ids(bar.phoneBar(items.filter((n) => n.id !== 'calendar'), false).bar), ['home', 'lists', 'plan', 'notifications']);
});

// ------------------------------------------------------------------ the canary

const calendars = [
  { id: 'd_family', name: 'Family', events: 3, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: false },
  { id: 'd_ben_work', name: 'Ben (Outlook)', events: 3, soon: 30, source: 'microsoft', owner: 'u_ben', colour: 'orange', level: 'busy', writable: false },
];
/** What a core answers a panel's person: Ben's private event at `busy`; and a wrong one that sends its title along. */
function core(withTitle) {
  answers((method, path) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }] };
    if (path === '/people') return [{ id: 'u_ben', name: 'Ben', colour: 'blue' }];
    if (path.startsWith('/lists/today')) return { lists: [], items: [] };
    if (path.startsWith('/calendar/items')) {
      const s = Date.now() + 2 * 3600_000;
      return {
        from: '',
        to: '',
        more: false,
        items: [
          { kind: 'event', calendar: 'd_ben_work', event: 'e1', occurrence: 'e1', starts: new Date(s).toISOString(), ends: new Date(s + 1800_000).toISOString(), all_day: false, detail: 'busy', busy: true, can: [], ...(withTitle ? { title: CANARY, place: 'Clinic' } : {}) },
          { kind: 'event', calendar: 'd_family', event: 'e2', occurrence: 'e2', starts: new Date(s - 3600_000).toISOString(), ends: new Date(s - 1800_000).toISOString(), all_day: false, detail: 'full', busy: true, title: 'Dinner', can: [] },
        ],
      };
    }
    return {};
  });
}

for (const withTitle of [false, true]) {
  test(`canary_card: the agenda card shows a busy item as Busy${withTitle ? ', even if a title came with it' : ''}`, async () => {
    core(withTitle);
    const { AgendaCard } = await load('/src/home/cards/agenda.tsx');
    const page = await draw(h(AgendaCard, { card: { type: 'agenda' }, size: 'large' }));
    await settle(200);
    const text = page.textContent;
    assert.ok(text.includes('Dinner'), text);
    assert.ok(text.includes('Busy'), text);
    assert.ok(!text.includes(CANARY) && !text.includes('Clinic'), text);
    assert.ok(requests.some((r) => r.path.startsWith('/calendar/items?')), "it reads the items at the person's level");
  });

  test(`canary_panel: the family board shows a busy item as Busy${withTitle ? ', even if a title came with it' : ''}`, async () => {
    core(withTitle);
    const { Board } = await load('/src/calendar/Board.tsx');
    const page = await draw(h(Board, { options: { days: 2, chores: false } }));
    await settle(200);
    const text = page.textContent;
    assert.ok(text.includes('Dinner'), text);
    assert.ok(text.includes('Busy'), text);
    assert.ok(!text.includes(CANARY) && !text.includes('Clinic'), text);
  });
}

test('canary_tab: a row of the tab says Busy for an item seen at busy, with neither its place nor its people, and its title at titles', async () => {
  const it = { kind: 'event', calendar: 'd_ben_work', event: 'e1', occurrence: 'e1', starts: '2026-11-25T11:00:00Z', ends: '2026-11-25T12:00:00Z', all_day: false, detail: 'busy', busy: true, title: CANARY };
  assert.equal(parts.titleOf(it), 'Busy');
  assert.equal(parts.titleOf({ ...it, detail: 'titles' }), CANARY);
  const row = await draw(h(parts.ItemRow, { it: { ...it, place: 'Clinic', people: ['u_ben'] }, all: calendars, onOpen: () => undefined }));
  assert.ok(row.textContent.includes('Busy') && !row.textContent.includes(CANARY) && !row.textContent.includes('Clinic'), row.textContent);
  assert.deepEqual(parts.peopleOf({ ...it, people: ['u_ben'] }), []);
  assert.equal(parts.placeOf({ ...it, detail: 'titles', place: 'Clinic' }), 'Clinic');
});

// ------------------------------------------------------------------ clashes

const MIA = { id: 'u_mia', name: 'Mia', colour: 'blue' };
const calOf = (id, x = {}) => ({ id, name: id, events: 0, soon: 30, source: 'homesm', owner: 'home', level: 'full', writable: true, state: 'ok', ...x });
const clashCals = [
  calOf('d_mia', { owner: 'u_mia', colour: 'blue' }),
  // The home's, made for Mia; the home's for nobody.
  calOf('d_school', { people: ['u_mia'], colour: 'green' }),
  calOf('d_house'),
  calOf('d_ben', { owner: 'u_ben' }),
  calOf('d_mia_work', { owner: 'u_mia', source: 'google', level: 'busy', writable: false }),
  calOf('d_trip', { owner: 'u_mia', mark: 'vacation' }),
  calOf('d_off', { owner: 'u_mia', mark: 'days_off' }),
];
/** Two days from now: the sheet checks a time from now on, so these tests do not depend on the day they run. */
const clashDay = (n = 0) => time.addDays(time.today(), 2 + n);
/** An hour of a day in the home (16.5 is 16:30). */
const hourOf = (hour, day = clashDay()) => new Date(time.instant(day, hour * 60)).toISOString();
const evOf = (id, calendar, from, to, x = {}, day = clashDay()) => ({ kind: 'event', calendar, event: id, occurrence: id, starts: hourOf(from, day), ends: hourOf(to, day), all_day: false, detail: 'full', busy: true, title: id, can: [], ...x });
/** The core for the clash tests: these items for any range, and what the sheet and the typed field read beside them; answers the reads' queries. */
function clashCore(items, own = () => undefined) {
  const reads = [];
  answers((method, path, body) => {
    const x = own(method, path, body);
    if (x !== undefined) return x;
    if (path.startsWith('/calendar/items')) {
      reads.push(new URLSearchParams(path.split('?')[1]));
      return { from: '', to: '', more: false, items };
    }
    if (path === '/holidays') return { countries: [] };
    if (path === '/holidays/settings') return { home: { areas: [] } };
    if (path === '/calendar/places') return { zones: [], used: [] };
    if (path.startsWith('/lists')) return [];
    if (path === '/people') return [MIA];
    return {};
  });
  return reads;
}
/** No word or attribute of a page holds the canary. */
function noCanary(page) {
  assert.ok(!page.textContent.includes(CANARY), page.textContent);
  for (const n of page.all(() => true)) for (const v of Object.values(n.attributes)) assert.ok(!String(v).includes(CANARY), `<${n.localName}> ${v}`);
}

test('canary_clash: an item at busy never puts its title into a clash mark, note, chip or toast, even if one came with it: "Mia is busy"', async () => {
  system.people.value = [MIA];
  const store = await load('/src/calendar/store.ts');
  store.calendars.value = clashCals;
  const clash = await load('/src/calendar/clash.ts');
  const month = await load('/src/calendar/month.tsx');
  const sheet = await load('/src/calendar/Sheet.tsx');
  const add = await load('/src/calendar/add.tsx');
  const ask = await load('/src/calendar/ask.tsx');
  const { toasts } = await load('/src/state/toasts.ts');
  // Mia's work calendar, seen at busy, and a title and place a wrong core sent along.
  const work = evOf('w1', 'd_mia_work', 16, 17, { detail: 'busy', title: CANARY, place: 'Clinic' });
  const swim = evOf('swim', 'd_mia', 16.5, 17.5, { can: ['edit', 'move', 'remove'] });
  const items = [work, swim];
  const map = clash.clashes(items, clashCals);
  const busy = `Mia is busy ${parts.timeText(work)}`;
  assert.equal(parts.clashWords(map.get('d_mia|swim')), busy);
  const event = { id: 'swim', calendar: 'd_mia', title: 'swim', starts: swim.starts, ends: swim.ends, all_day: false };
  clashCore([work], (method, path) => (path === '/calendars/d_mia/events/swim' ? event : undefined));
  const grid = await draw(h(views.TimeGrid, { days: [clashDay()], items, all: clashCals, clash: map, onOpen() {}, onSlot() {}, onMove() {}, types: new Map() }));
  assert.equal(grid.all((n) => n.is('cal-event') && n.attributes['aria-label']?.endsWith(busy)).length, 1, 'the grid says it');
  noCanary(grid);
  const up = await draw(h(views.Upcoming, { items, all: clashCals, clash: map, onOpen() {}, from: clashDay(), days: 7, types: new Map() }));
  assert.ok(up.textContent.includes(busy), up.textContent);
  noCanary(up);
  const mo = await draw(h(month.Month, { date: clashDay(), first: 0, items, all: clashCals, clash: map, onOpen() {}, onDay() {}, onDate() {}, types: new Map() }));
  noCanary(mo);
  // A new event's draft at that time: the sheet reads Mia's items.
  const draft = await draw(h(sheet.EventSheet, { draft: { calendar: 'd_mia', starts: hourOf(16.25), ends: hourOf(16.75), all_day: false }, all: clashCals, onClose() {} }));
  await settle(700);
  assert.ok(draft.all((n) => n.attributes.role === 'status')[0]?.textContent.includes(busy), draft.textContent.slice(0, 400));
  noCanary(draft);
  // The typed field.
  const chip = await draw(h(add.Reads, { r: { text: 'Dentist', due: { day: clashDay(), at: '16:15' } }, kept: {}, onKept() {}, day: clashDay(), where: clashCals[0] }));
  await settle(700);
  assert.ok(chip.textContent.includes(`Mia is busy ${time.clock(work.starts)}`), chip.textContent);
  noCanary(chip);
  // A drop's "Moved" and the sheet's "+15 min".
  toasts.value = [];
  const s = Date.parse(hourOf(16.25));
  await ask.moveTo(swim, clashCals[0], s, s + 3600_000, parts.clashWords(clash.movedClashes(items, clashCals, swim, s, s + 3600_000)));
  assert.equal(toasts.value.at(-1)?.text, `Moved: swim · ${busy}`);
  const open = await draw(h(sheet.EventSheet, { item: swim, all: clashCals, clashes: map.get('d_mia|swim'), onClose() {} }));
  assert.ok(open.textContent.includes(busy), 'the sheet lists it');
  noCanary(open);
  toasts.value = [];
  open.all((n) => n.localName === 'button' && n.textContent === '+15 min')[0].click();
  await settle(300);
  assert.equal(toasts.value.at(-1)?.text, `Moved: swim · ${busy}`);
  for (const x of toasts.value) assert.ok(!x.text.includes(CANARY), x.text);
});

test('a de-DE or fr-FR browser starts the week on Monday, and a first day chosen in Settings wins', async () => {
  const { formatPrefs } = await load('/src/text/format.ts');
  const was = formatPrefs.value;
  for (const [lang, first] of [
    ['de-DE', 0],
    ['fr-FR', 0],
    ['en-US', 6],
  ]) {
    Object.defineProperty(globalThis.navigator, 'language', { value: lang, configurable: true });
    assert.equal(time.firstDay(), first, lang);
    formatPrefs.value = { ...was, firstDay: 'wed' };
    assert.equal(time.firstDay(), 2, `${lang}: the person's choice`);
    formatPrefs.value = was;
  }
  delete globalThis.navigator.language;
});

const n = (s) => s.replace(/\s/g, ' ');
const item = (x) => ({ kind: 'event', calendar: 'd_family', event: x.id, occurrence: x.id, detail: 'full', busy: true, title: x.id, can: [], all_day: false, ...x });

test('an item of several days is one bar across the days shown, cut with an arrow at the edge', () => {
  const week = ['2026-11-23', '2026-11-24', '2026-11-25', '2026-11-26', '2026-11-27', '2026-11-28', '2026-11-29'];
  const ski = views.barOf(item({ id: 'ski', all_day: true, starts: '2026-11-26', ends: '2026-12-02' }), week);
  assert.deepEqual(ski, { col: '4 / span 4', before: false, after: true, start: 0, end: 0 });
  // Fri 18:00 to Sun 14:00 in London: it begins three quarters into Friday, ends 14 hours into Sunday.
  const london = views.barOf(item({ id: 'london', starts: '2026-11-27T18:00:00Z', ends: '2026-11-29T14:00:00Z' }), week);
  assert.equal(london.col, '5 / span 3');
  assert.ok(Math.abs(london.start - 0.75 / 3) < 1e-9 && Math.abs(london.end - 10 / 24 / 3) < 1e-9, JSON.stringify(london));
  // The next week: it began before, with an arrow back.
  const next = ['2026-11-30', '2026-12-01', '2026-12-02', '2026-12-03', '2026-12-04', '2026-12-05', '2026-12-06'];
  assert.deepEqual(views.barOf(item({ id: 'ski', all_day: true, starts: '2026-11-26', ends: '2026-12-02' }), next), { col: '1 / span 3', before: true, after: false, start: 0, end: 0 });
  assert.equal(views.barOf(item({ id: 'x', all_day: true, starts: '2026-12-10', ends: '2026-12-11' }), week), null);
});

test('Upcoming lists an item of several days once, "until Sun, Nov 29"', async () => {
  const items = [item({ id: 'grandma', title: 'Grandma visits', all_day: true, starts: '2026-11-28', ends: '2026-11-29' }), item({ id: 'swim', title: 'Swimming', starts: '2026-11-29T16:00:00Z', ends: '2026-11-29T17:00:00Z' })];
  const page = await draw(h(views.Upcoming, { items, all: calendars, onOpen: () => undefined, from: '2026-11-28', days: 7, types: new Map() }));
  const text = page.textContent;
  assert.equal(text.split('Grandma visits').length - 1, 1, text);
  assert.ok(n(text).includes('until Sun, Nov 29'), text);
});

test("an event in another zone shows both times, a flight its departure and arrival, at busy neither; away, times are the device's", () => {
  const call = item({ id: 'call', zone: 'America/New_York', starts: '2026-11-26T16:00:00Z', ends: '2026-11-26T16:30:00Z' });
  assert.equal(n(parts.zonesText(call)), '11:00 AM New York · 4:00 PM here');
  assert.equal(parts.zonesText({ ...call, detail: 'busy' }), '');
  const flight = item({ id: 'flight', zone: 'Europe/London', end_zone: 'America/New_York', starts: '2026-11-29T10:00:00Z', ends: '2026-11-29T19:00:00Z' });
  assert.equal(n(parts.zonesText(flight)), 'Departs 10:00 AM London · arrives 2:00 PM New York (7:00 PM here)');
  // A call at 22:00 on Tuesday in New York is 03:00 on Wednesday here, where it is listed: the other day is said.
  const late = item({ id: 'late', zone: 'America/New_York', starts: '2026-12-02T03:00:00Z', ends: '2026-12-02T03:30:00Z' });
  assert.equal(n(parts.zonesText(late)), '10:00 PM Tue New York · 3:00 AM here');
  // An overnight flight arrives on the next day in New York and here.
  const night = item({ id: 'night', zone: 'Europe/London', end_zone: 'America/New_York', starts: '2026-11-29T22:00:00Z', ends: '2026-11-30T07:00:00Z' });
  assert.equal(n(parts.zonesText(night)), 'Departs 10:00 PM London · arrives 2:00 AM Mon New York (7:00 AM Mon here)');
  // Away in Madrid, with "show times where I am": the home's own events show both times too.
  time.showIn('Europe/Madrid');
  try {
    assert.equal(n(parts.zonesText(item({ id: 'school', starts: '2026-11-25T07:45:00Z', ends: '2026-11-25T08:15:00Z' }))), '7:45 AM London · 8:45 AM here');
    assert.equal(n(parts.timeText(item({ id: 'school', starts: '2026-11-25T07:45:00Z', ends: '2026-11-25T08:15:00Z' }))), '8:45 AM–9:15 AM');
  } finally {
    time.showIn('');
  }
});

test("'Only this' sends what one occurrence keeps of its own, in a calendar kept in HomeSM and a synced one", async () => {
  const sheet = await load('/src/calendar/Sheet.tsx');
  const ev = { id: 'e', calendar: 'd_family', title: 'Piano', starts: '2026-11-26T17:00:00Z', ends: '2026-11-26T18:00:00Z', all_day: false, repeat: 'FREQ=WEEKLY', people: ['u_amy'], reminders: [15], icon: '🎹', star: true, place: 'School', place_point: { latitude: 51.5, longitude: -0.2 }, place_zone: 'z_school', colour: 'green' };
  for (const source of ['homesm', 'google']) {
    const c = { id: 'd_family', name: 'Family', source, owner: 'home', writable: true, level: 'full', events: 1, soon: 0, state: 'ok' };
    const whole = sheet.changeOf(sheet.formOf(ev, 'd_family'), c, false);
    assert.ok('people' in whole && 'icon' in whole, 'the whole event takes them');
    const body = sheet.occurrenceOf(whole);
    assert.deepEqual(Object.keys(body).sort(), ['ends', 'notes', 'place', 'starts', 'status', 'title'], source);
    assert.equal(body.place, 'School');
  }
});

test('a reminder of an event of whole days always says the time of the day it comes, never a bare "1 day before" at midnight', async () => {
  const remind = await load('/src/calendar/remind.ts');
  const format = await load('/src/text/format.ts');
  const at = (hm) => format.timeOfDay(hm);
  assert.equal(remind.remindText(300, true), `The day before, ${at('19:00')}`);
  assert.equal(remind.remindText(1440, true), `The day before, ${at('00:00')}`);
  assert.equal(remind.remindText(8940, true), `7 days before, ${at('19:00')}`);
  assert.equal(remind.remindText(0, true), `On the day, ${at('00:00')}`);
  assert.equal(remind.remindText(1440), '1 day before', 'a timed event keeps its plain words');
});

test("a list's \"For:\" link opens the event's day with its sheet", async () => {
  const events = await load('/src/lists/events.tsx');
  const href = events.eventHref({ occurrence: 'e1~20261127T170000Z', calendar: 'd_family' }, '2026-11-27');
  const q = new URLSearchParams(href.split('?')[1]);
  assert.equal(href.split('?')[0], '/calendar');
  assert.deepEqual(Object.fromEntries(q), { view: 'day', date: '2026-11-27', open: 'e1~20261127T170000Z', calendar: 'd_family' });
});

test('a time zone is found by its city in the UI\'s language: München, Rom, Wien; Vienne; Варшава, Ню Йорк', async () => {
  const find = await load('/src/home/cards/zone-find.ts');
  const t = await load('/src/text/t.ts');
  const zones = await load('/src/home/cards/zones.ts');
  const found = (q) => find.findZones(q, new Set()).map(zones.nameOf);
  try {
    t.lang.value = 'de';
    assert.equal(await find.loadCityNames(), true);
    assert.equal(await find.loadCityNames(), false, 'loaded once');
    for (const [q, zone] of [
      ['München', 'Europe/Berlin'],
      ['mun', 'Europe/Berlin'],
      ['Rom', 'Europe/Rome'],
      ['Wien', 'Europe/Vienna'],
      ['Warschau', 'Europe/Warsaw'],
    ])
      assert.ok(found(q).includes(zone), `${q}: ${found(q)}`);
    assert.equal(find.foundBy('Europe/Berlin', 'Mün'), 'München');
    assert.equal(find.foundBy('Europe/Vienna', 'Wi'), 'Wien');
    assert.equal(find.cityIn('Europe/Vienna'), 'Wien');
    t.lang.value = 'fr';
    await find.loadCityNames();
    assert.ok(found('Vienne').includes('Europe/Vienna'), String(found('Vienne')));
    assert.equal(find.cityIn('Europe/Vienna'), 'Vienne');
    t.lang.value = 'bg';
    await find.loadCityNames();
    for (const [q, zone] of [
      ['Варшава', 'Europe/Warsaw'],
      ['Ню Йорк', 'America/New_York'],
      ['Виена', 'Europe/Vienna'],
    ])
      assert.ok(found(q).includes(zone), `${q}: ${found(q)}`);
    // English, as before: by the zones' names, and a big city of a zone.
    t.lang.value = 'en';
    await find.loadCityNames();
    assert.ok(found('London').includes('Europe/London') && found('Munich').includes('Europe/Berlin'), String(found('Munich')));
    assert.equal(find.cityIn('Europe/Vienna'), 'Vienna');
  } finally {
    t.lang.value = 'en';
  }
});

test('a linked list fewer people see says who sees it, and an event with a list shows the list sign after its title', async () => {
  const links = await load('/src/calendar/links.tsx');
  assert.equal(links.readersText({ names: [], others: 0 }), 'Only you');
  assert.equal(links.readersText({ names: ['Amy'], others: 0 }), 'Amy and you');
  assert.equal(links.readersText({ names: ['Amy', 'Ben'], others: 0 }), 'Amy, Ben, and you');
  assert.equal(links.readersText({ names: [], others: 2 }), 'You and 2 others');
  const it = item({ id: 'store', title: 'Go to the store', starts: '2026-11-27T17:00:00Z', ends: '2026-11-27T18:00:00Z', lists: ['d_shopping'] });
  const sign = (row) => row.all((x) => x.getAttribute('aria-label') === 'With a list');
  assert.equal(sign(await draw(h(parts.ItemRow, { it, all: calendars, onOpen: () => undefined }))).length, 1);
  const { lists: _l, ...none } = it;
  assert.equal(sign(await draw(h(parts.ItemRow, { it: none, all: calendars, onOpen: () => undefined }))).length, 0);
});

test("a region's own school layer is named School holidays · Mecklenburg-Vorpommern, beside its region's Holidays · Mecklenburg-Vorpommern", async () => {
  const store = await load('/src/calendar/store.ts');
  const layer = { name: 'Mecklenburg-Vorpommern', events: 9, soon: 0, source: 'holidays', owner: 'home', level: 'full', writable: false, state: 'ok', area: 'DE-MV' };
  answers((method, path) => (path === '/calendars' ? [{ ...layer, id: 'holidays:DE-MV' }, { ...layer, id: 'holidays:DE-MV:school_holidays', events: 6, school: true }] : {}));
  await store.readCalendars(true);
  assert.deepEqual(
    store.calendars.value.map((c) => c.name),
    ['Holidays · Mecklenburg-Vorpommern', 'School holidays · Mecklenburg-Vorpommern'],
  );
});

test('a block of less than half an hour in the week and the day is one line, its title whole: no padding, a small picture', async () => {
  const day = '2026-11-25';
  const at = (h, m) => new Date(Date.UTC(2026, 10, 25, h - 1, m)).toISOString();
  const ev = (id, title, from, to) => ({ kind: 'event', calendar: 'd_family', event: id, occurrence: id, starts: from, ends: to, all_day: false, detail: 'full', busy: true, title, can: [] });
  const items = [ev('h', 'Homework', at(16, 0), at(16, 20)), ev('b', 'Bath', at(18, 0), at(18, 40)), ev('d', 'Dinner', at(19, 0), at(20, 0))];
  answers(() => ({}));
  const page = await draw(h(views.TimeGrid, { days: [day], items, all: [], onOpen() {}, onSlot() {}, onMove() {}, types: new Map() }));
  const block = (title) => page.all((n) => n.is('cal-event') && n.textContent.includes(title))[0];
  assert.ok(block('Homework').is('is-tiny') && block('Homework').is('is-short'), '20 minutes');
  assert.ok(block('Bath').is('is-short') && !block('Bath').is('is-tiny'), '40 minutes');
  assert.ok(!block('Dinner').is('is-short') && !block('Dinner').is('is-tiny'), 'an hour');
  const css = readFileSync(new URL('../src/calendar/calendar.css', import.meta.url), 'utf8');
  assert.match(css, /\.cal-event\.is-tiny \{[^}]*padding-block: 0;[^}]*line-height: 1;/);
  assert.match(css, /\.cal-event\.is-tiny \.cal-event-title :is\(\.avatar, \.cal-mark\) \{[^}]*inline-size: 12px;/);
  assert.match(css, /\.cal-event:not\(\.is-short\) \{ display: flex; flex-flow: column wrap;/, 'a longer one: all lines of its title first, then the time');
});

test('the tab opens on today, in the last view and set, never on a day browsed to before; paging keeps no day on the hub', async () => {
  const store = await load('/src/calendar/store.ts');
  const tab = await load('/src/calendar/CalendarTab.tsx');
  const today = time.today();
  const later = time.addDays(today, 40);
  const calendars = [{ id: 'd_family', name: 'Family', events: 0, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: false }];
  answers((method, path) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return store.view.value;
    if (path === '/people') return [];
    if (path === '/lists') return [];
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items: [] };
    if (path.startsWith('/calendar/days')) return { days: [] };
    return {};
  });
  store.calendars.value = calendars;
  store.view.value = { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }], last: { layout: 'time_grid', span: 7, group: 'none', date: later, set: 'family' }, settings: {} };
  location.pathname = '/calendar';
  location.search = '';
  try {
    const page = await draw(h(tab.CalendarPage, { params: {} }));
    await settle(400);
    const days = page.all((n) => n.is('cal-col')).map((n) => n.attributes['data-day']);
    assert.equal(days.length, 7, `the last view, a week: ${days}`);
    assert.ok(days.includes(today) && !days.includes(later), days.join(' '));
    // The router tells the page of a new address with an event, which this stand-in page does not have.
    globalThis.dispatchEvent ??= () => true;
    page.all((n) => n.localName === 'button' && n.attributes['aria-label'] === 'Later')[0].click();
    await settle(200);
    assert.equal(store.view.value.last?.date, undefined, JSON.stringify(store.view.value.last));
    assert.equal(store.view.value.last?.span, 7);
  } finally {
    location.search = '';
    location.pathname = '/';
  }
});

test("a birthday gets a cake in the tab's views where it has no icon of its own, never in its title or at busy; a free day says so", async () => {
  const base = { kind: 'event', calendar: 'd_family', event: 'b', occurrence: 'b', starts: '2026-11-29', ends: '2026-11-29', all_day: true, detail: 'full', busy: true, can: [] };
  assert.equal(parts.chipTitle({ ...base, title: "Lina's birthday party" }), "🎂 Lina's birthday party");
  assert.equal(parts.chipTitle({ ...base, title: 'Omas Geburtstag' }), '🎂 Omas Geburtstag');
  assert.equal(parts.chipTitle({ ...base, title: 'Rojstni dan' }), '🎂 Rojstni dan');
  assert.equal(parts.chipTitle({ ...base, title: 'День народження' }), '🎂 День народження');
  assert.equal(parts.chipTitle({ ...base, title: "Lina's birthday", icon: '🎈' }), "🎈 Lina's birthday", 'its own icon stays');
  assert.equal(parts.titleOf({ ...base, title: "Lina's birthday" }), "Lina's birthday", 'the title itself carries no cake');
  assert.equal(parts.chipTitle({ ...base, detail: 'busy', title: 'birthday' }), 'Busy');
  answers(() => ({}));
  const day = '2026-11-22';
  const page = await draw(h(views.TimeGrid, { days: [day], items: [], all: [], onOpen() {}, onSlot() {}, onMove() {}, types: new Map([[day, 'public_holiday']]) }));
  assert.ok(page.textContent.includes('A free day'), page.textContent);
  assert.ok(page.all((n) => n.is('cal-col') && n.is('is-public_holiday')).length === 1, "the holiday's column is tinted");
});

test('a tap on empty time chooses the half hour under it (2:10 is 2:00, 2:40 is 2:30); a mouse sees "+ 2:00 PM" there first; the new event stays marked while its sheet is open', async () => {
  answers(() => ({}));
  const day = '2026-11-26';
  const slots = [];
  const at = (m) => ({ clientY: (m / 60) * views.HOUR_PX, target: { closest: () => null } });
  const grid = (extra = {}) => draw(h(views.TimeGrid, { days: [day], items: [], all: [], onOpen() {}, onSlot: (...a) => slots.push(a), onMove() {}, types: new Map(), ...extra }));
  let page = await grid();
  const col = () => Object.assign(page.all((n) => n.is('cal-col'))[0], { getBoundingClientRect: () => ({ top: 0 }) });
  for (const m of [14 * 60 + 10, 14 * 60 + 40, 23 * 60 + 59]) col().fire('click', at(m));
  assert.deepEqual(slots, [[day, 840], [day, 870], [day, 1410]]);
  col().fire('pointermove', { pointerType: 'touch', ...at(14 * 60 + 5) });
  await settle();
  assert.equal(page.all((n) => n.is('cal-hover')).length, 0, 'a finger has no pointer to follow');
  col().fire('pointermove', { pointerType: 'mouse', ...at(14 * 60 + 5) });
  await settle();
  assert.equal(page.all((n) => n.is('cal-hover'))[0]?.textContent, `+ ${time.clock(time.instant(day, 840))}`);
  col().fire('pointermove', { pointerType: 'mouse', clientY: 0, target: { closest: () => ({}) } });
  await settle();
  assert.equal(page.all((n) => n.is('cal-hover')).length, 0, 'not over an event');
  page = await grid({ pending: { starts: new Date(time.instant(day, 840)).toISOString(), ends: new Date(time.instant(day, 900)).toISOString() } });
  assert.equal(page.all((n) => n.is('cal-ghost'))[0]?.textContent, `${time.clock(time.instant(day, 840))}–${time.clock(time.instant(day, 900))}`);
  assert.deepEqual(views.placeOf({ starts: new Date(time.instant(day, 1380)).toISOString(), ends: new Date(time.instant(day, 1500)).toISOString() }), { day, top: 1380, bottom: 1440 }, 'one past midnight ends at the day shown');
  slots.length = 0;
  page = await grid({ adds: false });
  col().fire('click', at(600));
  col().fire('pointermove', { pointerType: 'mouse', ...at(600) });
  await settle();
  assert.equal(slots.length + page.all((n) => n.is('cal-hover')).length, 0, 'a calendar of one the person may not add to');
});

test('with no calendar to add to, a tap on the week offers one kept in HomeSM first, then opens the new event in it at the half hour tapped', async () => {
  const store = await load('/src/calendar/store.ts');
  const tab = await load('/src/calendar/CalendarTab.tsx');
  const today = time.today();
  const calendars = [{ id: 'd_school', name: 'School', events: 0, soon: 30, source: 'homesm', owner: 'home', colour: 'blue', level: 'full', writable: false }];
  answers((method, path, body) => {
    if (method === 'POST' && path === '/calendars') {
      const c = { id: 'd_mine', name: body.name, events: 0, soon: 30, source: 'homesm', owner: 'u_kitchen', colour: body.colour, level: 'full', writable: true };
      calendars.push(c);
      return c;
    }
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return store.view.value;
    if (path === '/people') return [];
    if (path === '/lists') return [];
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items: [] };
    if (path.startsWith('/calendar/days')) return { days: [] };
    if (path === '/calendar/places') return { zones: [], used: [] };
    if (path === '/holidays') return { countries: [] };
    if (path === '/holidays/settings') return { home: { areas: [] } };
    return {};
  });
  store.calendars.value = calendars.slice();
  store.view.value = { format: 1, sets: [{ id: 'me', name: 'Me', calendars: ['d_school'] }], last: { layout: 'time_grid', span: 7, group: 'none', set: 'me' }, settings: {} };
  location.pathname = '/calendar';
  location.search = '';
  try {
    const page = await draw(h(tab.CalendarPage, { params: {} }));
    await settle(400);
    assert.ok(page.textContent.includes('There is no calendar you may add to.') && page.all((n) => n.localName === 'button' && n.textContent === 'Add a calendar').length === 1, page.textContent);
    const col = Object.assign(page.all((n) => n.is('cal-col') && n.attributes['data-day'] === today)[0], { getBoundingClientRect: () => ({ top: 0 }) });
    col.fire('click', { clientY: ((14 * 60 + 10) / 60) * views.HOUR_PX, target: { closest: () => null } });
    await settle(300);
    const dialog = page.all((n) => n.localName === 'dialog')[0];
    const when = `${parts.dayLong(today)}, ${time.clock(time.instant(today, 840))}`;
    assert.ok(dialog?.textContent.includes(`An event needs a calendar to live in. Make one, and the event for ${when} opens in it.`), dialog?.textContent);
    requests.length = 0;
    dialog.all((n) => n.localName === 'form')[0].fire('submit');
    await settle(400);
    assert.deepEqual(requests.filter((r) => r.method === 'POST').map((r) => [r.path, r.body.name, r.body.owner]), [['/calendars', 'Kitchen panel', 'u_kitchen']]);
    assert.equal(page.all((n) => n.localName === 'dialog' && n.textContent.includes('An event needs a calendar')).length, 0, 'the calendar dialog closed');
    const times = page.all((n) => n.localName === 'input' && n.attributes.type === 'time').map((n) => n.value ?? n.attributes.value);
    assert.deepEqual(times, ['14:00', '15:00'], `the sheet opens at the half hour tapped, an hour long: ${page.textContent.slice(0, 300)}`);
    assert.ok(page.all((n) => n.is('cal-ghost')).length === 1, "the new event's time is marked in the week");
    const sheet = page.all((n) => n.localName === 'dialog').at(-1);
    const title = sheet.all((n) => n.localName === 'input' && (n.attributes.type ?? 'text') === 'text')[0];
    title.value = 'Dentist';
    title.fire('input', { target: title, currentTarget: title });
    await settle(50);
    requests.length = 0;
    sheet.all((n) => n.localName === 'form')[0].fire('submit');
    await settle(400);
    assert.deepEqual(requests.filter((r) => r.method === 'POST').map((r) => [r.path, r.body.title]), [['/calendars/d_mine/events', 'Dentist']], 'saved in the new calendar');
  } finally {
    location.search = '';
    location.pathname = '/';
  }
});

// ------------------------------------------------------------------ the weather at an event's place

test("the weather at an event's place: the sheet's row, the agenda's picture and highest temperature, the small card's picture alone, nothing asked for an item at busy or beyond 9 days", async () => {
  const format = await load('/src/text/format.ts');
  format.unitTable.value = { ...format.unitTable.value, millimetre: { symbol: 'mm', quantity: 'length', factor: 0.001, offset: 0 } };
  const s = Date.now() + 2 * 3600_000;
  const at = (ms) => new Date(ms).toISOString();
  const busy = { kind: 'event', calendar: 'd_ben_work', event: 'w1', occurrence: 'w1', starts: at(s), ends: at(s + 1800_000), all_day: false, detail: 'busy', busy: true, can: [] };
  const dinner = { kind: 'event', calendar: 'd_family', event: 'w2', occurrence: 'w2', starts: at(s - 3600_000), ends: at(s - 1800_000), all_day: false, detail: 'full', busy: true, title: 'Dinner', can: [] };
  const swim = { kind: 'event', calendar: 'd_family', event: 'w3', occurrence: 'w3~20261126T170000Z', repeats: true, starts: at(s + 3600_000), ends: at(s + 7200_000), all_day: false, detail: 'titles', busy: true, title: 'Swimming', place: 'Pool', can: [] };
  const far = { ...dinner, event: 'w4', occurrence: 'w4', title: 'Trip', starts: at(Date.now() + 12 * 86400_000), ends: at(Date.now() + 12 * 86400_000 + 3600_000) };
  const weather = {
    w2: { place: 'home', starts: at(s - 3600_000), ends: at(s), condition: 'rain', temperature_min: 9.2, temperature_max: 11.6, precipitation: 4.2, wind_speed_max: 3 },
    w3: { place: 'zone', starts: at(s + 3600_000), ends: at(s + 7200_000), condition: 'clear', daylight: true, temperature_min: 21, temperature_max: 27.4, precipitation: 0 },
  };
  answers((method, path) => {
    if (path.startsWith('/calendars/d_family/events/')) return { id: 'w2', calendar: 'd_family', uid: 'w2', title: 'Dinner', starts: dinner.starts, ends: dinner.ends, all_day: false, detail: 'full', busy: true, private: false, sequence: 0, created: dinner.starts, changed: dinner.starts, can: [] };
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }] };
    if (path === '/people') return [{ id: 'u_ben', name: 'Ben', colour: 'blue' }];
    if (path.startsWith('/lists/today')) return { lists: [], items: [] };
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items: [busy, dinner, swim, far] };
    if (path.startsWith('/calendar/forecast')) return weather[new URLSearchParams(path.split('?')[1]).get('event')] ?? refused(404, 'no_forecast');
    if (path.startsWith('/calendar/places')) return { zones: [], used: [] };
    return {};
  });
  const asked = () => requests.filter((r) => r.path.startsWith('/calendar/forecast')).map((r) => new URLSearchParams(r.path.split('?')[1]));

  // The agenda card: each item in range ends with its picture and its highest temperature.
  const { AgendaCard } = await load('/src/home/cards/agenda.tsx');
  const page = await draw(h(AgendaCard, { card: { type: 'agenda' }, size: 'large' }));
  await settle(200);
  const row = (title) => page.all((n) => n.localName === 'li' && n.textContent.includes(title))[0]?.textContent ?? '';
  assert.ok(row('Dinner').includes('🌧️') && row('Dinner').includes('12°'), row('Dinner'));
  assert.ok(row('Swimming').includes('☀️') && row('Swimming').includes('27°'), row('Swimming'));
  assert.ok(!row('Busy').includes('°') && !row('Trip').includes('°'), `${row('Busy')} ${row('Trip')}`);
  assert.deepEqual(asked().map((q) => q.get('event')).sort(), ['w2', 'w3'], 'nothing for the busy item, nor for one beyond 9 days');
  assert.equal(asked().find((q) => q.get('event') === 'w3').get('occurrence'), 'w3~20261126T170000Z', "a repeating event's occurrence");
  assert.equal(asked().find((q) => q.get('event') === 'w2').get('occurrence'), null);
  page.remove();

  // A small card: the picture alone; the answers kept, nothing asked again.
  requests.length = 0;
  const small = await draw(h(AgendaCard, { card: { type: 'agenda' }, size: 'small' }));
  await settle(200);
  assert.ok(small.textContent.includes('Dinner') && small.textContent.includes('🌧️') && !small.textContent.includes('12°'), small.textContent);
  assert.equal(asked().length, 0, 'kept for 30 minutes');
  small.remove();

  // The sheet: a Weather row under Where; "Weather at home" where the place is the home's.
  const { EventSheet } = await load('/src/calendar/Sheet.tsx');
  const all = calendars;
  const sheet = await draw(h(EventSheet, { item: dinner, all, onClose: () => undefined }));
  await settle(200);
  const line = sheet.all((n) => n.is?.('cal-weather'))[0]?.textContent ?? '';
  assert.ok(line.includes('Weather at home') && line.includes('🌧️') && line.includes('9–12°') && line.includes('4 mm') && line.includes('take an umbrella'), line);
  sheet.remove();
  const there = await draw(h(EventSheet, { item: swim, all, onClose: () => undefined }));
  await settle(200);
  const away = there.all((n) => n.is?.('cal-weather'))[0]?.textContent ?? '';
  assert.ok(away.includes('☀️') && away.includes('21–27°') && away.includes('drink water') && !away.includes('Weather at home') && !away.includes('mm'), away);
  there.remove();
  // An item at busy asks nothing, and its sheet has no row.
  requests.length = 0;
  const hidden = await draw(h(EventSheet, { item: busy, all, onClose: () => undefined }));
  await settle(200);
  assert.equal(hidden.all((n) => n.is?.('cal-weather')).length, 0);
  assert.equal(asked().length, 0, 'nothing asked for an item at busy');
  hidden.remove();
});

test('the sheet of a timed item says both its days when it lasts a day or longer, else the one it begins on', async () => {
  const { EventSheet } = await load('/src/calendar/Sheet.tsx');
  const when = async (extra) => {
    const item = { kind: 'event', calendar: 'd_family', event: 'w', occurrence: 'w', title: 'Weekend away', all_day: false, busy: true, detail: 'full', repeats: false, ...extra };
    const page = await draw(h(EventSheet, { item, all: calendars, onClose: () => undefined }));
    await settle();
    const said = page.all((n) => n.is?.('cal-sheet-when'))[0].textContent;
    page.remove();
    return said;
  };
  assert.match(await when({ starts: '2027-01-01T18:00:00Z', ends: '2027-01-03T14:00:00Z' }), /^Friday, January 1 .*6:00.* – Sunday, January 3 .*2:00/);
  assert.match(await when({ starts: '2027-01-01T22:00:00Z', ends: '2027-01-02T01:00:00Z' }), /^Friday, January 1 · .*10:00.*–.*1:00/);
  assert.match(await when({ starts: '2027-01-01', ends: '2027-01-03', all_day: true }), /1.*3/);
});

test('what to take, as the Kids view and the sheet say it: rain or thunder an umbrella, snow or sleet boots, below 12° a jacket, above 26° water, else a nice day', async () => {
  const f = await load('/src/calendar/forecast.tsx');
  const hint = (condition, lo, hi = lo) => f.hintOf({ condition, temperature_min: lo, temperature_max: hi });
  assert.equal(hint('thunderstorm', 30), 'take an umbrella');
  assert.equal(hint('light_rain', 5), 'take an umbrella');
  assert.equal(hint('sleet', 1), 'wear warm boots');
  assert.equal(hint('cloudy', 8, 14), 'take a jacket');
  assert.equal(hint('clear', 18, 29), 'drink water');
  assert.equal(hint('partly_cloudy', 15, 22), 'a nice day');
  assert.deepEqual(['thunderstorm', 'heavy_snow', 'rain', 'fog', 'clear', 'partly_cloudy', 'cloudy'].map(f.emojiOf), ['⛈️', '❄️', '🌧️', '🌫️', '☀️', '⛅', '☁️']);
  // In the dark a clear sky has a moon, and no sun looks out of the clouds.
  assert.deepEqual(['rain', 'clear', 'mostly_clear', 'partly_cloudy', 'cloudy'].map((c) => f.emojiOf(c, false)), ['🌧️', '🌙', '🌙', '☁️', '☁️']);
  const now = Date.now();
  const it = (x) => ({ kind: 'event', calendar: 'd', event: 'e', occurrence: 'e', all_day: false, detail: 'titles', busy: true, starts: new Date(now + 3600_000).toISOString(), ends: new Date(now + 7200_000).toISOString(), ...x });
  assert.equal(f.asks(it({})), true);
  assert.equal(f.asks(it({ detail: 'busy' })), false);
  assert.equal(f.asks(it({ kind: 'holiday' })), false);
  assert.equal(f.asks(it({ ends: new Date(now - 1000).toISOString() })), false, 'ended');
  assert.equal(f.asks(it({ starts: new Date(now + 10 * 86400_000).toISOString(), ends: new Date(now + 10 * 86400_000 + 3600_000).toISOString() })), false, 'beyond 9 days');
});

test('clash: an item is for its people at full, else for the people of its calendar; a calendar of the home that names nobody never clashes', async () => {
  const clash = await load('/src/calendar/clash.ts');
  const piano = evOf('piano', 'd_mia', 16, 17);
  const swim = evOf('swim', 'd_school', 16.5, 17.5);
  const m = clash.clashes([piano, swim], clashCals);
  assert.deepEqual(m.get('d_mia|piano').map((c) => [c.it.event, c.who]), [['swim', 'u_mia']], "Mia's own calendar and the home's made for her");
  assert.deepEqual(m.get('d_school|swim').map((c) => [c.it.event, c.who]), [['piano', 'u_mia']]);
  const dinner = evOf('dinner', 'd_house', 16, 17);
  assert.equal(clash.clashes([piano, dinner, evOf('tidy', 'd_house', 16, 17)], clashCals).size, 0, "the home's for nobody");
  assert.deepEqual(clash.clashes([piano, { ...dinner, people: ['u_mia'] }], clashCals).get('d_mia|piano').map((c) => c.it.event), ['dinner'], 'an event there for Mia is hers');
  assert.equal(clash.clashes([{ ...piano, people: ['u_ben'] }, swim], clashCals).size, 0, "its own people win over its calendar's");
  assert.equal(clash.clashes([{ ...piano, detail: 'titles', people: ['u_ben'] }, swim], clashCals).size, 2, 'below full its calendar says');
});

test('clash: only busy time counts: no holiday, cancelled, free, declined, all-day or day-long event, none in a calendar of vacation or days off; tentative does', async () => {
  const clash = await load('/src/calendar/clash.ts');
  const piano = evOf('piano', 'd_mia', 16, 17);
  const n = (x) => clash.clashes([piano, { ...evOf('swim', 'd_school', 16.5, 17.5), ...x }], clashCals).size;
  assert.equal(n({}), 2);
  for (const [why, x] of [
    ['a holiday', { kind: 'holiday' }],
    ['cancelled', { status: 'cancelled' }],
    ['shown as free', { busy: false }],
    ['declined', { declined: true }],
    ['all day', { all_day: true, starts: clashDay(), ends: clashDay() }],
    ['24 hours', { starts: hourOf(16), ends: new Date(Date.parse(hourOf(16)) + 86400_000).toISOString() }],
    ['in a vacation calendar', { calendar: 'd_trip' }],
    ['in a days-off calendar', { calendar: 'd_off' }],
  ])
    assert.equal(n(x), 0, why);
  assert.equal(n({ status: 'tentative' }), 2, 'tentative counts');
});

test('clash: an item is also for the people of the other calendars that hold it (also_in), and never clashes with its copy there', async () => {
  const clash = await load('/src/calendar/clash.ts');
  const piano = evOf('piano', 'd_mia', 16, 17);
  const party = evOf('party', 'd_house', 16.5, 18, { also_in: ['d_mia'] });
  assert.deepEqual(clash.clashes([piano, party], clashCals).get('d_mia|piano').map((c) => c.it.event), ['party']);
  // Mia's event and its copy in the school's calendar, each read apart: one event.
  const orig = { ...piano, also_in: ['d_school'] };
  const copy = evOf('copy', 'd_school', 16, 17);
  assert.equal(clash.clashes([orig, copy], clashCals).size, 0);
  assert.equal(clash.clashes([orig, { ...copy, starts: hourOf(16.5), ends: hourOf(17.5) }], clashCals).size, 2, 'at another time it is another event');
});

test('clash: never with itself, another occurrence of the same event, or its UID in another calendar; a moved event not with where it was', async () => {
  const clash = await load('/src/calendar/clash.ts');
  const a = evOf('e1', 'd_mia', 10, 19, { occurrence: 'e1~1' });
  const b = evOf('e1', 'd_mia', 18, 20, { occurrence: 'e1~2' });
  assert.equal(clash.clashes([a, b], clashCals).size, 0, 'two occurrences');
  assert.equal(clash.clashes([{ ...evOf('x', 'd_mia', 16, 17), uid: 'u1' }, { ...evOf('y', 'd_school', 16, 17), uid: 'u1' }], clashCals).size, 0, 'one UID');
  const piano = evOf('piano', 'd_mia', 16, 17);
  const swim = evOf('swim', 'd_school', 17, 18);
  const to = Date.parse(hourOf(16.5));
  assert.deepEqual(clash.movedClashes([piano, swim], clashCals, piano, to, to + 3600_000).map((c) => c.it.event), ['swim'], 'moved to 16:30 it clashes with swim, not with itself at 16:00');
  assert.deepEqual(clash.movedClashes([piano, swim], clashCals, { ...piano, busy: false }, to, to + 3600_000), [], 'shown as free, nowhere');
});

test('clash: one ending as the other starts is none; overlapping by a minute is one', async () => {
  const clash = await load('/src/calendar/clash.ts');
  const piano = evOf('piano', 'd_mia', 16, 17);
  assert.equal(clash.clashes([piano, evOf('swim', 'd_school', 17, 18)], clashCals).size, 0);
  assert.equal(clash.clashes([piano, evOf('swim', 'd_school', 15, 16)], clashCals).size, 0);
  assert.equal(clash.clashes([piano, evOf('swim', 'd_school', 16 + 59 / 60, 18)], clashCals).size, 2);
});

test('a clash is marked in the time grid, Upcoming and the month: a warn sign with words, never colour alone, which the narrowest column keeps; the time a new event takes says it too', async () => {
  system.people.value = [MIA];
  const clash = await load('/src/calendar/clash.ts');
  const month = await load('/src/calendar/month.tsx');
  const piano = evOf('piano', 'd_mia', 16, 17);
  const swim = evOf('swim', 'd_school', 16.5, 17.5);
  const dinner = evOf('dinner', 'd_house', 16, 17);
  const items = [piano, swim, dinner];
  const map = clash.clashes(items, clashCals);
  const said = `Clashes with swim, ${parts.timeText(swim)}`;
  answers(() => ({}));
  const grid = (extra = {}) => draw(h(views.TimeGrid, { days: [clashDay()], items, all: clashCals, clash: map, onOpen() {}, onSlot() {}, onMove() {}, types: new Map(), ...extra }));
  let page = await grid();
  const block = (title) => page.all((n) => n.is('cal-event') && n.textContent.includes(title))[0];
  assert.ok(block('piano').is('has-clash') && !block('dinner').is('has-clash'));
  assert.equal(block('piano').attributes['aria-label'], `piano, ${parts.timeText(piano)}. ${said}`);
  const sign = block('piano').all((n) => n.is('cal-clash'))[0];
  assert.deepEqual([sign?.attributes.role, sign?.attributes['aria-label']], ['img', said]);
  assert.equal(block('piano').all((n) => n.is('cal-event-title'))[0].all((n) => n.is('cal-clash')).length, 1, 'after the signs, in the title');
  const css = readFileSync(new URL('../src/calendar/calendar.css', import.meta.url), 'utf8');
  assert.match(css, /\.cal-event \.cal-clash \{[^}]*position: absolute;/, "in the event's corner, which the title's cut does not reach");
  assert.match(css, /@container \(max-width: 64px\) \{ \.cal-event-title :is\(\.avatar, \.cal-mark\) \{ display: none; \} \}/);
  assert.doesNotMatch(css, /cal-clash[^{}]*\{[^}]*display: none/, 'no column hides it');
  // A tap on empty time: the new event's time, for the calendar it goes to.
  page = await grid({ pending: { starts: hourOf(16.25), ends: hourOf(16.75), calendar: 'd_mia' } });
  const ghost = () => page.all((n) => n.is('cal-ghost'))[0];
  assert.ok(ghost().is('is-warn'), 'a warn style');
  assert.equal(ghost().all((n) => n.attributes.role === 'img')[0]?.attributes['aria-label'], `Clashes with piano, ${parts.timeText(piano)}; ${said}`);
  page = await grid({ pending: { starts: hourOf(18), ends: hourOf(19), calendar: 'd_mia' } });
  assert.ok(!ghost().is('is-warn'), 'a free time');
  page = await grid({ pending: { starts: hourOf(16.25), ends: hourOf(16.75), calendar: 'd_house' } });
  assert.ok(!ghost().is('is-warn'), "the home's calendar for nobody");
  page = await grid({ pending: { starts: hourOf(16.25), ends: hourOf(16.75), calendar: 'd_house', people: ['u_mia'] } });
  assert.ok(ghost().is('is-warn'), 'there for Mia');
  // Upcoming: the words under the title.
  const up = await draw(h(views.Upcoming, { items, all: clashCals, clash: map, onOpen() {}, from: clashDay(), days: 7, types: new Map() }));
  const row = (title) => up.all((n) => n.is('cal-row') && n.textContent.includes(title))[0];
  assert.equal(row('piano').all((n) => n.is('cal-row-clash'))[0]?.textContent.trim(), said);
  assert.equal(row('dinner').all((n) => n.is('cal-row-clash')).length, 0);
  // Without the clashes (the family board) a row is as it was.
  const board = await draw(h(parts.ItemRow, { it: piano, all: clashCals, onOpen() {} }));
  assert.equal(board.all((n) => n.is('cal-row-clash') || n.is('cal-clash')).length, 0);
  // The month: the chip's sign, the cell's words, and the sign by the date where chips are dots.
  const mo = await draw(h(month.Month, { date: clashDay(), first: 0, items, all: clashCals, clash: map, onOpen() {}, onDay() {}, onDate() {}, types: new Map() }));
  const cell = (d) => mo.all((n) => n.attributes['data-cell'] === d)[0];
  assert.ok(cell(clashDay()).attributes['aria-label'].endsWith(': 3 events, 1 clash'), cell(clashDay()).attributes['aria-label']);
  const chip = cell(clashDay()).all((n) => n.is('cal-mitem') && n.textContent.includes('piano'))[0];
  assert.equal(chip.all((n) => n.is('cal-clash'))[0]?.attributes['aria-label'], said);
  assert.equal(cell(clashDay()).all((n) => n.is('cal-cell-clash')).length, 1);
  assert.ok(!cell(clashDay(1)).attributes['aria-label'].includes('clash'));
});

test('the repeat of a time being written is walked as the repeat editor writes it: daily, weekly on days, monthly on its day, yearly, with an interval, a count and an end; another rule at its first', async () => {
  const cr = await load('/src/calendar/clash-read.ts');
  const days = (rule, day = '2027-01-31', now = 0) => cr.spansOf(day, 600, 3600_000, 'Europe/London', rule, now).map((x) => time.dayOf(x.s));
  assert.deepEqual(days('FREQ=DAILY;COUNT=3'), ['2027-01-31', '2027-02-01', '2027-02-02']);
  assert.deepEqual(days('FREQ=DAILY;UNTIL=20270202'), ['2027-01-31', '2027-02-01', '2027-02-02']);
  assert.deepEqual(days('FREQ=DAILY;UNTIL=20270201T235959Z'), ['2027-01-31', '2027-02-01']);
  assert.deepEqual(days('FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE', '2027-01-04'), ['2027-01-04', '2027-01-06', '2027-01-18', '2027-01-20', '2027-02-01', '2027-02-03', '2027-02-15', '2027-02-17'], 'every other week, for 8 weeks');
  assert.equal(days('FREQ=WEEKLY', '2027-01-04').length, 8);
  assert.deepEqual(days('FREQ=MONTHLY', '2026-12-31'), ['2026-12-31', '2027-01-31'], 'on its day, none in February');
  assert.deepEqual(days('FREQ=YEARLY', '2024-02-29', Date.parse('2028-02-01T01:00:00Z')), ['2028-02-29'], 'on the 29th of February alone');
  assert.deepEqual(days('FREQ=DAILY', '2027-01-01', Date.parse('2027-03-01T01:00:00Z')).slice(0, 2), ['2027-03-01', '2027-03-02'], 'from now when it began before');
  assert.equal(days('FREQ=DAILY', '2027-01-01', Date.parse('2027-03-01T01:00:00Z')).length, 56);
  // Its time of the day stays across summer time.
  assert.deepEqual(cr.spansOf('2027-03-27', 600, 3600_000, 'Europe/London', 'FREQ=DAILY;COUNT=2', 0).map((x) => time.minuteOf(x.s)), [600, 600]);
  for (const rule of ['FREQ=MONTHLY;BYDAY=1MO', 'FREQ=WEEKLY;BYSETPOS=1', 'FREQ=HOURLY', 'FREQ=DAILY;INTERVAL=0']) assert.deepEqual(days(rule), ['2027-01-31'], rule);
});

test('the sheet says what a time being written clashes with, read for its people so that calendars the set hides count; a repeating one over its next 8 weeks; an event its clashes', async () => {
  system.people.value = [MIA];
  const store = await load('/src/calendar/store.ts');
  store.calendars.value = clashCals;
  const sheet = await load('/src/calendar/Sheet.tsx');
  const clash = await load('/src/calendar/clash.ts');
  const piano = evOf('piano', 'd_school', 16, 17);
  const later = evOf('piano', 'd_school', 16, 17, { occurrence: 'piano~2' }, clashDay(15));
  const reads = clashCore([piano, later]);
  const status = (page) => page.all((n) => n.attributes.role === 'status')[0];
  const sheetOf = (draft) => draw(h(sheet.EventSheet, { draft: { calendar: 'd_mia', starts: hourOf(16.5), ends: hourOf(17.5), all_day: false, ...draft }, all: clashCals, onClose() {} }));
  let page = await sheetOf({});
  await settle(700);
  assert.equal(status(page).textContent, `Mia already has piano ${parts.timeText(piano)}`);
  assert.equal(status(page).all((n) => n.is('cal-note') && n.is('is-clash')).length, 1);
  assert.deepEqual([reads.at(-1).get('people'), reads.at(-1).get('calendars')], ['u_mia', null], "Mia's items, whichever calendars the set shows");
  // Weekly from the day after: its third occurrence meets the later lesson, said with its day.
  const next = { starts: hourOf(16.5, clashDay(1)), ends: hourOf(17.5, clashDay(1)) };
  page = await sheetOf({ ...next, repeat: 'FREQ=WEEKLY' });
  await settle(700);
  const text = status(page).textContent;
  assert.ok(text.startsWith('Mia already has piano ') && text.endsWith(parts.timeText(later)) && text.length > `Mia already has piano ${parts.timeText(later)}`.length, text);
  const span = Date.parse(reads.at(-1).get('to')) - Date.parse(reads.at(-1).get('from'));
  assert.ok(span > 48 * 86400_000 && span < 57 * 86400_000, `read over 8 weeks: ${span / 86400_000} days`);
  // A rule the repeat editor does not write: its first occurrence alone.
  page = await sheetOf({ ...next, repeat: 'FREQ=MONTHLY;BYDAY=1MO' });
  await settle(700);
  assert.equal(status(page).textContent, '');
  // In the home's calendar for nobody, or shown as free: not checked.
  reads.length = 0;
  page = await sheetOf({ calendar: 'd_house' });
  await settle(700);
  assert.equal(`${status(page).textContent}${reads.length}`, '0');
  // An event's sheet lists what it clashes with among the items shown.
  const mine = evOf('swim', 'd_mia', 16.5, 17.5);
  const open = await draw(h(sheet.EventSheet, { item: mine, all: clashCals, clashes: clash.clashes([mine, piano], clashCals).get('d_mia|swim'), onClose() {} }));
  assert.ok(open.all((n) => n.attributes.role === 'note' && n.is('is-clash'))[0]?.textContent.includes(`Mia already has piano ${parts.timeText(piano)}`), open.textContent.slice(0, 300));
});

test("the typed field says what its time clashes with, \"Clashes with piano 4:00 PM\", for its people else its calendar's", async () => {
  system.people.value = [MIA, { id: 'u_ben', name: 'Ben' }];
  const store = await load('/src/calendar/store.ts');
  store.calendars.value = clashCals;
  const add = await load('/src/calendar/add.tsx');
  const piano = evOf('piano', 'd_school', 16, 17);
  const reads = clashCore([piano]);
  const typed = (r) => draw(h(add.Reads, { r: { text: 'Dentist', due: { day: clashDay(), at: '16:30' }, ...r }, kept: {}, onKept() {}, day: clashDay(), where: clashCals[0] }));
  let page = await typed({});
  await settle(700);
  assert.equal(page.all((n) => n.is('is-clash'))[0]?.textContent, `Clashes with piano ${time.clock(piano.starts)}`);
  assert.equal(reads.at(-1).get('people'), 'u_mia');
  page = await typed({ people: [{ id: 'u_ben', name: 'Ben' }] });
  await settle(700);
  assert.equal(reads.at(-1).get('people'), 'u_ben', "@Ben: Ben's time");
  assert.equal(page.all((n) => n.is('is-clash')).length, 0);
  page = await typed({ due: { day: clashDay(), at: '18:00' } });
  await settle(700);
  assert.equal(page.all((n) => n.is('is-clash')).length, 0, 'a free time');
});
