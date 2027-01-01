// A demo told in another language (src/demo/words.ts, docs/development/ui.md, "A demo told in another
// language"). First that nothing of it is there in a home that is no demo, in English, and in a language
// the story has no texts in; then what is said in the visitor's language, what never is, and that
// what goes back to the core is English.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { answers, done, load, modulesRead, refused, requests, settle } from './harness.mjs';

after(done);

const storage = () => {
  const m = new Map();
  return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, String(v)), removeItem: (k) => m.delete(k) };
};
globalThis.localStorage = storage();
globalThis.sessionStorage = storage();
globalThis.dispatchEvent ??= () => true;
let reloads = 0;
globalThis.location.reload = () => reloads++;

const SYSTEM = { name: 'Our house', home: 'p_home', version: '1.0', time_zone: 'UTC', setup_needed: false, build: { built: '2027-01-01' }, demo: true, demo_since: '2027-01-01T00:00:00Z', demo_visitors: [{ person: 'u_eva', name: 'Eva' }], units: { temperature: 'celsius' } };
const TEXTS = { version: 'abc123', languages: ['de', 'it'] };
/** German, in short. */
const FILE = {
  format: 1,
  texts: {
    Eva: 'Eva', Mia: 'Mia', 'Our house': 'Unser Haus', Kitchen: 'Küche', 'Kitchen window': 'Küchenfenster', 'Bathroom window': 'Badfenster', 'Front door': 'Haustür',
    Children: 'Kinder', children: 'kinder', Evening: 'Abend', 'Hot air': 'Heißluft', Bins: 'Müll', 'Good morning, everyone!': 'Guten Morgen, alle zusammen!', 'Dinner is ready.': 'Das Essen ist fertig.',
    'good night': 'gute Nacht', 'Left open': 'Offen gelassen', 'Dinosaur museum': 'Dinosauriermuseum', 'Bedtime story': 'Gutenachtgeschichte', 'Family dinner': 'Familienessen', Recycling: 'Wertstoffe',
    "Children's room": 'Kinderzimmer', 'Children’s room': 'Kinderzimmer',
    '{device} is still open.': 'Noch offen: {device}.',
    '{person} is home.': '{person} ist zu Hause.',
    '{person} is home. Turn the alarm off?': '{person} ist zu Hause. Alarm aus?',
    'Open now: {list}. {door}': 'Jetzt offen: {list}. {door}',
    'The front door is locked.': 'Die Haustür ist abgeschlossen.',
    'Good night, {called}. The alarm is on.': 'Der Alarm ist an. Gute Nacht, {called}.',
    'Inside it is {temperature}, outside {temperature2}.': 'Draußen sind {temperature2}, drinnen {temperature}.',
    'It is {time}. Time for the bedtime story.': 'Es ist {time}. Zeit für die Gutenachtgeschichte.',
    'Bins out: {event}': 'Müll rausstellen: {event}',
    '{event}, {days}, covers everyone who lives here.': '{event}, {days}, betrifft alle, die hier wohnen.',
    'Sluice {n}': 'Schieber {n}',
    '{person} wishes: {wish}': '{person} wünscht sich: {wish}',
    'The simulated device reported it.': 'Das simulierte Gerät hat es gemeldet.',
    'For the fridge door: swimming 15:45, football 16:45, dinner 18:30. Mia and Leo come with me, then Leo goes on to football with Mark.': 'Für die Kühlschranktür: Schwimmen 15:45, Fußball 16:45, Abendessen 18:30. Mia und Leo kommen mit mir, dann geht Leo mit Mark weiter zum Fußball.',
  },
  called: { Eva: 'Eva!' },
};

let client;
let system;
let texts;
/** What the core was asked for that is the demo's. */
const askedFor = () => requests.filter((r) => r.path.startsWith('/demo/')).map((r) => r.path);

before(async () => {
  client = await load('/src/api/client.ts');
  system = await load('/src/state/system.ts');
  texts = await load('/src/text/t.ts');
});
beforeEach(() => {
  requests.length = 0;
});

