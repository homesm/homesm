// The Calendar tab's row that says what shows (docs/development/ui.md, "The
// Calendar tab", Switching): the set, the people and the Calendars button on
// a line that never scrolls sideways, every person by name or every one by
// the face alone, the ones there is no room for as "+3"; and the panel "What
// to show" it opens: whose calendar stands where, a switch for each, "Only
// this", everything again, what shows saved as a view, the views managed;
// Escape and the focus. A person's switch hides that person's events and
// nobody else's, and with everything switched off nothing shows.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, requests, settle } from './harness.mjs';

/** How wide the row is, for the stand-in of a browser's layout below. */
let room = 1100;
/** Who hears of another size. */
const sized = new Set();
globalThis.ResizeObserver = class {
  constructor(f) {
    this.f = f;
    sized.add(f);
  }
  observe() {}
  disconnect() {
    sized.delete(this.f);
  }
};
/** A part's width: 10 px a letter, 50 px around the words of a pill or the button, a dot 14 px. */
const wide = (n) => {
  if (n.is('cal-dots')) return n.childNodes.length * 14;
  if (n.is('cal-ruler-set')) return 50 + 10 * Math.max(...n.childNodes.map((x) => x.textContent.length));
  if (n.is('cal-person')) return n.textContent ? 50 + 10 * n.textContent.length : 44;
  if (n.is('cal-open')) return 50 + 10 * n.textContent.length + wide(n.childNodes[0]);
  return room;
};

let system, store, tab, choice;
before(async () => {
  system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_eva', name: 'Eva' }, rights: { home: 'control' } };
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'] });
  store = await load('/src/calendar/store.ts');
  tab = await load('/src/calendar/CalendarTab.tsx');
  choice = await load('/src/calendar/choice.ts');
  const proto = Object.getPrototypeOf(document.body);
  proto.getBoundingClientRect = function () {
    return { width: wide(this), top: 0 };
  };
  Object.defineProperty(proto, 'clientWidth', { get: () => room, configurable: true });
  Object.defineProperty(proto, 'lastElementChild', { get() { return this.childNodes.filter((n) => n.nodeType === 1).at(-1) ?? null; }, configurable: true });
  globalThis.dispatchEvent ??= () => true;
});
after(done);
beforeEach(() => {
  room = 1100;
  requests.length = 0;
});

const cal = (id, name, more) => ({ id, name, events: 0, soon: 30, source: 'homesm', owner: 'home', colour: 'blue', level: 'full', writable: false, state: 'ok', ...more });
const EVA = { id: 'u_eva', name: 'Eva' };
const MARK = { id: 'u_mark', name: 'Mark' };
const MIA = { id: 'u_mia', name: 'Mia' };
const LEO = { id: 'u_leo', name: 'Leo' };
const HOME = [
  cal('d_family', 'Family', { colour: 'teal' }),
  cal('d_bins', 'Bins', { colour: 'olive', source: 'google', state: 'sign_in_again' }),
  cal('d_school', 'School', { colour: 'indigo', people: ['u_mia', 'u_leo'] }),
  cal('d_eva', 'Eva', { colour: 'pink', owner: 'u_eva' }),
  cal('d_mark', 'Mark', { colour: 'blue', owner: 'u_mark' }),
  cal('d_work', 'Work', { colour: 'red', owner: 'u_mark' }),
  cal('holidays:GB-ENG', 'England', { source: 'holidays', colour: 'amber' }),
  cal('holidays:GB-ENG:school_holidays', 'England', { source: 'holidays', school: true, colour: 'violet' }),
];
/** What stands in the calendars today: a title, its calendar, whom it names, and what else holds it. */
const EVENTS = [
  ['Fair', 'd_school', ['u_mia', 'u_leo']],
  ['Football', 'd_school', ['u_leo']],
  ['Piano', 'd_school', ['u_mia']],
  ['No lessons', 'd_school'],
  ['Dentist', 'd_family', ['u_leo']],
  ['Dinner', 'd_family'],
  ['Yoga', 'd_eva'],
  ['Pick up Mia', 'd_eva', ['u_eva', 'u_mia']],
  ['Shift', 'd_work'],
  ['Barbecue', 'd_mark', undefined, ['d_family']],
];
const items = () =>
  EVENTS.map(([title, calendar, people, also_in], i) => {
    const day = new Date().toISOString().slice(0, 10);
    const at = (h) => `${day}T${String(h).padStart(2, '0')}:00:00Z`;
    return { id: `e${i}`, event: `e${i}`, occurrence: `e${i}~${day}`, kind: 'event', calendar, title, people, also_in, starts: at(8 + i), ends: at(9 + i), all_day: false, zone: 'Europe/London', detail: 'full', status: 'confirmed', busy: true, can: [] };
  });
