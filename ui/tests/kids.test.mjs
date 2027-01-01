// The Kids view and lists in events (docs/development/ui.md, "The Calendar
// tab"): an emoji from a title's words in every language; times in
// words; the sleeps until a starred event; "#Shopping" in typed adding links
// the list of that name and any other # word is a tag; what to take to an
// event away from home, never asked for one at `busy`; and the canary: a
// parent's event the child sees at `busy` is "Amy is busy" in the Kids view,
// with neither its title nor its place, even if they came with it, and a
// list the child may not see is not there.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, refused, requests, settle } from './harness.mjs';

const CANARY = 'CANARY-AMY board';
let system, emoji, kids, add;

before(async () => {
  system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_mia', name: 'Mia' }, rights: { home: 'control' } };
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'] });
  emoji = await load('/src/emoji/words.ts');
  kids = await load('/src/calendar/kids.tsx');
  add = await load('/src/calendar/add.tsx');
});
after(done);

/** An instant near `soon` that keeps what a test puts from `before` ms before it to `after` ms after it within one
 *  of the home's days, today: run late in the evening, what went on past midnight would start tomorrow, which the
 *  Kids view does not show today; then it all ends a minute before midnight. */
async function todayNear(soon, before, after) {
  const time = await load('/src/calendar/time.ts');
  const from = time.startOf(time.today()) + before;
  const until = time.startOf(time.addDays(time.today(), 1)) - after - 60_000;
  return Math.max(from, Math.min(soon, until));
}

test("an event's icon comes from its title's words, in the languages read", async () => {
  for (const l of ['de', 'fr', 'pl', 'bg', 'ja', 'th']) await emoji.learn(l);
  const want = [
    ['Swimming', '🏊'],
    ['Schwimmen mit Oma', '🏊'],
    ['Natation', '🏊'],
    ['Basen z Mią', '🏊'],
    ['Плуване', '🏊'],
    ['水泳教室', '🏊'],
    ['เรียนว่ายน้ำ', '🏊'],
    ['Zahnarzt', '🦷'],
    ['Dentiste', '🦷'],
    ['Зъболекар', '🦷'],
    ['歯医者', '🦷'],
    ['Kindergeburtstag', '🎂'],
    ['Anniversaire de Mia', '🎂'],
    ['Рожден ден на Мия', '🎂'],
    ['ミアの誕生日', '🎂'],
    ['Go to the store', '🛒'],
    ['Lunch with Oma', '🍽️'],
    ['Grandma visits', '👵'],
    ['Zoo', '🦁'],
    ['Football training', '⚽'],
    ['Piano', '🎹'],
    ['Klavier', '🎹'],
    ['Bins out', '🗑️'],
    ['Bedtime', '🛏️'],
  ];
  for (const [title, icon] of want) assert.equal(emoji.iconFor(title), icon, title);
  assert.equal(emoji.iconFor('Board meeting'), '📅');
  assert.equal(emoji.iconFor('cards'), undefined, 'a short beginning matches a short word only');
  assert.ok(emoji.iconsFor('Italy trip: swimming').includes('🧳'));
});

test('a feast wins wherever its word stands, a word that says little only alone, and words that follow each other match together', () => {
  const want = [
    // A feast before the people in it.
    ["Mum's birthday", '🎂'],
    ['Urodziny mamy', '🎂'],
    ["Oma's Geburtstag", '🎂'],
    ['Рожден ден на баба', '🎂'],
    // A visit, a trip, Mum or Dad say less than the thing they go with.
    ['Visit Oma', '👵'],
    ['Oma besuchen', '👵'],
    ["Dad's football", '⚽'],
    ['Pack the swim bag', '🏊'],
    ['Trip to the zoo', '🦁'],
    ['Italy trip', '🧳'],
    ['Visit', '🤝'],
    // Words that follow each other.
    ['Ice cream', '🍦'],
    ['Ice skating', '⛸️'],
    ['Eis essen', '🍦'],
    ["Parents' evening", '🏫'],
    ['Field trip', '🚌'],
  ];
  for (const [title, icon] of want) assert.equal(emoji.iconFor(title), icon, title);
});

test('the things a child of six does have their pictures in English, German, French and Polish', () => {
  const want = [
    // Reading and stories.
    ['Reading with Dad', '📚'],
    ['Vorlesen', '📚'],
    ['Lecture avec papa', '📚'],
    ['Czytanie z tatą', '📚'],
    ['Story time', '📖'],
    ['Gute-Nacht-Geschichte', '📖'],
    ['Histoire du soir', '📖'],
    ['Bajka', '📖'],
    // Kindergarten, not a garden.
    ['Kindergarten', '🏫'],
    ['Kita', '🏫'],
    ['Crèche', '🏫'],
    ['Przedszkole', '🏫'],
    ['Gitara', '🎸'],
    // Play, snacks, walks, training (not a train).
    ['Playdate', '🧸'],
    ['Spielen mit Leo', '🧸'],
    ['Jouer avec Léo', '🧸'],
    ['Zabawa z Leo', '🧸'],
    ['Snack', '🍎'],
    ['Goûter', '🍎'],
    ['Przekąska', '🍎'],
    ['Walk the dog', '🚶'],
    ['Spaziergang', '🚶'],
    ['Promenade', '🚶'],
    ['Spacer', '🚶'],
    ['Training', '🏃'],
    ['Entraînement', '🏃'],
    ['Trening', '🏃'],
    ['Train to Vienna', '🚆'],
    // Doctors, baths, teeth, crafts, outings, games.
    ['Kinderarzt', '🩺'],
    ['Bain de Mia', '🛁'],
    ['Kąpiel', '🛁'],
    ['Brosser les dents', '🪥'],
    ['Basteln', '🎨'],
    ['Ausflug', '🚌'],
    ['Excursion', '🚌'],
    ['Wycieczka', '🚌'],
    ['Game night', '🎲'],
    ['Schach', '♟️'],
    ['Lego', '🧱'],
    ['Hallenbad', '🏊'],
    ['Sledging', '🛷'],
    ['Picnic', '🧺'],
    ['Sports day', '🏅'],
    ['Gym', '🏋️'],
  ];
  for (const [title, icon] of want) assert.equal(emoji.iconFor(title), icon, title);
});

test('every language has its own words for most things, each found by a title that is the word itself', async () => {
  const { languages } = await load('/src/text/t.ts');
  for (const l of languages) {
    const lines = (await load(`/src/emoji/words/${l}.ts`)).default.split('\n').map((line) => line.split(' '));
    assert.ok(lines.length >= 100, `${l}: ${lines.length}`);
    assert.equal(new Set(lines.map((x) => x[0])).size, lines.length, `${l}: an emoji twice`);
    await emoji.learn(l);
    for (const [icon, ...words] of lines) {
      assert.ok(words.length && words.every(Boolean), `${l}: ${icon}`);
      for (const w of words) assert.ok(emoji.iconsFor(w.replaceAll('.', '').replaceAll('+', ' ')).includes(icon), `${l}: ${icon} ${w}`);
    }
  }
});