const core = (method, path) => (path.startsWith('/demo/texts/de') ? FILE : path === '/people' ? [{ id: 'u_eva', name: 'Eva', note: 'Kitchen' }] : {});

test('no demo: nothing of it is asked for, and an answer is the very one the core gave', async () => {
  answers(core);
  await texts.setLanguage('de');
  await system.openSystem({ ...SYSTEM, demo: undefined, demo_since: undefined, demo_visitors: undefined });
  assert.equal(system.demo.value, null);
  assert.equal(system.system.value.name, 'Our house');
  const answer = { name: 'Kitchen' };
  assert.equal(system.told(answer), answer);
  assert.equal(texts.tx('option.none', 'Hot air'), 'Hot air');
  assert.deepEqual(askedFor(), []);
});

/** The demo's part of the page as it is right after loading, for each of the tests of the start. */
async function opens(language, demo_texts) {
  system.demo.value = null;
  client.useDoor(undefined);
  await texts.setLanguage(language);
  requests.length = 0;
  await system.openSystem({ ...SYSTEM, demo_texts });
}

for (const [what, language, of] of [
  ['in English', 'en', TEXTS],
  ['in a language the story has no texts in', 'pl', TEXTS],
  ['of a story that comes in English alone', 'de', undefined],
])
  test(`a demo ${what} asks for no texts, loads no words and shows what the core says`, async () => {
    answers(core);
    await opens(language, of);
    assert.ok(modulesRead.has('/src/demo/start.tsx') && !modulesRead.has('/src/demo/words.ts'), String([...modulesRead]));
    assert.deepEqual(askedFor(), []);
    assert.equal(system.system.value.name, 'Our house');
    assert.deepEqual(await client.request('GET', '/people'), [{ id: 'u_eva', name: 'Eva', note: 'Kitchen' }]);
    assert.equal(texts.tx('option.none', 'Hot air'), 'Hot air');
    const answer = { name: 'Kitchen' };
    assert.equal(system.told(answer), answer);
  });

test('texts that cannot be read leave the demo in English', async () => {
  answers((method, path) => (path.startsWith('/demo/') ? refused(503, 'service_unavailable') : core(method, path)));
  await opens('de', TEXTS);
  assert.deepEqual(askedFor(), ['/demo/texts/de?v=abc123']);
  assert.ok(!modulesRead.has('/src/demo/words.ts'));
  assert.equal(system.system.value.name, 'Our house');
});

test('a language the story has: everything of the home comes in it, the first answers too', async () => {
  answers(core);
  await opens('de', TEXTS);
  assert.ok(modulesRead.has('/src/demo/words.ts'));
  assert.deepEqual(askedFor(), ['/demo/texts/de?v=abc123']);
  assert.equal(system.system.value.name, 'Unser Haus');
  assert.deepEqual(await client.request('GET', '/people'), [{ id: 'u_eva', name: 'Eva', note: 'Küche' }]);
  // What was asked for before the page knew it is a demo.
  assert.deepEqual(system.told({ person: { id: 'u_eva', name: 'Eva', kids_name: 'Kitchen' } }), { person: { id: 'u_eva', name: 'Eva', kids_name: 'Küche' } });
  // An option the app has no word of its own for.
  assert.equal(texts.tx('option.none', 'Hot air'), 'Heißluft');
  // A part without a name of its own is called by its id, in the story's words where the app has none for it.
  const { partName } = await load('/src/text/names.ts');
  const device = { id: 'd_1', name: 'Küche', parts: [{ id: 'main', capabilities: [] }, { id: 'sluice_1', capabilities: [] }] };
  assert.equal(partName(device, device.parts[1]), 'Küche · Schieber 1');
});