/** The hub's answer for some calendars or some people (contracts/api/openapi.yaml, `/calendar/items`). */
const answerItems = (path, calendars) => {
  const q = new URLSearchParams(path.split('?')[1]);
  const ids = q.get('calendars')?.split(',');
  const who = q.get('people')?.split(',');
  const for_ = (id) => ((c) => (c.people?.length ? c.people : c.owner !== 'home' ? [c.owner] : []))(calendars.find((c) => c.id === id));
  return items().filter((it) => calendars.some((c) => c.id === it.calendar) && (!ids || [it.calendar, ...(it.also_in ?? [])].some((c) => ids.includes(c))) && (!who || [...for_(it.calendar), ...(it.people ?? [])].some((p) => who.includes(p))));
};
const TWO_SETS = [{ id: 'family', name: 'Family', calendars: [] }, { id: 'me', name: 'Me', calendars: [], people: ['u_eva'] }];

/** The tab with these calendars, people and sets. */
async function page(calendars = HOME, people = [MIA, LEO, EVA, MARK], sets = TWO_SETS) {
  answers((method, path, body) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return method === 'PUT' ? body : store.view.value;
    if (path === '/people') return people;
    if (path === '/lists') return [];
    if (path === '/lists/today') return { lists: [], items: [] };
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items: answerItems(path, calendars) };
    if (path.startsWith('/calendar/days')) return { days: [] };
    if (path === '/calendar/places') return { zones: [], used: [] };
    if (path === '/holidays') return { countries: [] };
    if (path === '/holidays/settings') return { home: { areas: [] } };
    return {};
  });
  system.people.value = people;
  store.view.value = { format: 1, sets, last: { layout: 'time_grid', span: 7, group: 'none', set: sets[0].id }, settings: {} };
  await store.readCalendars(true);
  location.pathname = '/calendar';
  location.search = '';
  const at = await draw(h(tab.CalendarPage, { params: {} }));
  await settle(250);
  const bar = () => at.all((n) => n.is('cal-switch'))[0];
  const inBar = (cls) => bar().childNodes.find((n) => n.is?.(cls));
  const p = {
    at,
    bar,
    select: () => inBar('cal-sets')?.all((n) => n.localName === 'select')[0],
    chosen: () => p.select()?.all((n) => n.localName === 'option').find((n) => (n.attributes.value ?? n.value ?? '') === String(p.select().value ?? p.select().attributes.value ?? ''))?.textContent,
    pills: () => inBar('cal-people')?.childNodes.filter((n) => !n.is('cal-rest')) ?? [],
    names: () => p.pills().map((n) => n.childNodes.at(-1).textContent),
    rest: () => inBar('cal-people')?.childNodes.find((n) => n.is('cal-rest')),
    button: () => inBar('cal-open'),
    panel: () => at.all((n) => n.localName === 'dialog' && n.open)[0],
    open: async () => {
      p.button().focus();
      p.button().click();
      await settle(200);
      return p.panel();
    },
    line: (name) => p.panel().all((n) => n.is('show-line') && n.all((x) => x.is('show-text'))[0].textContent.trim().startsWith(name))[0],
    on: (name) => p.line(name).all((n) => n.attributes.role === 'switch')[0].attributes['aria-checked'] === 'true',
    press: async (text) => {
      p.panel()
        .all((n) => n.localName === 'button' && n.textContent.trim() === text)[0]
        .click();
      await settle(120);
    },
    /** The titles of the events that show, in the order of the day. */
    titles: () => at.all((n) => n.is('cal-event')).map((n) => n.attributes['aria-label'].split(',')[0]),
    /** The pills that are on. */
    onPills: () => p.pills().filter((n) => n.attributes['aria-pressed'] === 'true').map((n) => n.childNodes.at(-1).textContent),
    tap: async (name) => {
      p.pills().find((n) => n.childNodes.at(-1).textContent === name).click();
      await settle(150);
    },
    /** What the last read of the items asked for. */
    asked: () => requests.filter((r) => r.path.startsWith('/calendar/items')).map((r) => new URLSearchParams(r.path.split('?')[1])).at(-1),
  };
  return p;
}
const resize = async (w) => {
  room = w;
  for (const f of sized) f();
  await settle(60);
};