test('times in words and the sleeps until a starred event', () => {
  // At breakfast time, never "after breakfast": the Breakfast stone itself is at 7:15; school at 8 is in the morning.
  assert.equal(kids.inWords(7 * 60 + 15, true), 'at breakfast time');
  assert.equal(kids.inWords(8 * 60, true), 'in the morning');
  assert.equal(kids.inWords(16 * 60, true), 'after school');
  assert.equal(kids.inWords(16 * 60, false), 'in the afternoon');
  assert.equal(kids.inWords(20 * 60, false), 'at bedtime');
  assert.equal(kids.sleeps('2026-11-28', '2026-11-25'), 3);
  assert.equal(kids.sleeps('2026-11-25', '2026-11-25'), 0);
});

test('#Shopping links the list of that name; a # word that names no list stays a tag', () => {
  const have = [
    { id: 'd_shopping', name: 'Shopping', kind: 'shopping', default: true, open: 5, due: 0 },
    { id: 'd_errands', name: "Amy's errands", kind: 'todo', default: false, open: 2, due: 0 },
  ];
  const r = add.hashes('Swimming Tue 17:00 #Shopping #sport', have);
  assert.equal(r.title, 'Swimming Tue 17:00');
  assert.deepEqual(
    r.lists.map((l) => l.id),
    ['d_shopping'],
  );
  assert.deepEqual(r.tags, ['sport']);
  assert.deepEqual(
    add.hashes("Post #Amy'serrands", have).lists.map((l) => l.id),
    ['d_errands'],
    'a name with spaces is typed without them',
  );
});

test("canary_kids: a parent's busy block is 'Amy is busy' with no title or place, in the words and in every attribute, on a child's screen and on a wall panel, and a list the child may not see is not there", async () => {
  // Amy's busy block, from 10 minutes before, and Swimming, until 2 h 30 after, both today.
  const s = await todayNear(Date.now() + 60_000, 600_000, 9000_000);
  const calendars = [
    { id: 'd_family', name: 'Family', events: 2, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: false },
    { id: 'd_amy_work', name: 'Amy work', events: 1, soon: 30, source: 'homesm', owner: 'u_amy', colour: 'violet', level: 'busy', writable: false },
  ];
  answers((method, path) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }], settings: { kids: true } };
    if (path === '/people') return [{ id: 'u_amy', name: 'Amy', colour: 'violet' }, { id: 'u_mia', name: 'Mia', colour: 'amber' }];
    if (path === '/lists') return [];
    if (path.startsWith('/calendar/items'))
      return {
        from: '',
        to: '',
        more: false,
        items: [
          // What a wrong core would send along: the Kids view still says only whose busy time it is.
          { kind: 'event', calendar: 'd_amy_work', event: 'e1', occurrence: 'e1', starts: new Date(s - 600_000).toISOString(), ends: new Date(s + 3600_000).toISOString(), all_day: false, detail: 'busy', busy: true, can: [], title: CANARY, place: 'Room CANARY' },
          { kind: 'event', calendar: 'd_family', event: 'e2', occurrence: 'e2', starts: new Date(s + 7200_000).toISOString(), ends: new Date(s + 9000_000).toISOString(), all_day: false, detail: 'full', busy: true, title: 'Swimming', people: ['u_mia'], lists: ['d_shopping'], star: true, can: [] },
        ],
      };
    return {};
  });
  await (await load('/src/state/system.ts')).loadPeople?.();
  /** What a screen reader or a pointer reads besides the words: every attribute of every element. */
  const attributes = (page) =>
    page
      .all(() => true)
      .flatMap((n) => Object.values(n.attributes))
      .join(' ');
  // The child's own view, and a wall panel's: its day in three parts, the walker, "+n more", its wish card.
  for (const panel of [false, true]) {
    const page = await draw(h(kids.KidsView, { all: calendars, panel }));
    await settle(300);
    const text = page.textContent;
    const attrs = attributes(page);
    assert.ok(text.includes('Amy is busy'), `panel ${panel}: ${text}`);
    assert.ok(text.includes('Swimming'), `panel ${panel}: ${text}`);
    if (panel) assert.ok(page.all((n) => n.is('kids-parts')).length === 1, 'the panel draws its day in parts');
    for (const leak of ['CANARY', 'Room', 'd_errands']) {
      assert.ok(!text.includes(leak), `panel ${panel}, ${leak} in the text: ${text}`);
      assert.ok(!attrs.includes(leak), `panel ${panel}, ${leak} in an attribute: ${attrs}`);
    }
    page.remove();
  }
  assert.equal(kids.kidsTitle({ kind: 'event', calendar: 'd_amy_work', detail: 'busy', title: CANARY }, calendars), 'Amy is busy');
});

test('sleeps until a starred event count the days of the home, not of UTC: a New York evening is today', async () => {
  const time = await load('/src/calendar/time.ts');
  time.showIn('America/New_York');
  try {
    // 19:30 in New York on 23 December is 00:30 UTC on the 24th.
    const party = { kind: 'event', calendar: 'd_family', event: 'p', occurrence: 'p', starts: '2026-12-24T01:30:00Z', ends: '2026-12-24T03:00:00Z', all_day: false, detail: 'full', busy: true, title: 'Christmas party', star: true, can: [] };
    assert.equal(kids.dayStarts(party), '2026-12-23');
    assert.equal(kids.sleeps(kids.dayStarts(party), '2026-12-23'), 0, 'today, not "1 sleep"');
    assert.equal(kids.dayStarts({ ...party, all_day: true, starts: '2026-12-24', ends: '2026-12-25' }), '2026-12-24');
  } finally {
    time.showIn('');
  }
  // East of UTC: 00:30 in London on the 24th is 23:30 UTC on the 23rd.
  assert.equal(kids.dayStarts({ kind: 'event', all_day: false, starts: '2026-12-24T00:30:00Z' }), '2026-12-24');
});