test('the event connection brings the story in the language too', async () => {
  const { EventConnection } = await load('/src/api/events.ts');
  const { sockets } = await import('./harness.mjs');
  const heard = [];
  const conn = new EventConnection({ open() {}, message: (m) => heard.push(m), state() {}, failed() {} }, () => '');
  conn.start();
  sockets.at(-1).open();
  sockets.at(-1).onmessage({ data: JSON.stringify({ type: 'notification', data: { id: 'n_1', title: 'Left open', message: 'Kitchen window is still open.' } }) });
  conn.stop();
  assert.deepEqual(heard, [{ type: 'notification', data: { id: 'n_1', title: 'Offen gelassen', message: 'Noch offen: Küchenfenster.' } }]);
});

test('another language is read once more, where the story is told in either, and only once the choice is kept', async () => {
  answers(core);
  const change = async (code, remember) => {
    reloads = 0;
    await texts.setLanguage(code, remember);
    await settle(20);
    return reloads;
  };
  await opens('de', TEXTS);
  assert.ok((await change('en', true)) >= 1);
  localStorage.removeItem('homesm.lang');
  assert.equal(await change('it', false), 0);
});

// ------------------------------------------------------------------ the words themselves

const de = async () => (await load('/src/demo/words.ts')).wordsOf('de', FILE);

test('a text whole, with blanks, as a list and sentence by sentence; or not at all', async () => {
  const { say } = await de();
  for (const [en, to] of [
    ['Kitchen', 'Küche'],
    [' good night', ' gute Nacht'],
    ['Kitchen window is still open.', 'Noch offen: Küchenfenster.'],
    // The longer one of two that fit.
    ['Mia is home. Turn the alarm off?', 'Mia ist zu Hause. Alarm aus?'],
    ['Open now: Kitchen window, Bathroom window. The front door is locked.', 'Jetzt offen: Küchenfenster, Badfenster. Die Haustür ist abgeschlossen.'],
    // The form that calls someone, and blanks that stand the other way round.
    ['Good night, Eva. The alarm is on.', 'Der Alarm ist an. Gute Nacht, Eva!.'],
    ['Inside it is 5.8 °C, outside -2 °C.', 'Draußen sind -2 °C, drinnen 5,8 °C.'],
    ['Outside it is 5.8 °C.', 'Outside it is 5.8 °C.'],
    ['Inside it is 21.5\u00a0°C, outside 8\u00a0°C.', 'Draußen sind 8\u00a0°C, drinnen 21,5\u00a0°C.'],
    ['Family dinner, 3–10 August, covers everyone who lives here.', 'Familienessen, 3.–10. August, betrifft alle, die hier wohnen.'],
    ['Family dinner, 28 December 2026 – 3 January 2027, covers everyone who lives here.', 'Familienessen, 28. Dezember 2026 – 3. Januar 2027, betrifft alle, die hier wohnen.'],
    ['Family dinner, 24 December, covers everyone who lives here.', 'Familienessen, 24. Dezember, betrifft alle, die hier wohnen.'],
    ['It is 20:45. Time for the bedtime story.', 'Es ist 20:45. Zeit für die Gutenachtgeschichte.'],
    ['Mia wishes: 🦕 Dinosaur museum', 'Mia wünscht sich: 🦕 Dinosauriermuseum'],
    ['Family dinner, Bedtime story', 'Familienessen, Gutenachtgeschichte'],
    ['Good morning, everyone! Dinner is ready.', 'Guten Morgen, alle zusammen! Das Essen ist fertig.'],
    // Nothing is half translated.
    ['Attic window is still open.', 'Attic window is still open.'],
    ['Kitchen window, Attic window', 'Kitchen window, Attic window'],
    ['Dinner is ready. Bring a chair.', 'Dinner is ready. Bring a chair.'],
    ['kitchen', 'kitchen'],
    ['', ''],
  ])
    assert.equal(say(en).replaceAll('\u2009', ' '), to);
  assert.match(say('@Home good night'), /^@.+ gute Nacht$/);
  const ja = (await load('/src/demo/words.ts')).wordsOf('ja', { format: 1, texts: { '{days}!': '{days}！' } });
  assert.equal(ja.say('1–3 January 2027!'), '2027年1月1日～1月3日！');
  assert.equal(ja.say('30 December 2026 – 3 January 2027!'), '2026年12月30日～2027年1月3日！');
  const th = (await load('/src/demo/words.ts')).wordsOf('th', { format: 1, texts: { '{days}!': '{days}!' } });
  assert.match(th.say('1–3 January 2027!'), /2027!$/);
});