test('the row fits its room: names on one line, on a phone the people on a line of their own, else every one by the face alone, and "+n" for whom there is no room', () => {
  const z = { set: 150, open: 170, face: 44, names: [80, 80, 80, 90] };
  assert.deepEqual(tab.fitRow(1100, z), { names: true, two: false, show: 4, set: 150 });
  assert.deepEqual(tab.fitRow(690, z), { names: true, two: false, show: 4, set: 150 }, '150 + 8 + 354 + 8 + 170: to the pixel');
  assert.deepEqual(tab.fitRow(689, z), { names: false, two: false, show: 4, set: 150 }, 'a pixel less: all by the face, none with a name');
  assert.deepEqual(tab.fitRow(360, z), { names: true, two: true, show: 4, set: 150 }, 'a phone: a second line');
  assert.deepEqual(tab.fitRow(320, z), { names: false, two: true, show: 4, set: 142 }, 'too narrow for the names, and the set gives way to the button');
  assert.deepEqual(tab.fitRow(560, { ...z, names: [250, 260, 200] }), { names: false, two: false, show: 3, set: 150 }, 'long names on a small tablet: faces, one line');
  const nine = { ...z, names: Array(9).fill(90) };
  assert.deepEqual(tab.fitRow(740, nine), { names: false, two: false, show: 6, set: 150 }, 'nine people: six and "+3"');
  assert.deepEqual(tab.fitRow(328, nine), { names: false, two: true, show: 5, set: 150 });
  assert.deepEqual(tab.fitRow(328, { ...z, names: [] }), { names: true, two: false, show: 0, set: 150 }, 'nobody known: one line');
  // Whatever the room, the languages' words and the number of people: nothing is wider than the room, and never more than two lines.
  for (let w = 300; w <= 1500; w += 7)
    for (const set of [0, 90, 225])
      for (const open of [140, 230])
        for (const n of [0, 1, 2, 4, 9, 20]) {
          const s = { set, open, face: 44, names: Array.from({ length: n }, (_, i) => 70 + ((i * 37) % 60)) };
          const f = tab.fitRow(w, s);
          const pills = f.names ? s.names : Array(f.show + (f.show < n ? 1 : 0)).fill(44);
          const people = pills.reduce((x, y) => x + y + 8, -8);
          const first = (f.set ? f.set + 8 : 0) + open;
          assert.ok(first <= w && (f.two ? people <= w : first + (pills.length ? people + 8 : 0) <= w), JSON.stringify({ w, s, f }));
          assert.ok(!f.two || w < 600, 'two lines only where it is narrow');
        }
});

test('the row: people with a name each, all of them by the face alone where the names do not fit, "+3" opens the panel; nothing in it scrolls sideways', async () => {
  const p = await page();
  assert.deepEqual(p.names(), ['Mia', 'Leo', 'Eva', 'Mark']);
  assert.ok(p.pills().every((n) => !n.is('is-face') && n.attributes['aria-pressed'] === 'true'));
  assert.ok(!p.bar().is('cal-two'));
  assert.equal(p.button().textContent, 'Calendars', 'no numbers while everything shows');
  assert.equal(p.button().all((n) => n.localName === 'i').length, 5, 'up to five colours');
  await resize(670);
  assert.ok(p.pills().every((n) => n.is('is-face') && n.all((x) => x.is('visually-hidden')).length === 1 && n.attributes.title), 'each still says who it is');
  assert.deepEqual(p.names(), ['Mia', 'Leo', 'Eva', 'Mark']);
  await resize(420);
  assert.ok(p.bar().is('cal-two') && p.pills().every((n) => !n.is('is-face')), 'a phone: names again, under the set');
  assert.deepEqual(p.bar().childNodes.slice(0, 3).map((n) => n.attributes.class), ['cal-sets', 'cal-open', 'cal-people'], 'in the order they are seen');
  // Two of the same first name are told apart; nine people do not fit.
  const many = [MIA, LEO, EVA, MARK, ...['Ann Lee', 'Ann Moss', 'Tom Hill', 'Ida', 'Bo'].map((name, i) => ({ id: `u_${i}`, name }))];
  room = 1500;
  const q = await page([...HOME, ...many.slice(4).map((x) => cal(`d_${x.id}`, x.name, { owner: x.id }))], many);
  assert.deepEqual(q.names().slice(4), ['Ann Lee', 'Ann Moss', 'Tom', 'Ida', 'Bo']);
  await resize(330);
  assert.equal(q.pills().length, 5);
  assert.equal(q.rest().textContent, '+4');
  assert.equal(q.rest().attributes['aria-label'], '+4 more');
  q.rest().click();
  await settle(200);
  assert.match(q.panel().textContent, /What to show.*Ann Moss/);
  const css = readFileSync(new URL('../src/calendar/calendar.css', import.meta.url), 'utf8') + readFileSync(new URL('../src/calendar/show.css', import.meta.url), 'utf8');
  assert.ok(!/overflow-x|scrollbar/.test(css));
});