test('Read to me on a speaker says only what a speaker may say: the core cuts the day for the room', async () => {
  const live = await load('/src/state/live.ts');
  // Swimming and Parents' secret, both today: the day read to the room is today's.
  const s = await todayNear(Date.now() + 30 * 60_000, 0, 2 * 3600_000);
  const calendars = [
    { id: 'd_family', name: 'Family', events: 1, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: false },
    { id: 'd_parents', name: 'Parents', events: 1, soon: 30, source: 'homesm', owner: 'home', colour: 'violet', level: 'titles', writable: false },
  ];
  const at = (h) => new Date(s + h * 3600_000).toISOString();
  const swim = { kind: 'event', calendar: 'd_family', event: 'e1', occurrence: 'e1', starts: at(0), ends: at(1), all_day: false, detail: 'full', busy: true, title: 'Swimming', can: [] };
  const secret = { kind: 'event', calendar: 'd_parents', event: 'e2', occurrence: 'e2', starts: at(1.5), ends: at(2), all_day: false, detail: 'titles', busy: true, title: CANARY, can: [] };
  live.devices.value = [
    { id: 'd_voice', name: 'Voice', module: 'x', kind: 'speaker', place: 'p_home', parts: [{ id: 'main', capabilities: [{ capability: 'speech' }] }] },
    { id: 'd_kitchen', name: 'Kitchen speaker', module: 'x', kind: 'speaker', place: 'p_home', parts: [{ id: 'main', capabilities: [{ capability: 'media_playback', features: ['play_url'] }] }] },
  ];
  let said = null;
  answers((method, path, body) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }], settings: { kids: true, kids_times: 'clock' } };
    if (path === '/lists') return [];
    // The day as the speaker may say it: Parents is only `busy` for the household.
    if (path.startsWith('/calendar/items') && path.includes('speaker=true')) return { from: '', to: '', more: false, items: [swim, { ...secret, detail: 'busy', title: undefined }] };
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items: [swim, secret] };
    if (method === 'POST' && path === '/devices/d_voice/say') {
      said = body;
      return { id: 'op_1', state: 'confirmed', kind: 'command' };
    }
    return {};
  });
  const page = await draw(h(kids.KidsView, { all: calendars }));
  await settle(300);
  const select = page.all((n) => n.localName === 'select')[0];
  assert.ok(select, 'a speaker to read on');
  select.fire('change', { target: { value: 'd_voice d_kitchen main' } });
  await settle();
  const read = page.all((n) => n.localName === 'button' && n.textContent.includes('Read to me'))[0];
  read.click();
  await settle(300);
  assert.ok(said, 'the speaker was asked to say the day');
  assert.ok(said.text.includes('Swimming'), said.text);
  assert.ok(!said.text.includes(CANARY), `the room hears nothing the household may not: ${said.text}`);
  assert.ok(requests.some((r) => r.path.startsWith('/calendar/items') && r.path.includes('speaker=true')));
  live.devices.value = undefined;
});

test("New list asks for its name, and offers the event's title only where the household reads it", async () => {
  const links = await load('/src/calendar/links.tsx');
  const full = { detail: 'full' };
  const home = { owner: 'home', levels: { others: 'full' } };
  assert.equal(links.titleIsOpen({ private: false }, full, home), true);
  assert.equal(links.titleIsOpen({ private: true }, full, home), false, 'a private event');
  assert.equal(links.titleIsOpen({ private: false }, full, { owner: 'u_amy' }), false, 'a personal calendar');
  assert.equal(links.titleIsOpen({ private: false }, full, { owner: 'home', levels: { others: 'busy' } }), false, 'the household sees it busy');
  answers((method, path) => (path === '/lists' ? [] : {}));
  const ev = { id: 'e', calendar: 'd_amy', title: CANARY, starts: '2026-11-26T17:00:00Z', ends: '2026-11-26T18:00:00Z', all_day: false, private: true, lists: [] };
  const item = { kind: 'event', calendar: 'd_amy', event: 'e', occurrence: 'e', starts: ev.starts, ends: ev.ends, all_day: false, detail: 'full', busy: true, title: CANARY, can: ['edit'] };
  const page = await draw(h(links.Links, { ev, item, c: { id: 'd_amy', name: 'Amy', owner: 'u_amy', source: 'homesm' }, may: true, onEv: () => {} }));
  page.all((n) => n.localName === 'button' && n.textContent.includes('New list'))[0].click();
  await settle();
  const field = page.all((n) => n.localName === 'input')[0];
  assert.ok(field, 'the name is asked for');
  assert.ok(!String(field.value ?? field.attributes.value ?? '').includes(CANARY), 'the private title is not offered');
  assert.ok(page.textContent.includes("everyone who sees the home reads its name"), page.textContent);
});

test("the Where field sends only words typed in it to the address search, never a synced event's place it opened with", async () => {
  const where = await load('/src/calendar/where.tsx');
  const sys = await load('/src/state/system.ts');
  const was = sys.system.value;
  sys.setSystem({ ...was, maps: { search: true } });
  answers((method, path) => (path === '/calendar/places' ? { zones: [], used: [] } : path.startsWith('/maps/search') ? [] : {}));
  requests.length = 0;
  const { useState } = await import('preact/hooks');
  function Host() {
    const [place, setPlace] = useState({ text: 'Bahnhofstrasse 3, Köln' });
    return h(where.WhereField, { place, onPlace: setPlace });
  }
  const page = await draw(h(Host, {}));
  const input = page.all((n) => n.localName === 'input')[0];
  input.fire('focus');
  await settle(500);
  assert.ok(!requests.some((r) => r.path.startsWith('/maps/search')), 'nothing looked up by itself');
  input.fire('input', { target: { value: 'Museumstrasse 17' } });
  await settle(500);
  const asked = requests.filter((r) => r.path.startsWith('/maps/search'));
  assert.equal(asked.length, 1, JSON.stringify(asked));
  assert.ok(asked[0].path.includes('Museumstrasse'), asked[0].path);
  sys.setSystem(was);
});

test('on a wall panel the wish card asks which child wishes, and says only how many got it where the core names nobody', async () => {
  const calendars = [{ id: 'd_family', name: 'Family', events: 0, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: false }];
  let wished = null;
  answers((method, path, body) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }], settings: {} };
    if (path === '/people') return [{ id: 'u_amy', name: 'Amy', colour: 'violet' }, { id: 'u_mia', name: 'Mia', colour: 'amber', child: true }, { id: 'u_kitchen', name: 'Kitchen panel', panel: true }];
    if (path === '/lists') return [];
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items: [] };
    if (method === 'POST' && path === '/calendar/wish') {
      wished = body;
      return { count: 2 };
    }
    return {};
  });
  await (await load('/src/state/system.ts')).loadPeople(true);
  const page = await draw(h(kids.KidsView, { all: calendars, panel: true }));
  await settle(300);
  assert.ok(page.textContent.includes('Who wishes?'), page.textContent);
  const button = (text) => page.all((n) => n.localName === 'button' && n.textContent.includes(text))[0];
  assert.ok(!button('Kitchen panel'), 'the panel is no child');
  button('Mia').click();
  await settle();
  button('Zoo').click();
  await settle();
  button('Send my wish').click();
  await settle(300);
  assert.deepEqual(wished, { calendar: 'd_family', title: 'Zoo', icon: '🦁', who: 'u_mia' });
  assert.ok(page.textContent.includes('Your wish is sent: 🦁 Zoo'), page.textContent);
});