test('by field: never an id, a key, an option, a code or an address', async () => {
  const { into } = await de();
  const came = {
    id: 'Kitchen', kind: 'Kitchen', place: 'p_kitchen', icon: 'Evening', url: '/Kitchen', name: 'Kitchen', tags: ['children', 'x'], options: ['Hot air'],
    limits: { program: { name: 'Kitchen' } }, args: { option: 'Hot air', text: 'Dinner is ready.' }, count: 3, none: null,
  };
  assert.deepEqual(into(came), { ...came, name: 'Küche', tags: ['kinder', 'x'], args: { option: 'Hot air', text: 'Das Essen ist fertig.' } });
  assert.equal(came.name, 'Kitchen', 'what came is left as it was');
  const untouched = { id: 'd_1', name: 'Something of a visitor’s', parts: [{ id: 'main', name: 'x' }] };
  assert.equal(into(untouched), untouched, 'the very same where nothing is to be said');
});

test('a device’s values: titles and texts are said, options are not', async () => {
  const { into } = await de();
  const value = (capability, value, data) => ({ device: 'd_1', part: 'main', capability, value, at: 'x', data });
  assert.deepEqual(
    into([value('calendar', 'today', 'Family dinner, Bedtime story'), value('calendar', 'next_event', 'Recycling'), value('operational_state', 'program', 'Hot air'), value('onoff', 'on', true)]).map((v) => v.data),
    ['Familienessen, Gutenachtgeschichte', 'Wertstoffe', 'Hot air', true],
  );
  assert.equal(into({ evidence: 'The simulated device reported speed 70 %, on.' }).evidence, 'Das simulierte Gerät hat es gemeldet.');
});

test('a message of the home whose pieces come one by one is one text; a line cut off is found by its beginning', async () => {
  const { into } = await de();
  const text = (s) => ({ kind: 'text', text: s, alt: s });
  assert.deepEqual(into({ parts: ['Good night, ', 'Eva', '. The alarm is on.'].map(text) }).parts, [text('Der Alarm ist an. Gute Nacht, Eva!.')]);
  const pieces = ['Kitchen', ' is what?'].map(text);
  assert.deepEqual(into({ parts: pieces }).parts, [text('Küche'), text(' is what?')]);
  const en = Object.keys(FILE.texts).find((k) => k.startsWith('For the fridge'));
  assert.equal(into({ line: en.slice(0, 100) }).line, FILE.texts[en].slice(0, 100));
});

/** A rule as the core has it. */
const RULE = {
  id: 'bins', type: 'rule', name: 'Left open', labels: ['Children', 'Evening'],
  parameters: [{ name: 'Kitchen', title: 'Kitchen' }],
  when: [{ id: 'children', kind: 'event', words: { contains: ['good night'] } }],
  then: [
    { id: 'which', do: 'if', branches: [{ when: { op: 'and', args: [{ op: 'eq', args: [{ trigger: 'id' }, { text: 'children' }] }, { op: 'eq', args: [{ var: 'x' }, { text: 'Children' }] }] }, then: [] }] },
    { id: 'say', do: 'say', text: [{ text: 'Dinner is ready.' }] },
    { id: 'tell', do: 'notify', title: [{ text: 'Left open' }], message: [{ trigger: 'device' }, { text: ' is still open.' }] },
    { id: 'put', do: 'command', args: { text: { op: 'join', args: [{ list: [{ text: 'Bins out: ' }, { trigger: 'event_title' }] }, { text: '' }] } } },
    { id: 'two', do: 'say', text: [{ text: 'Inside it is ' }, { var: 'in' }, { text: ', outside ' }, { var: 'out' }, { text: '.' }] },
    { id: 'room', do: 'say', text: [{ text: 'Children’s room' }] },
  ],
};