test('the set is left out while there is one and nothing changed; what is changed by hand is "Custom", and the set chosen again puts it back', async () => {
  const p = await page(HOME, [EVA, MARK], TWO_SETS.slice(0, 1));
  assert.equal(p.select(), undefined);
  p.pills()[0].click();
  await settle(150);
  assert.equal(p.pills()[0].attributes['aria-pressed'], 'false');
  assert.equal(p.pills()[0].all((n) => n.localName === 'svg').length, 1, 'a crossed-out eye, not a colour alone');
  assert.equal(p.button().textContent, 'Calendars7 of 8');
  assert.deepEqual(p.select().all((n) => n.localName === 'option').map((n) => n.textContent), ['Custom', 'Family']);
  assert.ok(!p.titles().includes('Yoga') && p.titles().includes('Dinner'), String(p.titles()));
  p.select().value = 'family';
  p.select().fire('change');
  await settle(150);
  assert.equal(p.select(), undefined);
  assert.equal(p.pills()[0].attributes['aria-pressed'], 'true');
  assert.equal(p.asked().get('calendars'), null, 'every calendar again');
  assert.ok(!requests.some((r) => r.method === 'PUT' && r.body.sets.length !== 1), 'the saved set is left as it was');
});

test('the panel: people first, a calendar of theirs alone with them and nowhere else, then the calendars, then the holidays; a fault in words', async () => {
  const p = await page();
  const panel = await p.open();
  assert.equal(p.button().attributes['aria-expanded'], 'true');
  const groups = panel.all((n) => n.localName === 'section').map((g) => [g.all((n) => n.localName === 'h3')[0].textContent, g.all((n) => n.is('show-line')).map((n) => n.all((x) => x.is('show-text'))[0].textContent.trim())]);
  assert.deepEqual(groups, [
    // Eva's and Mark's own stand under them, one named after its person as "Calendar", with whose it is for a screen reader.
    ['People', ['Mia', 'Leo', 'Eva', 'Eva: Calendar', 'Mark', 'Mark: Calendar', 'Mark: Work']],
    ['Calendars', ['Family', 'BinsBins needs a new sign-in.', 'School']],
    ['Holidays', ['Holidays · England', 'School holidays · England']],
  ]);
  assert.equal(panel.all((n) => n.is('is-inner')).length, 3);
  // A visitor is told of nobody: the calendars alone.
  const v = await page([cal('d_family', 'Family'), cal('d_eva', 'Eva', { owner: 'u_a1' }), cal('d_kids', 'Children', { people: ['u_b2', 'u_c3'] })], []);
  assert.equal(v.pills().length, 0);
  await v.open();
  assert.deepEqual(v.panel().all((n) => n.is('show-text')).map((n) => n.textContent.trim()), ['Family', 'Eva', 'Children']);
  assert.ok(!v.panel().textContent.includes('People'));
});

test('a press anywhere on a line switches it, the calendar behind follows at once, the panel stays; "Only this" shows one alone', async () => {
  const p = await page();
  await p.open();
  p.line('Bins').click();
  await settle(150);
  assert.ok(p.panel() && !p.on('Bins') && p.on('Family'));
  assert.equal(p.button().textContent, 'Calendars7 of 8');
  assert.ok(!p.asked().get('calendars').split(',').includes('d_bins'));
  // Work off: that calendar alone; Mark's events elsewhere show, and he stays on.
  p.line('Mark: Work').click();
  await settle(150);
  assert.ok(!p.on('Mark: Work') && p.on('Mark: Calendar') && p.on('Mark'));
  assert.equal(p.pills()[3].attributes['aria-pressed'], 'true');
  // The switch itself, by the keyboard.
  p.line('Bins').all((n) => n.attributes.role === 'switch')[0].click();
  await settle(150);
  assert.ok(p.on('Bins'));
  p.line('School').all((n) => n.is('show-only'))[0].click();
  await settle(150);
  assert.equal(p.asked().get('calendars'), 'd_school');
  assert.equal(p.button().textContent, 'Calendars1 of 8');
  assert.ok(p.on('School') && !p.on('Family') && !p.on('Eva: Calendar'));
  await p.press('Show everything');
  assert.equal(p.button().textContent, 'Calendars');
  assert.equal(p.asked().get('calendars'), null);
  assert.ok(!p.panel().textContent.includes('Show everything'), 'only while something is hidden');
  assert.equal(document.activeElement.textContent, 'Manage views', 'the focus is not lost with the button');
});