test("New list made for an event whose 3 links the person cannot all see is removed again when the link is refused; a list opened in place takes new items", async () => {
  const links = await load('/src/calendar/links.tsx');
  const have = [
    { id: 'd_shopping', name: 'Shopping', kind: 'shopping', default: true, open: 0, due: 0 },
    { id: 'd_packing', name: 'Packing', kind: 'todo', default: false, open: 1, due: 0 },
  ];
  const added = [];
  answers((method, path, body) => {
    if (method === 'GET' && path === '/lists') return have;
    if (method === 'GET' && path === '/lists/d_shopping') return { ...have[0], items: [] };
    if (method === 'POST' && path === '/lists') return { id: 'd_new', name: body.name, kind: body.kind, default: false, open: 0, due: 0 };
    if (method === 'POST' && path === '/lists/d_shopping/items') {
      added.push(body.text);
      return { id: `i${added.length}`, text: body.text, done: false, position: added.length };
    }
    // The event's third link is to a list this person does not see: the core counts it.
    if (method === 'PATCH' && path.startsWith('/calendars/d_family/events/e')) return refused(422, 'invalid', '/lists');
    if (method === 'DELETE' && path === '/devices/d_new') return { id: 'op_1', state: 'confirmed', kind: 'command' };
    return {};
  });
  requests.length = 0;
  const ev = { id: 'e', calendar: 'd_family', title: 'Go to the store', starts: '2026-11-27T17:00:00Z', ends: '2026-11-27T18:00:00Z', all_day: false, private: false, lists: ['d_shopping', 'd_packing'] };
  const item = { kind: 'event', calendar: 'd_family', event: 'e', occurrence: 'e', starts: ev.starts, ends: ev.ends, all_day: false, detail: 'full', busy: true, title: ev.title, can: ['edit'] };
  const page = await draw(h(links.Links, { ev, item, c: { id: 'd_family', name: 'Family', owner: 'home', source: 'homesm' }, may: true, onEv: () => {} }));
  await settle(200);
  const button = (text) => page.all((n) => n.localName === 'button' && n.textContent.includes(text))[0];
  button('New list').click();
  await settle();
  button('Make the list').click();
  await settle(300);
  assert.ok(requests.some((r) => r.method === 'POST' && r.path === '/lists'), 'the list was made');
  assert.ok(requests.some((r) => r.method === 'DELETE' && r.path === '/devices/d_new'), 'and removed again: no empty list left in Lists');
  const said = (await load('/src/state/toasts.ts')).toasts.value.map((x) => x.text);
  assert.ok(said.includes('This event already has 3 lists'), JSON.stringify(said));
  assert.ok(page.textContent.includes('Shopping'), page.textContent);
  // Shopping opened in place: nothing to buy yet, and an item added there.
  button('Shopping').click();
  await settle(200);
  assert.ok(page.textContent.includes('Nothing to buy yet.'), page.textContent);
  const field = page.all((n) => n.localName === 'input' && n.attributes.placeholder === 'Add an item')[0];
  assert.ok(field, 'a field to add an item');
  field.fire('input', { target: { value: 'Apples' } });
  await settle();
  page.all((n) => n.localName === 'form')[0].fire('submit');
  await settle(200);
  assert.deepEqual(added, ['Apples']);
  assert.ok(page.textContent.includes('Apples'), page.textContent);
});

test('typed adding reads the lists again when the field is focused, and its Undo toast says the title saved, not the # words', async () => {
  const read = await load('/src/lists/shop/read.ts');
  const toasts = await load('/src/state/toasts.ts');
  let have = [{ id: 'd_shopping', name: 'Shopping', kind: 'shopping', default: true, open: 2, due: 0 }];
  let posted = null;
  answers((method, path, body) => {
    if (path === '/lists') return have;
    if (method === 'POST' && path === '/calendars/d_family/events') {
      posted = body;
      return { id: 'e1', calendar: 'd_family', title: body.title, starts: body.starts, ends: body.ends, all_day: false };
    }
    return {};
  });
  await add.readLists();
  assert.deepEqual(add.hashes('Party #Party').tags, ['Party'], 'no list Party yet: a tag');
  // A list made since, in a sheet or on another device: focusing the field reads it.
  have = [...have, { id: 'd_party', name: 'Party', kind: 'todo', default: false, open: 0, due: 0 }];
  await add.readLists();
  assert.deepEqual(
    add.hashes('Party #Party').lists.map((l) => l.id),
    ['d_party'],
  );
  const r = read.read('Swimming #Shopping', { words: await read.loadWords('en'), calendar: true });
  const family = { id: 'd_family', name: 'Family', source: 'homesm', owner: 'home', writable: true };
  assert.equal(await add.addTyped(r, '2026-11-26', family, () => {}), true);
  assert.equal(posted.title, 'Swimming');
  assert.deepEqual(posted.lists, ['d_shopping']);
  const said = toasts.toasts.value.map((x) => x.text);
  assert.ok(said.some((x) => x.includes('Swimming') && !x.includes('#Shopping')), JSON.stringify(said));
});

test("an event whose title suggests no icon gets a plain calendar page in the Kids view, never the star of a countdown", () => {
  const base = { kind: 'event', calendar: 'd_family', event: 'p', occurrence: 'p', starts: '2026-11-26', ends: '2026-11-26', all_day: true, detail: 'full', busy: true, can: [] };
  assert.equal(kids.iconOf({ ...base, title: 'Paper collection' }), '📅');
  assert.equal(kids.iconOf({ ...base, title: 'Swimming' }), '🏊');
  assert.equal(kids.iconOf({ ...base, title: 'Paper collection', icon: '⭐' }), '⭐', 'its own icon stays');
});

test('the Where field lists a zone once: a place used before that is the zone by its own name is left out', async () => {
  const where = await load('/src/calendar/where.tsx');
  const school = { id: 'z_school', name: 'School', icon: 'school', latitude: 51.51437, longitude: -0.1749, radius: 200 };
  const shown = where.usedShown({
    zones: [school],
    used: [
      { text: 'School', zone: 'z_school', used: '2026-11-20T11:00:00Z' },
      { text: 'School gym, Parkstrasse 3', zone: 'z_school', used: '2026-11-21T11:00:00Z' },
      { text: 'Dentist', used: '2026-11-22T11:00:00Z' },
    ],
  });
  assert.deepEqual(
    shown.map((u) => u.text),
    ['School gym, Parkstrasse 3', 'Dentist'],
  );
});