test('a rule: its texts keep their blanks, and what it compares and calls things by stays', async () => {
  const { into } = await de();
  const r = into({ document: RULE }).document;
  assert.equal(r.name, 'Offen gelassen');
  assert.deepEqual(r.labels, ['Kinder', 'Abend']);
  assert.deepEqual(r.parameters, [{ name: 'Kitchen', title: 'Küche' }]);
  assert.deepEqual(r.when, RULE.when);
  assert.deepEqual(r.then[0], RULE.then[0]);
  assert.deepEqual(r.then[1].text, [{ text: 'Das Essen ist fertig.' }]);
  assert.deepEqual(r.then[2].message, [{ text: 'Noch offen: ' }, { trigger: 'device' }, { text: '.' }]);
  assert.deepEqual(r.then[3].args.text.args[0].list, [{ text: 'Müll rausstellen: ' }, { trigger: 'event_title' }]);
  assert.deepEqual(r.then[4].text, [{ text: 'Draußen sind ' }, { var: 'out' }, { text: ', drinnen ' }, { var: 'in' }, { text: '.' }]);
});

test('what is opened and sent untouched is the English the core has, to the letter', async () => {
  const { into, back } = await de();
  const shown = into({ document: RULE }).document;
  assert.notDeepEqual(shown, RULE);
  // Two English texts with one translation: the one this rule has.
  assert.equal(shown.then[5].text[0].text, 'Kinderzimmer');
  assert.deepEqual(back({ document: structuredClone(shown) }).document, RULE);
  const recipe = { id: 'open', type: 'recipe', blanks: [{ name: 'room', title: 'Children’s room' }], rule: {} };
  assert.deepEqual(back(structuredClone(into(recipe))), recipe);
  // What a visitor writes is sent as written.
  const own = { document: { ...structuredClone(shown), name: 'Mein eigener Titel' } };
  assert.equal(back(own).document.name, 'Mein eigener Titel');
});

test('through the door: a rule goes to its check in English, and what stays in the tab is English too', async () => {
  let got;
  answers((method, path, body) => {
    if (method === 'POST') got = body;
    return path.startsWith('/automation/rules/') ? { document: RULE } : path === '/people/u_eva/screen' ? { screen: { format: 2 }, own: false } : core(method, path);
  });
  await opens('de', TEXTS);
  system.session.value = { person: { id: 'u_eva', name: 'Eva' }, rights: { home: 'administer' } };
  const { document } = await client.request('GET', '/automation/rules/bins');
  assert.equal(document.name, 'Offen gelassen');
  await client.request('POST', '/automation/check', document);
  assert.deepEqual(got, RULE);
  await client.request('PUT', '/people/u_eva/screen', { format: 2, pages: [{ id: 'a', name: 'Küche' }] });
  assert.match(sessionStorage.getItem('homesm.demo.kept'), /"name":"Kitchen"/);
  assert.equal((await client.request('GET', '/people/u_eva/screen')).screen.pages[0].name, 'Küche');
  // The unit alone of the home's settings, whose name the form shows in German.
  const s = system.system.value;
  assert.equal((await client.request('PATCH', '/system', { name: s.name, time_zone: 'UTC', units: { temperature: 'fahrenheit' } })).units.temperature, 'fahrenheit');
});

test('a page of 300 things is said in a moment', async () => {
  const { into } = await de();
  const names = Object.keys(FILE.texts);
  const things = Array.from({ length: 300 }, (_, i) => ({ id: `d_${i}`, name: names[i % names.length], place: 'p_x', kind: 'light', parts: [{ id: 'main', name: `Something ${i}`, kind: 'light' }], note: `Kitchen window is still open. ${i}` }));
  into(things);
  const at = performance.now();
  for (let i = 0; i < 20; i++) into(things);
  const ms = (performance.now() - at) / 20;
  assert.ok(ms < 5, `${ms} ms`);
});