test('a tap on a person hides their events alone, wherever they stand, and changes nobody else: Leo off, what is for Leo and Mia stays, and so does what names nobody', async () => {
  const p = await page();
  const everything = EVENTS.map((e) => e[0]);
  assert.deepEqual(p.titles(), everything);
  const reads = requests.filter((r) => r.path.startsWith('/calendar/items')).length;
  await p.tap('Leo');
  assert.deepEqual(p.onPills(), ['Mia', 'Eva', 'Mark']);
  assert.deepEqual(p.titles(), everything.filter((x) => !['Football', 'Dentist'].includes(x)));
  assert.equal(p.button().textContent, 'Calendars', 'no calendar went: the shared one goes by its own switch alone');
  assert.equal(requests.filter((r) => r.path.startsWith('/calendar/items')).length, reads, 'the hub is not asked again');
  await p.tap('Mia');
  assert.deepEqual(p.onPills(), ['Eva', 'Mark']);
  assert.deepEqual(p.titles(), ['No lessons', 'Dinner', 'Yoga', 'Pick up Mia', 'Shift', 'Barbecue'], 'the fair goes with the second of them, what is for Eva and Mia stays');
  // Eva's own calendar goes with her, but not what Mia's name is on.
  await p.tap('Mia');
  await p.tap('Leo');
  await p.tap('Eva');
  assert.deepEqual(p.titles(), everything.filter((x) => x !== 'Yoga'));
  assert.equal(p.button().textContent, 'Calendars7 of 8');
  // Mark's own go; one the family's calendar holds too stays.
  await p.tap('Mark');
  assert.ok(!p.titles().includes('Shift') && p.titles().includes('Barbecue'));
  // Each pressed again: exactly the view, nothing to save.
  await p.tap('Eva');
  await p.tap('Mark');
  assert.deepEqual(p.titles(), everything);
  assert.equal(p.chosen(), 'Family');
  // Whom a calendar seen at `busy` is for is its person's alone to say.
  const all = HOME;
  const busy = { calendar: 'd_school', detail: 'busy' };
  assert.equal(store.isHidden(busy, { calendars: [], people: [], without: ['u_mia', 'u_leo'] }, all), false, 'a shared calendar names nobody');
  assert.equal(store.isHidden({ calendar: 'd_work', detail: 'busy' }, { calendars: [], people: [], without: ['u_mark'] }, all), true);
});

test('the face beside an event is that of the first of its people who is on; its label and its paper stay as they were', async () => {
  const p = await page();
  /** The mark beside an event, on screen and, where that is another, on paper. */
  const face = (title) => {
    const e = p.at.all((n) => n.is('cal-event')).find((n) => n.attributes['aria-label'].startsWith(`${title},`));
    const paper = e.all((n) => n.is('cal-paper'))[0]?.textContent;
    const mark = e.all((n) => n.is('avatar') || n.is('cal-mark'))[0].textContent;
    return paper ? `${mark}, on paper ${paper}` : mark;
  };
  const labels = () => p.at.all((n) => n.is('cal-event')).map((n) => n.attributes['aria-label']);
  const before = labels();
  const all = ['Fair', 'Piano', 'No lessons', 'Dinner', 'Pick up Mia', 'Barbecue'];
  assert.deepEqual(all.map(face), ['M', 'M', 'M', 'F', 'E', 'M']);
  await p.tap('Mia');
  assert.equal(face('Fair'), 'L, on paper M');
  assert.equal(face('No lessons'), 'L, on paper M', 'one that names nobody has the faces of its calendar');
  assert.equal(face('Pick up Mia'), 'E');
  assert.deepEqual(labels(), before.filter((l) => !l.startsWith('Piano,')));
  await p.tap('Leo');
  assert.equal(face('No lessons'), 'S, on paper M', 'nobody of it is on: the calendar');
  await p.tap('Mia');
  await p.tap('Eva');
  assert.equal(face('Pick up Mia'), 'M, on paper E');
  await p.tap('Leo');
  await p.tap('Eva');
  assert.deepEqual(all.map(face), ['M', 'M', 'M', 'F', 'E', 'M']);
  // Eva's calendar alone: what it holds for Mia keeps her face, as nobody hid her.
  EVENTS.push(['Bring the violin', 'd_eva', ['u_mia']]);
  const q = await page(HOME, [MIA, LEO, EVA, MARK], [{ id: 'x', name: 'X', calendars: ['d_eva'] }, TWO_SETS[0]]);
  EVENTS.pop();
  const marks = q.at.all((n) => n.is('cal-event')).map((e) => e.all((n) => n.is('avatar') || n.is('cal-mark'))[0].textContent);
  assert.deepEqual(marks, ['E', 'E', 'M']);
});