test('Open in maps on a phone opens its own maps app: maps: on an iPhone, geo: elsewhere, never a map site', async () => {
  const where = await load('/src/calendar/where.tsx');
  const at = '51.50909,-0.14147';
  assert.equal(where.mapsLink(at, 'Dentist', 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)', 5), 'maps:?ll=51.50909,-0.14147&q=Dentist');
  assert.equal(where.mapsLink(at, 'Dentist', 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)', 5), 'maps:?ll=51.50909,-0.14147&q=Dentist', 'an iPad that says it is a Mac');
  assert.equal(where.mapsLink(at, 'Dentist', 'Mozilla/5.0 (Linux; Android 15; Pixel 9)', 5), 'geo:51.50909,-0.14147?q=51.50909,-0.14147(Dentist)');
});

test("a day bubble of the Kids view's week shows that day's path when tapped, and Today brings today back", async () => {
  const calendars = [{ id: 'd_family', name: 'Family', events: 2, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: false }];
  const time = await load('/src/calendar/time.ts');
  // Another day of the week shown: the day after today, or before it on the week's last day.
  const from = time.weekStart(time.today(), time.firstDay());
  const tomorrow = time.addDays(time.today(), time.today() === time.addDays(from, 6) ? -1 : 1);
  const at = (day, h) => new Date(time.instant(day, h * 60)).toISOString();
  answers((method, path) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }], settings: { kids_times: 'clock' } };
    if (path === '/lists') return [];
    if (path.startsWith('/calendar/items'))
      return { from: '', to: '', more: false, items: [{ kind: 'event', calendar: 'd_family', event: 'z', occurrence: 'z', starts: at(tomorrow, 10), ends: at(tomorrow, 12), all_day: false, detail: 'full', busy: true, title: 'Zoo trip', can: [] }] };
    return {};
  });
  const page = await draw(h(kids.KidsView, { all: calendars }));
  await settle(300);
  const path = () => page.all((n) => n.attributes?.['data-part'] === 'path')[0].textContent;
  assert.ok(!path().includes('Zoo trip'), 'today has no zoo');
  // The day's number whole: the 2nd is not the 27th, in the week where a month begins.
  const bubble = page.all((n) => n.localName === 'button' && n.attributes.class?.includes('kids-day') && n.textContent.match(/\d+/)?.[0] === String(Number(tomorrow.slice(8))) && !n.attributes.class.includes('is-today'))[0];
  bubble.click();
  await settle();
  assert.ok(path().includes('Zoo trip'), path());
  page.all((n) => n.localName === 'button' && n.textContent === 'Today' && !n.attributes.class?.includes('kids-day'))[0].click();
  await settle();
  assert.ok(!path().includes('Zoo trip'), 'back on today');
});

test("what the children call a parent names her in the Kids view, someone named to nobody is 'Someone is busy', and a child sends her own four wishes", async () => {
  // Amy's busy block and Gina's an hour later, both today.
  const s = await todayNear(Date.now() + 60_000, 600_000, 2 * 3600_000);
  const calendars = [
    { id: 'd_family', name: 'Family', events: 1, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: false },
    { id: 'd_amy_work', name: 'Amy work', events: 1, soon: 30, source: 'homesm', owner: 'u_amy', colour: 'violet', level: 'busy', writable: false },
    { id: 'd_gina', name: 'Gina', events: 1, soon: 30, source: 'homesm', owner: 'u_gina', colour: 'teal', level: 'busy', writable: false },
  ];
  const busy = (calendar, at) => ({ kind: 'event', calendar, event: calendar, occurrence: calendar, starts: new Date(at).toISOString(), ends: new Date(at + 3600_000).toISOString(), all_day: false, detail: 'busy', busy: true, can: [] });
  let wished = null;
  answers((method, path, body) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }], settings: { kids: true } };
    // Gina, whose calendar the household sees, is not named to Mia's tablet here.
    if (path === '/people')
      return [
        { id: 'u_amy', name: 'Amy', kids_name: 'Mum', colour: 'violet' },
        { id: 'u_ben', name: 'Ben', kids_name: 'Dad', colour: 'blue' },
        { id: 'u_mia', name: 'Mia', colour: 'amber', child: true },
      ];
    if (path === '/people/u_mia/wishes') return { writable: false, wishes: [{ icon: '🛝', text: 'Playground' }, { icon: '🍦', text: 'Ice cream' }, { icon: '👵', text: 'Visit Oma' }, { icon: '🦁', text: 'Zoo' }] };
    if (path === '/lists') return [];
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items: [busy('d_amy_work', s - 600_000), busy('d_gina', s + 3600_000)] };
    if (method === 'POST' && path === '/calendar/wish') {
      wished = body;
      return { count: 2, to: ['u_amy', 'u_ben'] };
    }
    return {};
  });
  await (await load('/src/state/system.ts')).loadPeople(true);
  const page = await draw(h(kids.KidsView, { all: calendars }));
  await settle(300);
  const text = page.textContent;
  assert.ok(text.includes('Mum is busy'), text);
  assert.ok(!text.includes('Amy is busy'), 'the Kids view says what the children call her');
  assert.ok(text.includes('Someone is busy'), text);
  assert.ok(text.includes('Hi Mia!'), 'the reader by their own name');
  const button = (t) => page.all((n) => n.localName === 'button' && n.textContent.includes(t))[0];
  for (const w of ['Playground', 'Ice cream', 'Visit Oma', 'Zoo']) assert.ok(button(w), `${w}: ${text}`);
  assert.ok(!button('Pizza night'), 'her own four, not the usual ones');
  button('Visit Oma').click();
  await settle();
  button('Send my wish').click();
  await settle(300);
  assert.deepEqual(wished, { calendar: 'd_family', title: 'Visit Oma', icon: '👵' });
  assert.ok(page.textContent.includes('Mum and Dad got your wish: 👵 Visit Oma'), page.textContent);
});

test("an adult who opens the Kids view keeps the tab's rows; a child whose default it is sees it alone", async () => {
  const system = await load('/src/state/system.ts');
  const store = await load('/src/calendar/store.ts');
  const tab = await load('/src/calendar/CalendarTab.tsx');
  const calendars = [{ id: 'd_family', name: 'Family', events: 0, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: true }];
  answers((method, path) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return store.view.value;
    if (path === '/people') return [{ id: 'u_amy', name: 'Amy', colour: 'violet' }, { id: 'u_mia', name: 'Mia', colour: 'amber', child: true }];
    if (path === '/lists') return [];
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items: [] };
    if (path.startsWith('/calendar/days')) return { days: [] };
    return {};
  });
  await system.loadPeople(true);
  store.calendars.value = calendars;
  const was = system.session.value;
  const open = async (person, kids) => {
    system.session.value = { person: { id: person, name: person }, rights: { home: 'control' } };
    store.view.value = { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }], settings: { kids } };
    location.pathname = '/calendar';
    location.search = '?view=kids';
    const page = await draw(h(tab.CalendarPage, { params: {} }));
    await settle(400);
    return page;
  };
  const has = (page, label) => page.all((n) => n.attributes['aria-label'] === label).length > 0;
  try {
    const amy = await open('u_amy', false);
    assert.ok(has(amy, 'View'), "the view switch: " + amy.textContent);
    assert.ok(has(amy, 'Which calendars show'), 'the chips of people and calendars');
    assert.ok(amy.all((n) => n.attributes.role === 'radio' && String(n.attributes['aria-checked']) === 'true' && n.textContent === 'Kids').length === 1, 'Kids is the view chosen');
    assert.ok(amy.textContent.includes('Hi Amy!'), amy.textContent);
    assert.ok(!amy.textContent.includes('All views'), 'the switch is there instead');
    const mia = await open('u_mia', true);
    assert.ok(!has(mia, 'View') && !has(mia, 'Which calendars show'), "a child's own Kids view is alone: " + mia.textContent);
    assert.ok(mia.textContent.includes('All views'), mia.textContent);
  } finally {
    system.session.value = was;
    location.search = '';
    location.pathname = '/';
  }
});