test('everything switched off shows nothing and says so, with everything again beside it; a view and a wall panel keep it', async () => {
  /** Every line whose name `these` takes, switched off. */
  const off = async (p, these) => {
    const names = p.panel().all((n) => n.is('show-line')).map((n) => n.all((x) => x.is('show-text'))[0].childNodes[0].textContent);
    for (const n of names) {
      if (these(n) && p.on(n)) p.line(n).click();
      await settle(60);
    }
  };
  const PEOPLE = ['Mia', 'Leo', 'Eva', 'Mark'];
  // The people first, then the calendars: also what is for someone who has no switch, in the calendar of one hidden.
  EVENTS.push(['Guests', 'd_eva', ['u_ann']]);
  const o = await page();
  await o.open();
  await off(o, (n) => PEOPLE.includes(n));
  assert.deepEqual(o.titles(), ['No lessons', 'Dinner', 'Barbecue', 'Guests'], 'what is for nobody hidden stays');
  await off(o, (n) => !PEOPLE.includes(n));
  await settle(200);
  assert.deepEqual(o.titles(), []);
  assert.ok(o.at.all((n) => n.is('cal-none'))[0]);
  EVENTS.pop();
  // The calendars alone: with none left nobody's events can show either.
  const p = await page();
  await p.open();
  await off(p, (n) => !PEOPLE.includes(n));
  await settle(200);
  assert.deepEqual(p.titles(), []);
  assert.deepEqual(p.onPills(), []);
  assert.equal(p.button().textContent, 'Calendars0 of 8');
  const none = () => p.at.all((n) => n.is('cal-none'))[0];
  assert.match(none().textContent, /^Nothing is chosen to show\.Show everything$/);
  // Kept as a view, it says so to the hub, and the same shows when it is chosen again.
  await p.press('Save as a view');
  const field = p.panel().all((n) => n.localName === 'input')[0];
  field.value = 'Quiet';
  field.fire('input');
  await settle(60);
  p.panel().all((n) => n.localName === 'form')[0].fire('submit');
  await settle(200);
  const saved = JSON.parse(JSON.stringify(store.view.value.sets.at(-1)));
  assert.equal(saved.nothing, true);
  assert.deepEqual(saved.calendars, []);
  p.panel().close();
  await settle(150);
  assert.ok(none());
  none().all((n) => n.localName === 'button')[0].click();
  await settle(200);
  assert.equal(none(), undefined);
  assert.deepEqual(p.titles(), EVENTS.map((e) => e[0]));
  // One person back from nothing: theirs alone, wherever they stand.
  requests.length = 0;
  const q = await page(HOME, [MIA, LEO, EVA, MARK], [{ id: 'quiet', name: 'Quiet', calendars: [], nothing: true }, ...TWO_SETS]);
  assert.deepEqual(q.titles(), []);
  assert.equal(q.asked(), undefined, 'nothing is asked for');
  await q.tap('Mark');
  assert.deepEqual(q.titles(), ['Shift', 'Barbecue']);
  assert.deepEqual(q.onPills(), ['Mark']);
  // The wall panel shows the same view, without the button.
  const { Board } = await load('/src/calendar/Board.tsx');
  store.view.value = { ...store.view.value, sets: [saved, { id: 'no_leo', name: 'Without Leo', calendars: [], without: ['u_leo'] }] };
  const quiet = await draw(h(Board, { options: { set: saved.id, days: 1, chores: false } }));
  await settle(200);
  assert.match(quiet.textContent, /Nothing is chosen to show\./);
  assert.ok(!quiet.textContent.includes('Show everything'));
  assert.equal(quiet.textContent.match(/Nothing/g).length, 1, 'and no day of it is called empty');
  // Nor does the agenda card on Home say "Nothing today".
  const { AgendaCard } = await load('/src/home/cards/agenda.tsx');
  const card = await draw(h(AgendaCard, { card: { type: 'agenda', options: { set: saved.id } }, size: 'small' }));
  await settle(200);
  assert.match(card.textContent, /Nothing is chosen to show\./);
  assert.ok(!card.textContent.includes('Nothing today'));
  const noLeo = await draw(h(Board, { options: { set: 'no_leo', days: 1, chores: false } }));
  await settle(200);
  assert.ok(noLeo.textContent.includes('Fair') && !noLeo.textContent.includes('Football'));
});