test("the sky over the greeting follows the home's day: by its sunrise and sunset where it has them, else by the clock", async () => {
  assert.equal(kids.skyAt(5 * 60), 'night');
  assert.equal(kids.skyAt(7 * 60 + 30), 'dawn');
  assert.equal(kids.skyAt(12 * 60), 'day');
  assert.equal(kids.skyAt(18 * 60), 'dusk');
  assert.equal(kids.skyAt(22 * 60), 'night');
  const now = Date.parse('2026-11-26T16:00:00Z');
  const at = (min) => new Date(now + min * 60_000).toISOString();
  assert.equal(kids.skyAt(8 * 60, { up: true, changes: at(8 * 60) }, now), 'dawn', 'the morning sun');
  assert.equal(kids.skyAt(13 * 60, { up: true, changes: at(3 * 60) }, now), 'day');
  assert.equal(kids.skyAt(16 * 60, { up: true, changes: at(40) }, now), 'dusk', 'its last hour of light');
  assert.equal(kids.skyAt(17 * 60 + 30, { up: false, changes: at(14 * 60) }, now), 'dusk', 'the evening after sunset');
  assert.equal(kids.skyAt(22 * 60, { up: false, changes: at(9 * 60) }, now), 'night');
  assert.equal(kids.skyAt(7 * 60, { up: false, changes: at(30) }, now), 'dawn', 'just before sunrise');
});

test("today's road: a stone an event in its person's colour, the one on now marked, a job done today where it was done; stars said in words; the number of sleeps big, a moon a night up to two weeks, past them the number alone", async () => {
  const time = await load('/src/calendar/time.ts');
  // Reading on now and Swimming after it, both within one of the home's days, today: in the evening each lasts
  // at most a third of what is left of the day, and in its last three minutes the test waits for the next day.
  const midnight = () => time.startOf(time.addDays(time.today(), 1));
  if (midnight() - Date.now() < 180_000) await new Promise((go) => setTimeout(go, midnight() - Date.now() + 1000));
  const s = Date.now();
  const u = Math.min(3600_000, (midnight() - s) / 3);
  const calendars = [{ id: 'd_family', name: 'Family', events: 3, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: false }];
  const ev = (id, from, to, extra) => ({ kind: 'event', calendar: 'd_family', event: id, occurrence: id, starts: new Date(from).toISOString(), ends: new Date(to).toISOString(), all_day: false, detail: 'full', busy: true, can: [], ...extra });
  const day = (n) => time.addDays(time.today(), n);
  answers((method, path) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }], settings: { kids: true, kids_times: 'clock' } };
    if (path === '/people') return [{ id: 'u_amy', name: 'Amy', kids_name: 'Mum', colour: 'violet' }, { id: 'u_mia', name: 'Mia', colour: 'amber', child: true }];
    if (path === '/lists') return [{ id: 'd_jobs', name: "Mia's jobs", kind: 'chores', default: false, open: 1, due: 0 }];
    if (path === '/lists/d_jobs')
      return { id: 'd_jobs', name: "Mia's jobs", kind: 'chores', stars: { u_mia: 3 }, items: [{ id: 'i1', text: 'Feed the cat', done: true, done_at: new Date().toISOString(), for: ['u_mia'], stars: 1, position: 1 }, { id: 'i2', text: 'Tidy your room', done: false, for: ['u_mia'], stars: 2, position: 2 }] };
    if (path.startsWith('/calendar/items'))
      return {
        from: '',
        to: '',
        more: false,
        items: [
          ev('reading', Math.max(time.startOf(time.today()), s - 600_000), s + (u * 5) / 6, { title: 'Reading with Dad', people: ['u_mia'] }),
          ev('swim', s + u, s + 2 * u, { title: 'Swimming', people: ['u_amy'] }),
          { ...ev('grandma', 0, 0, { title: 'Grandma visits', star: true }), all_day: true, starts: day(3), ends: day(3) },
          { ...ev('market', 0, 0, { title: 'Christmas market', star: true }), all_day: true, starts: day(10), ends: day(10) },
          { ...ev('party', 0, 0, { title: 'Big party', star: true }), all_day: true, starts: day(20), ends: day(20) },
        ],
      };
    return {};
  });
  await (await load('/src/state/system.ts')).loadPeople(true);
  const page = await draw(h(kids.KidsView, { all: calendars }));
  await settle(400);
  const road = page.all((n) => n.attributes?.['data-part'] === 'path')[0];
  const stop = (title) => road.all((n) => n.localName === 'li' && n.is('kids-stop') && n.textContent.includes(title))[0];
  assert.ok(stop('Reading with Dad').is('is-now'), 'the stone on now');
  assert.equal(stop('Reading with Dad').style['--kc'], 'var(--k-amber)', "Mia's colour");
  assert.equal(stop('Swimming').style['--kc'], 'var(--k-violet)', "Mum's colour");
  assert.ok(stop('Swimming').is('is-next'));
  assert.equal(road.all((n) => n.attributes?.['data-road'] === 'now').length, 1);
  assert.ok(stop('Feed the cat')?.is('is-job'), `the job done today is on the road: ${road.textContent}`);
  assert.ok(!stop('Tidy your room'), 'a job not done yet is not');
  assert.ok(road.textContent.includes('Nothing planned'), 'a part with nothing in it says so');
  // Her stars and a job's, said in words; the picture and the number hidden from a screen reader.
  const stars = page.all((n) => n.is('kids-stars'))[0];
  assert.ok(stars.textContent.includes('3 stars'), stars.textContent);
  assert.equal(stars.attributes['aria-label'], undefined, 'no label on a span, which a screen reader may skip');
  const tidy = page.all((n) => n.localName === 'button' && n.is('kids-job') && n.textContent.includes('Tidy your room'))[0];
  assert.ok(tidy.textContent.includes('2 stars'), tidy.textContent);
  assert.ok(['dawn', 'day', 'dusk', 'night'].includes(page.all((n) => n.attributes?.['data-part'] === 'hello')[0].attributes['data-sky']));
  const sleep = (title) => page.all((n) => n.localName === 'button' && n.is('kids-sleep') && n.textContent.includes(title))[0];
  const moons = (title) => sleep(title).all((n) => n.is('kids-moons'))[0]?.all((n) => n.localName === 'i').length ?? 0;
  const big = (title) => sleep(title).all((n) => n.is('kids-sleep-n'))[0]?.textContent;
  assert.deepEqual([big('Grandma visits'), moons('Grandma visits')], ['3', 3], 'three sleeps: the number big, three moons');
  assert.ok(sleep('Grandma visits').textContent.includes('3 sleeps until'), sleep('Grandma visits').textContent);
  assert.deepEqual([big('Christmas market'), moons('Christmas market')], ['10', 10], 'a moon a night up to two weeks');
  assert.deepEqual([big('Big party'), moons('Big party')], ['20', 0], 'past them, the number alone');
});

test("a wish sent by keyboard keeps its place on Send, says what came of it where it was there from the start, and names nobody the reader does not know", async () => {
  const calendars = [{ id: 'd_family', name: 'Family', events: 0, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: false }];
  // Ben got it too, but Mia's tablet does not know him: no "Mum and  got your wish".
  const said = [{ count: 2, to: ['u_amy', 'u_ben'] }, { count: 2, to: ['u_amy'], others: 1 }, { count: 1, to: ['u_amy'] }];
  answers((method, path) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }], settings: { kids: true } };
    if (path === '/people') return [{ id: 'u_amy', name: 'Amy', kids_name: 'Mum', colour: 'violet' }, { id: 'u_mia', name: 'Mia', colour: 'amber', child: true }];
    if (path === '/people/u_mia/wishes') return { writable: false };
    if (path === '/lists') return [];
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items: [] };
    if (method === 'POST' && path === '/calendar/wish') return said.shift();
    return {};
  });
  await (await load('/src/state/system.ts')).loadPeople(true);
  const page = await draw(h(kids.KidsView, { all: calendars }));
  await settle(300);
  const status = () => page.all((n) => n.is('kids-said'));
  const send = () => page.all((n) => n.localName === 'button' && n.is('kids-send'))[0];
  const button = (text) => page.all((n) => n.localName === 'button' && n.textContent.includes(text))[0];
  assert.equal(status().length, 1, 'the line is there before anything is sent');
  assert.equal(status()[0].attributes.role, 'status');
  assert.equal(status()[0].textContent, '', 'and empty');
  const line = status()[0];
  assert.equal(send().attributes.disabled, undefined, 'Send is never disabled, so the keyboard stays on it');
  assert.equal(String(send().attributes['aria-disabled']), 'true', 'nothing chosen yet');
  for (const want of ['Your wish is sent: 🦁 Zoo', 'Your wish is sent: 🦁 Zoo', 'Mum got your wish: 🦁 Zoo']) {
    button('Zoo').click();
    await settle();
    assert.equal(String(send().attributes['aria-disabled']), 'false');
    send().click();
    await settle(300);
    assert.equal(status()[0], line, 'the same live line, its words changed');
    assert.equal(line.textContent, want);
    assert.ok(!/\s{2}|^ | and +got/.test(line.textContent), line.textContent);
    assert.equal(send().attributes.disabled, undefined, 'Send keeps its place after sending');
  }
});

test("a birthday says whose it is, Send says to whom where the core names them, the week names the week shown, and a picture's initial is the real name's", async () => {
  const time = await load('/src/calendar/time.ts');
  const calendars = [{ id: 'd_family', name: 'Family', events: 2, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: false }];
  const day = time.today();
  const at = (m) => new Date(time.instant(day, m)).toISOString();
  let cakeFor = ['u_leo'];
  answers((method, path) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }], settings: { kids: true, kids_times: 'clock' } };
    if (path === '/people')
      return [
        { id: 'u_amy', name: 'Amy', kids_name: 'Mum', colour: 'violet' },
        { id: 'u_ben', name: 'Ben', kids_name: 'Dad', colour: 'blue' },
        { id: 'u_leo', name: 'Leo', colour: 'teal' },
        { id: 'u_mia', name: 'Mia', colour: 'amber', child: true },
      ];
    if (path === '/people/u_mia/wishes') return { writable: false };
    if (path === '/lists') return [];
    if (method === 'GET' && path === '/calendar/wish?calendar=d_family') return { count: 2, to: ['u_amy', 'u_ben'] };
    if (path.startsWith('/calendar/items'))
      return {
        from: '',
        to: '',
        more: false,
        items: [
          { kind: 'event', calendar: 'd_family', event: 'b', occurrence: 'b', starts: day, ends: day, all_day: true, detail: 'full', busy: false, title: 'Birthday', icon: '🎂', people: cakeFor, can: [] },
          { kind: 'event', calendar: 'd_family', event: 'w', occurrence: 'w', starts: at(23 * 60), ends: at(23 * 60 + 30), all_day: false, detail: 'busy', busy: true, people: ['u_amy'], can: [] },
        ],
      };
    return {};
  });
  await (await load('/src/state/system.ts')).loadPeople(true);
  let page = await draw(h(kids.KidsView, { all: calendars }));
  await settle(400);
  assert.ok(page.textContent.includes("It's Leo's birthday! 🎂"), page.textContent);
  assert.ok(!page.textContent.includes('Happy birthday'), 'not hers');
  // Send says to whom, with their pictures, before anything is sent.
  const send = page.all((n) => n.localName === 'button' && n.is('kids-send'))[0];
  assert.ok(send.textContent.includes('Send to Mum and Dad'), send.textContent);
  assert.equal(send.all((n) => n.is('avatar')).length, 2);
  // Mum's picture says A (Amy), Mia's M: more than their colours tell them apart.
  const face = page.all((n) => n.is('kids-stone-face'))[0];
  assert.ok(face && face.textContent === 'A', face?.textContent);
  // The week: this, next, then its dates.
  const head = () => page.all((n) => n.attributes?.['data-part'] === 'week')[0].all((n) => n.localName === 'h2')[0].textContent;
  const later = () => page.all((n) => n.localName === 'button' && n.attributes['aria-label'] === 'Later')[0];
  assert.ok(head().includes('This week'), head());
  later().click();
  await settle();
  assert.ok(head().includes('Next week'), head());
  later().click();
  await settle();
  assert.ok(!/This week|Next week/.test(head()) && /\d/.test(head()), head());
  page.remove();
  // Her own birthday.
  cakeFor = ['u_mia'];
  page = await draw(h(kids.KidsView, { all: calendars }));
  await settle(400);
  assert.ok(page.textContent.includes('Happy birthday, Mia! 🎂'), page.textContent);
  page.remove();
});