test('a view saved before anyone could be hidden shows what it did', async () => {
  // "Me" names the person: their calendar, and their events wherever they stand.
  const p = await page(HOME, [MIA, LEO, EVA, MARK], [{ id: 'me', name: 'Me', calendars: [], people: ['u_eva'] }, TWO_SETS[0]]);
  assert.deepEqual(p.titles(), ['Yoga', 'Pick up Mia']);
  assert.deepEqual(p.onPills(), ['Eva']);
  // Mia beside her: what is for Mia, and not what is for Leo alone; off again, the view as it was.
  await p.tap('Mia');
  assert.deepEqual(p.onPills(), ['Mia', 'Eva']);
  assert.deepEqual(p.titles(), ['Fair', 'Piano', 'No lessons', 'Yoga', 'Pick up Mia']);
  await p.tap('Mia');
  assert.deepEqual(p.titles(), ['Yoga', 'Pick up Mia']);
  // A list of calendars.
  const q = await page(HOME, [MIA, LEO, EVA, MARK], [{ id: 'x', name: 'X', calendars: ['d_family', 'd_eva'] }, TWO_SETS[0]]);
  assert.deepEqual(q.titles().sort(), ['Barbecue', 'Dentist', 'Dinner', 'Pick up Mia', 'Yoga']);
});

test('whatever is pressed, in any home: one person changes nobody else and the same press again takes it back, one calendar changes no other calendar, and all of them off is nothing', () => {
  let seed = 7;
  const rnd = (n) => (seed = (seed * 48271) % 2147483647) % n;
  const { withPerson, withCalendar } = choice;
  const { personOn } = store;
  for (let home = 0; home < 3000; home++) {
    const who = ['u_a', 'u_b', 'u_c', 'u_d'].slice(0, 1 + rnd(4));
    const all = Array.from({ length: 1 + rnd(7) }, (_, i) => {
      const k = rnd(4);
      return cal(k === 3 && i ? `holidays:${i}` : `d_${i}`, `C${i}`, k === 0 ? {} : k === 1 ? { owner: who[rnd(who.length)] } : k === 2 ? { people: who.filter(() => rnd(2)) } : { source: 'holidays' });
    });
    const known = store.peopleOf(all);
    let s = [{ calendars: [], people: [] }, { calendars: [], people: known.slice(0, 1) }, { calendars: [], people: [], nothing: true }, { calendars: all.filter(() => rnd(2)).map((c) => c.id), people: [] }][rnd(4)];
    const pills = (x) => known.map((p) => personOn(x, p, all));
    const cals = (x) => ((ids) => all.map((c) => ids.includes(c.id)))(store.calendarsOf(x, all).map((c) => c.id));
    for (let step = 0; step < 12; step++) {
      const was = JSON.stringify({ s, all });
      if (known.length && rnd(2)) {
        const i = rnd(known.length);
        const next = withPerson(s, known[i], !pills(s)[i], all, known);
        assert.deepEqual(pills(next), pills(s).map((on, k) => (k === i ? !on : on)), `${was} ${known[i]}`);
        const back = withPerson(next, known[i], pills(s)[i], all, known);
        assert.deepEqual([pills(back), cals(back)], [pills(s), cals(s)], `${was} ${known[i]} twice`);
        s = next;
      } else {
        const i = rnd(all.length);
        const next = withCalendar(s, all[i], !cals(s)[i], all);
        assert.deepEqual(cals(next), cals(s).map((on, k) => (k === i ? !on : on)), `${was} ${all[i].id}`);
        s = next;
      }
      assert.equal(store.isNothing(s, all), !cals(s).includes(true) && !pills(s).includes(true), was);
    }
    for (const c of all) if (cals(s)[all.indexOf(c)]) s = withCalendar(s, c, false, all);
    assert.ok(!cals(s).includes(true), 'the last one off is not every one again');
    assert.equal(store.isNothing(s, all), !pills(s).includes(true));
  }
});