test("on a wall panel the day is its three parts side by side, each stop of a normal day there whole, with no road drawn", async () => {
  const time = await load('/src/calendar/time.ts');
  const calendars = [{ id: 'd_family', name: 'Family', events: 9, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: false }];
  const day = time.today();
  const at = (m) => new Date(time.instant(day, m)).toISOString();
  const ev = (id, title, from, len = 45) => ({ kind: 'event', calendar: 'd_family', event: id, occurrence: id, starts: at(from), ends: at(from + len), all_day: false, detail: 'full', busy: true, title, can: [] });
  const items = [ev('b', 'Breakfast', 7 * 60), ev('s', 'School', 8 * 60, 240), ev('l', 'Lunch with Oma', 12 * 60 + 15), ev('r', 'Reading with Dad', 14 * 60), ev('w', 'Swimming', 16 * 60), ev('d', 'Dinner', 18 * 60 + 30), ev('t', 'Bedtime', 19 * 60 + 30, 30)];
  answers((method, path) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }], settings: { kids_times: 'clock' } };
    if (path === '/people') return [{ id: 'u_mia', name: 'Mia', colour: 'amber', child: true }];
    if (path === '/lists') return [];
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items };
    return {};
  });
  await (await load('/src/state/system.ts')).loadPeople(true);
  const page = await draw(h(kids.KidsView, { all: calendars, panel: true }));
  await settle(300);
  const parts = page.all((n) => n.is('kids-part'));
  assert.deepEqual(
    parts.map((p) => p.attributes.class.split(' ').find((c) => c.startsWith('is-'))),
    ['is-morning', 'is-afternoon', 'is-evening'],
  );
  const titles = (p) => p.all((n) => n.localName === 'b').map((n) => n.textContent);
  assert.deepEqual(titles(parts[0]), ['Breakfast', 'School']);
  assert.deepEqual(titles(parts[1]), ['Lunch with Oma', 'Reading with Dad', 'Swimming']);
  assert.deepEqual(titles(parts[2]), ['Dinner', 'Bedtime']);
  assert.equal(page.all((n) => n.is('kids-road-line')).length, 0, 'no winding road on a panel');
  assert.equal(page.all((n) => n.is('kids-more')).length, 0, 'nothing waits behind +n more where it all fits');
});

test('"+1 weitere" in German serves the jobs (die Aufgabe) and the sleeps alike: a form with no gender', async () => {
  const { readFileSync } = await import('node:fs');
  const de = JSON.parse(readFileSync(new URL('../src/text/locales/de.json', import.meta.url), 'utf8'));
  assert.deepEqual(de['kids.more'], { one: '+{count} weitere', other: '+{count} weitere' });
});

test('a long word never makes a Kids card wider than the screen, nor its title run off it (kids.css)', async () => {
  const { readFileSync } = await import('node:fs');
  const css = readFileSync(new URL('../src/calendar/kids.css', import.meta.url), 'utf8');
  const rule = (sel) => {
    const at = css.indexOf(`\n${sel} {`);
    assert.ok(at >= 0, `a rule for ${sel}`);
    return css.slice(at, css.indexOf('}', at));
  };
  // A grid item's min-content (a 56-letter German word) would widen its track: every column is minmax(0, 1fr).
  for (const sel of ['.kids-card', '.kids-road', '.kids-stop-text', '.kids-sleep-text', '.kids-now-text']) assert.match(rule(sel), /grid-template-columns: minmax\(0, 1fr\)/, sel);
  for (const sel of ['.kids-stop-text b', '.kids-sleep-text > b', '.kids-next b']) assert.match(rule(sel), /overflow-wrap: anywhere/, sel);
  assert.match(css, /\.kids-now-title \{[^}]*overflow-wrap: anywhere/);
  // Who wishes wraps on a panel, a long name inside its chip.
  assert.ok(!/\.kids-page\.is-panel \.kids-wishers \{[^}]*nowrap/.test(css), 'the wishers row wraps');
  assert.match(rule('.kids-wisher-name'), /text-overflow: ellipsis/);
  // On a phone today's badge stands in the row's last column, never over an icon.
  assert.match(css, /@media \(max-width: 599px\) \{[^@]*\.kids-day-badge, \.kids-day\.is-today \.kids-day-badge \{ position: static; grid-column: 4;/);
  // The panel's fixed columns only where it has the width and the height for them.
  assert.match(css, /@media \(min-width: 1200px\) and \(min-height: 760px\)/);
  assert.match(css, /@media \(min-width: 1024px\) and \(max-height: 759px\), \(min-width: 1024px\) and \(max-width: 1199px\)/);
  // There no card is squeezed away by its neighbours: sleeps and jobs keep room for one item, and a column too full scrolls.
  assert.match(css, /:is\(\.kids-sleeps, \.kids-jobs\) \{ flex: 1 0 146px;/);
  assert.match(css, /\.kids-columns > \.stack \{[^}]*overflow-y: auto/);
});

test('now and next away from home say what to take ("Swimming: 🌧️ take an umbrella"); one at home says nothing more, and one at busy is never asked', async () => {
  // Noon of the home's today, whenever the test runs: something on now and something next.
  const time = await load('/src/calendar/time.ts');
  const s = time.startOf(time.today()) + 12 * 3600_000;
  const realNow = Date.now;
  Date.now = () => s;
  const calendars = [
    { id: 'd_family', name: 'Family', events: 2, soon: 30, source: 'homesm', owner: 'home', colour: 'green', level: 'full', writable: false },
    { id: 'd_amy_work', name: 'Amy work', events: 1, soon: 30, source: 'homesm', owner: 'u_amy', colour: 'violet', level: 'busy', writable: false },
  ];
  const at = (ms) => new Date(ms).toISOString();
  const swim = { kind: 'event', calendar: 'd_family', event: 'k1', occurrence: 'k1', starts: at(s - 600_000), ends: at(s + 3600_000), all_day: false, detail: 'full', busy: true, title: 'Swimming', place: 'Pool', can: [] };
  const piano = { kind: 'event', calendar: 'd_family', event: 'k2', occurrence: 'k2', starts: at(s + 2 * 3600_000), ends: at(s + 3 * 3600_000), all_day: false, detail: 'full', busy: true, title: 'Piano', can: [] };
  const work = { kind: 'event', calendar: 'd_amy_work', event: 'k3', occurrence: 'k3', starts: at(s - 600_000), ends: at(s + 3600_000), all_day: false, detail: 'busy', busy: true, can: [] };
  answers((method, path) => {
    if (path.startsWith('/calendars')) return calendars;
    if (path === '/calendar/view') return { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }], settings: { kids: true } };
    if (path === '/people') return [{ id: 'u_amy', name: 'Amy', colour: 'violet' }];
    if (path === '/lists') return [];
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items: [swim, piano, work] };
    if (path.startsWith('/calendar/forecast')) {
      const e = new URLSearchParams(path.split('?')[1]).get('event');
      if (e === 'k1') return { place: 'zone', starts: swim.starts, ends: swim.ends, condition: 'rain', temperature_min: 14, temperature_max: 15, precipitation: 3 };
      if (e === 'k2') return { place: 'home', starts: piano.starts, ends: piano.ends, condition: 'clear', temperature_min: 14, temperature_max: 15 };
      return refused(404, 'not_found');
    }
    return {};
  });
  requests.length = 0;
  try {
    const page = await draw(h(kids.KidsView, { all: calendars }));
    await settle(300);
    const text = page.textContent;
    assert.ok(text.includes('Swimming: 🌧️ take an umbrella'), text);
    assert.ok(!text.includes('Piano: '), 'an event at home says nothing more');
    const asked = requests.filter((r) => r.path.startsWith('/calendar/forecast')).map((r) => new URLSearchParams(r.path.split('?')[1]).get('event'));
    assert.deepEqual(asked.sort(), ['k1', 'k2']);
    page.remove();
  } finally {
    Date.now = realNow;
  }
});