test('while the tab is touched its synced calendars are read more often: asked for once a minute at most, and not where none shows', async () => {
  const watches = () => requests.filter((r) => r.path === '/calendar/watch').map((r) => (typeof r.body === 'string' ? JSON.parse(r.body) : r.body));
  const p = await page();
  const tab_ = () => p.at.all((n) => n.is('cal-page'))[0];
  assert.deepEqual(watches(), []);
  tab_().fire('pointerdown');
  tab_().fire('keydown');
  assert.deepEqual(watches(), [{ calendars: ['d_bins'] }]);
  await page(HOME.filter((c) => c.id !== 'd_bins')).then((q) => assert.throws(() => q.at.all((n) => n.is('cal-page'))[0].fire('pointerdown'), /nothing listens/));
});

test('Escape closes the panel and the focus is on the button again', async () => {
  const p = await page();
  const panel = await p.open();
  assert.ok(panel);
  panel.close();
  await settle(150);
  assert.equal(p.panel(), undefined);
  assert.equal(document.activeElement, p.button());
  assert.equal(p.button().attributes['aria-expanded'], 'false');
});

test('what shows is saved as a view with a name, which is chosen then, or into the one it began from; the views are managed from the panel', async () => {
  const p = await page();
  await p.open();
  assert.ok(!p.panel().textContent.includes('Save as a view'), 'nothing to save');
  p.line('School').all((n) => n.is('show-only'))[0].click();
  await settle(150);
  await p.press('Save as a view');
  const field = p.panel().all((n) => n.localName === 'input')[0];
  assert.equal(p.panel().all((n) => n.localName === 'label')[0].textContent, 'Name of the view');
  field.value = 'Kids';
  field.fire('input');
  await settle(60);
  p.panel().all((n) => n.localName === 'form')[0].fire('submit');
  await settle(200);
  assert.deepEqual(JSON.parse(JSON.stringify(store.view.value.sets.at(-1))), { id: 'kids', name: 'Kids', calendars: ['d_school'] });
  assert.equal(store.view.value.last.set, 'kids', 'the view just saved is the one shown');
  assert.ok(p.panel() && !p.panel().textContent.includes('Save as a view'));
  await p.press('Manage views');
  assert.match(p.panel().textContent, /Manage views.*A view is the people and calendars/);
  assert.deepEqual(p.panel().all((n) => n.localName === 'input').map((n) => n.value ?? n.attributes.value).slice(0, 3), ['Family', 'Me', 'Kids']);
  assert.equal(p.panel().all((n) => n.attributes['aria-label'] === 'Remove').length, 2, 'not the one shown');
  p.panel().close();
  await settle(150);
  assert.equal(p.panel(), undefined);
  assert.equal(document.activeElement, p.button());
  // Into the view it began from.
  const q = await page(HOME, [EVA, MARK], [{ id: 'us', name: 'Us', calendars: ['d_family', 'd_bins'] }]);
  await q.open();
  q.line('Bins').click();
  await settle(150);
  await q.press('Save as a view');
  await q.press('Save to Us');
  assert.deepEqual(JSON.parse(JSON.stringify(store.view.value.sets)), [{ id: 'us', name: 'Us', calendars: ['d_family'] }]);
  assert.equal(q.select(), undefined, 'one view, and nothing changed');
});

test('a day too narrow for the words of its kind keeps them for a screen reader behind a dot', async () => {
  const views = await load('/src/calendar/views.tsx');
  const days = ['2026-12-28', '2026-12-29'];
  const at = await draw(h(views.TimeGrid, { days, items: [], all: [], onOpen() {}, onSlot() {}, onMove() {}, types: new Map([[days[0], 'public_holiday'], [days[1], 'school_holiday']]) }));
  assert.deepEqual(at.all((n) => n.is('cal-daytype')).map((n) => n.textContent), ['Public holiday', 'School holiday']);
  const css = readFileSync(new URL('../src/calendar/calendar.css', import.meta.url), 'utf8');
  assert.match(css, /@container \(max-width: 72px\) \{\s*\.cal-col-head[^{]*\.cal-daytype \{ inline-size: 8px;[^}]*background: var\(--cal-dot/);
});
