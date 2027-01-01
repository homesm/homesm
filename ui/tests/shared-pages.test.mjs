// Pages made by others (docs/contracts/pages.md; docs/development/ui.md,
// "Pages made by others"): what a page of the screen becomes when it is
// shared, and that nothing of the home goes with it; what fits a blank; the
// cards of a page whose blanks are filled; and the two dialogs.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { h, render } from 'preact';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import yaml from 'js-yaml';
import { answers, done, draw, load, openNewest, requests, settle, sockets } from './harness.mjs';

after(done);
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= clearTimeout;
globalThis.dispatchEvent ??= () => true;
document.documentElement.dataset = {};
const went = [];
globalThis.history = { state: null, pushState: (_s, _t, to) => went.push(to), replaceState() {} };

const contract = (path) => readFileSync(new URL(`../../contracts/${path}`, import.meta.url), 'utf8');
const GARDEN = JSON.parse(contract('examples/pages/garden.page.json'));
const EVERY = JSON.parse(contract('share-cases/page-every.page.json'));
/** The catalogue's own capabilities, as the core serves them. */
const capabilities = readdirSync(new URL('../../contracts/capabilities/', import.meta.url)).filter((f) => f.endsWith('.yaml')).map((f) => yaml.load(contract(`capabilities/${f}`)));

const part = (id, kind, caps) => ({ id, kind, capabilities: caps.map((c) => (typeof c === 'string' ? { capability: c } : c)) });
const device = (id, name, kind, caps, place = 'p_hall') => ({ id, module: 'sim', name, kind, place, availability: 'online', parts: [part('main', kind, caps)] });
const DEVICES = [
  device('d_lamp', 'Hall lamp', 'light', ['onoff', 'level']),
  device('d_other', 'Attic lamp', 'light', ['onoff']),
  device('d_plug', 'Kettle', 'plug', ['onoff', 'power_measurement']),
  device('d_room', 'Thermometer', 'climate_sensor', ['temperature_measurement', 'humidity_measurement']),
  device('d_heat', 'Radiator', 'thermostat', ['thermostat', 'temperature_measurement']),
  device('d_music', 'Radio', 'speaker', ['media_playback']),
  device('d_list', 'Shopping', 'list', ['list']),
  device('d_sky', 'Weather', 'weather', ['weather']),
  device('d_cam', 'Door camera', 'camera', [{ capability: 'camera', features: ['snapshot'] }]),
  { ...device('d_bar', 'Power bar', 'plug', []), parts: [part('one', 'plug', ['onoff']), part('two', 'plug', ['onoff'])] },
];

let live, system, screen, shared, made, page, pages, layer;
before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  screen = await load('/src/home/screen.ts');
  shared = await load('/src/home/edit/shared.ts');
  made = await load('/src/home/made.ts');
});
beforeEach(async () => {
  pages = [{ item: 'ann.garden', document: GARDEN }];
  layer = { format: 2 };
  answers((method, path, body) => {
    if (path === '/pages') return pages;
    if (path === '/automation/routines') return [{ document: { id: 'r_water', name: 'Water the garden' }, state: {} }, { document: { id: 'r_night', name: 'Good night' }, state: {} }];
    if (path === '/automation/scenes') return [{ document: { id: 's_film', name: 'Film' }, state: {} }];
    if (path.endsWith('/screen')) return method === 'PUT' ? body : { screen: layer, own: true, layers: [] };
    if (path === '/marketplace/share') return { item: { name: 'x' }, file: { name: 'x.page.json', text: '{}\n', sha256: '', bytes: 3 }, refused: [], marked: [], more: false, open: { address: 'https://github.com/x', carries_text: true } };
    return [];
  });
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer', installation: 'administer' } };
  live.places.value = [{ id: 'p_home', type: 'home', name: 'Home' }, { id: 'p_up', type: 'floor', name: 'Upstairs', parent: 'p_home' }, { id: 'p_hall', type: 'room', name: 'Hall', parent: 'p_home' }, { id: 'p_shed', type: 'room', name: 'Shed', parent: 'p_up' }];
  live.devices.value = DEVICES;
  system.catalogue.value = { version: 1, kinds: [], units: [], capabilities };
  await screen.loadScreen();
  await made.loadSharedPages(true);
  requests.length = went.length = 0;
});
afterEach(async () => {
  if (page) render(null, page);
  page = undefined;
  screen.arranging.value = false;
  await settle(20);
});

/** A page of these cards, as the screen has it. */
const placed = (cards) => cards.map((card, i) => ({ key: `c_${i}`, card: { id: `c_${i}`, ...card }, from: 0 }));
const draft = (cards, about = {}) => shared.draftOf(about, placed(cards), (type, id) => ({ r_water: 'Water', s_film: 'Film' })[id]);
const temperature = { capability: 'temperature_measurement', value: 'temperature' };
const HOME = { routines: [{ id: 'r_water', name: 'Water the garden' }], scenes: [{ id: 's_film', name: 'Film' }], made: [] };

// ---------------------------------------------------------------- what is shared

test('a page that is shared names nothing of the home but by blanks', () => {
  const d = draft(
    [
      { type: 'device', device: 'd_lamp', size: 'wide', hold: { action: 'run', scene: 's_film' }, options: { show: [{ capability: 'level', value: 'level' }] } },
      { type: 'device', device: 'd_bar', part: 'two' },
      { type: 'graph', device: 'd_room', part: 'main', options: { ...temperature, more: [{ device: 'd_heat', part: 'main', ...temperature }] } },
      { type: 'thermostat', device: 'd_heat', part: 'main' },
      { type: 'chores', device: 'd_list' },
      { type: 'room', place: 'p_hall' },
      { type: 'activity', place: 'p_home' },
      { type: 'button', options: { routine: 'r_water' } },
      { type: 'text', options: { text: 'Frost' }, when: { all: [{ sun: 'down' }, { value: { device: 'd_room', part: 'main', ...temperature, below: 2 } }] } },
      { type: 'marketplace', options: { item: 'ann.dial', devices: { value: [{ device: 'd_room', part: 'main' }] }, settings: { top: 3 } } },
    ],
  );
  assert.deepEqual(d.left, []);
  assert.deepEqual(d.blanks.map(({ id, type, kind, was }) => [id, type, kind, was]), [
    ['scene', 'scene', undefined, 'Film'],
    ['light', 'device', 'light', 'Hall lamp'],
    ['plug', 'device', 'plug', d.blanks[2].was],
    ['climate_sensor', 'device', 'climate_sensor', 'Thermometer'],
    ['thermostat', 'device', 'thermostat', 'Radiator'],
    ['list', 'device', 'list', 'Shopping'],
    ['place', 'place', undefined, 'Hall'],
    ['routine', 'routine', undefined, 'Water'],
  ].sort((a, b) => d.blanks.findIndex((x) => x.id === a[0]) - d.blanks.findIndex((x) => x.id === b[0])));
  // A long name is cut between two characters, never within one.
  live.devices.value = [{ ...DEVICES[0], name: `${'x'.repeat(59)}💡💡` }];
  assert.equal(draft([{ type: 'device', device: 'd_lamp' }]).blanks[0].name, `${'x'.repeat(59)}💡`);
  live.devices.value = DEVICES;
  // A part that is one of several says which.
  assert.match(d.blanks.find((b) => b.id === 'plug').was, /^Power bar · /);
  const text = JSON.stringify(d.cards);
  assert.doesNotMatch(text, /"[dprsuc]_|"part"|"id"/);
  assert.deepEqual(d.cards[2], { type: 'graph', device: { blank: 'climate_sensor' }, options: { ...temperature, more: [{ device: { blank: 'thermostat' }, ...temperature }] } });
  // The whole home's activity is the whole home's there too.
  assert.deepEqual(d.cards[6], { type: 'activity' });
  assert.deepEqual(d.cards[8].when, { all: [{ sun: 'down' }, { value: { device: { blank: 'climate_sensor' }, ...temperature, below: 2 } }] });
});

test('what others could not use, or what is the home’s alone, is left out, and said', () => {
  const d = draft(
    [
      { type: 'chat', options: { conversation: 'cv_a' } },
      { type: 'picture', options: { picture: 'pic_a', items: [] } },
      { type: 'marketplace', options: { item: 'my_home.dial' } },
      { type: 'web', options: { url: 'http://example.org/' } },
      { type: 'device', device: 'd_gone' },
      { type: 'button', options: { routine: 'r_gone' } },
      { type: 'radar', when: { any: [{ person: 'u_amy' }, { sun: 'up' }] } },
      { type: 'energy', tap: { action: 'page', page: 'other' } },
      { type: 'agenda', options: { days: 2, calendars: ['d_cal'] } },
    ],
    { when: { person: 'u_amy' }, background: { picture: 'pic_b' } },
  );
  assert.deepEqual(d.cards, [{ type: 'radar' }, { type: 'energy' }, { type: 'agenda', options: { days: 2 } }]);
  assert.deepEqual(d.blanks, []);
  assert.deepEqual(d.left, [...shared.LEFT]);
});

test('a hidden card is not shared, and a device’s card only once', () => {
  const list = placed([{ type: 'radar' }, { type: 'device', device: 'd_lamp' }, { type: 'device', device: 'd_lamp', size: 'wide' }]);
  list[0].hidden = true;
  assert.deepEqual(shared.draftOf({}, list, () => undefined).cards, [{ type: 'device', device: { blank: 'light' } }]);
});

test('a web page is shared when others can open it', () => {
  for (const url of ['https://example.org/', 'https://a.example.org:8443/x?y#z']) assert.ok(shared.openToAll(url), url);
  for (const url of ['http://example.org/', 'https://192.168.1.5/', 'https://[fd00::1]/', 'https://nas/', 'https://nas.local/', 'https://cam.lan/', 'https://router.home.arpa/', 'https://amy:pw@example.org/', 'x']) assert.ok(!shared.openToAll(url), url);
});

// ---------------------------------------------------------------- blanks filled

const choices = (doc, id) => shared.choicesOf(doc, doc.blanks.find((b) => b.id === id), HOME);

test('a blank offers what its cards can show, those of its kind first', () => {
  assert.deepEqual(choices(GARDEN, 'outside').map((c) => [c.label, c.same]), [['Thermometer', true], ['Radiator', false]]);
  const lights = choices(GARDEN, 'lights');
  assert.deepEqual(lights.slice(0, 2).map((c) => c.label), ['Attic lamp', 'Hall lamp']);
  assert.ok(lights.length > 5, 'a device card shows any device');
  assert.deepEqual(choices(GARDEN, 'garden').map((c) => c.label), ['Home', 'Upstairs', 'Hall', 'Shed']);
  assert.deepEqual(choices(GARDEN, 'water').map((c) => c.value), ['r_water']);
  assert.deepEqual(choices(EVERY, 'music').map((c) => c.label), ['Radio']);
  assert.deepEqual(choices(EVERY, 'camera').map((c) => c.label), ['Door camera']);
  // One place for a room card and one of lights: a room with lights.
  assert.deepEqual(choices(EVERY, 'place').map((c) => c.label), ['Hall']);
});

test('the one of its kind is chosen already, or the one that fits at all', () => {
  const c = (value, same) => ({ value, label: value, same });
  assert.equal(shared.onlyOne([c('a', true), c('b', false)]), 'a');
  assert.equal(shared.onlyOne([c('a', false)]), 'a');
  assert.equal(shared.onlyOne([c('a', true), c('b', true)]), undefined);
  assert.equal(shared.onlyOne([c('a', false), c('b', false)]), undefined);
  assert.equal(shared.onlyOne([]), undefined);
});

test('a page whose blanks are filled has this home’s devices; what is left out takes its cards along', () => {
  const all = { lights: 'd_lamp/main', outside: 'd_room/main', water: 'r_water', garden: 'p_hall' };
  const cards = shared.filledCards(GARDEN, all);
  assert.equal(cards.length, GARDEN.cards.length);
  assert.doesNotMatch(JSON.stringify(cards), /blank/);
  assert.deepEqual(cards[1], { type: 'device', size: 'wide', hold: { action: 'open' }, device: 'd_lamp' });
  assert.deepEqual(cards[3], { type: 'graph', device: 'd_room', part: 'main', options: { ...temperature, period: 'P7D' } });
  assert.deepEqual(cards[4].when, { value: { device: 'd_room', part: 'main', ...temperature, below: 2 } });
  // Without a thermometer neither its graph nor the note that waits for frost.
  const rest = shared.filledCards(GARDEN, { ...all, outside: '', water: undefined });
  assert.deepEqual(rest.map((c) => c.type), ['text', 'device', 'radar', 'activity']);
  // A card made by others stays while one of its devices is chosen.
  const two = { ...GARDEN, cards: [{ type: 'marketplace', options: { item: 'ann.dial', devices: { value: [{ blank: 'outside' }], lamp: [{ blank: 'lights' }] } } }] };
  assert.deepEqual(shared.filledCards(two, { lights: 'd_lamp/main' })[0].options.devices, { lamp: [{ device: 'd_lamp', part: 'main' }] });
  assert.deepEqual(shared.filledCards(two, {}), []);
});

test('one device chosen twice has one card, and shows of its values those it has', () => {
  const doc = { ...GARDEN, blanks: ['a', 'b'].map((id) => ({ id, type: 'device', name: id })), cards: ['a', 'b'].map((blank) => ({ type: 'device', device: { blank }, options: { show: [{ capability: 'onoff', value: 'on' }, { capability: 'level', value: 'level' }] } })) };
  assert.deepEqual(shared.filledCards(doc, { a: 'd_other/main', b: 'd_other/main' }), [{ type: 'device', device: 'd_other', options: { show: [{ capability: 'onoff', value: 'on' }] } }]);
  assert.equal(shared.filledCards(doc, { a: 'd_bar/two', b: 'd_bar/one' })[0].part, 'two');
});

test('a card of each type, shared and filled with the same things, is as it was', () => {
  // The lamp of this page measures its power too: a plug here.
  const chosen = { lamp: 'd_plug/main', room: 'd_room/main', heating: 'd_heat/main', music: 'd_music/main', weather: 'd_sky/main', list: 'd_list/main', camera: 'd_cam/main', place: 'p_hall', routine: 'r_water', scene: 's_film' };
  const cards = shared.filledCards(EVERY, chosen);
  assert.equal(cards.length, EVERY.cards.length);
  const again = draft(cards);
  assert.deepEqual(again.left, []);
  const back = Object.fromEntries(again.blanks.map((b) => [b.id, Object.values(chosen).find((v) => shared.choicesOf({ ...EVERY, blanks: again.blanks, cards: again.cards }, b, HOME).some((c) => c.value === v && (c.label === b.was || b.type !== 'device')))]));
  back.scene = 's_film';
  back.routine = 'r_water';
  assert.deepEqual(shared.filledCards({ ...EVERY, blanks: again.blanks, cards: again.cards }, back), cards);
});

// ---------------------------------------------------------------- the dialogs

const button = (text) => page.all((n) => n.localName === 'button' && n.textContent === text)[0];
const field = (label) => {
  const l = page.all((n) => n.localName === 'label' && n.textContent === label)[0];
  return page.all((n) => n.attributes.id === (l.attributes.for ?? l.attributes.htmlFor))[0];
};

test('Add a page made by others: its choices, then the page on one’s own screen, saved at once outside editing', async () => {
  const { UsePage } = await load('/src/home/edit/shared-pages.tsx');
  const added = [];
  page = await draw(h(UsePage, { item: 'ann.garden', onClose() {}, onAdded: (id) => added.push(id) }));
  await settle();
  assert.match(page.textContent, /Add “Garden”/);
  // The one thermometer is chosen already; two lamps ask.
  assert.equal(field('A thermometer outside').attributes.value, 'd_room/main');
  assert.equal(field('The garden\'s lights').attributes.value, '');
  const select = field('The garden\'s lights');
  select.value = 'd_lamp/main';
  select.fire('change');
  await settle();
  page.all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.deepEqual(added, ['garden']);
  const put = requests.find((r) => r.method === 'PUT');
  assert.equal(put.path, '/people/u_amy/screen');
  assert.deepEqual([put.body.pages[0].name, put.body.pages[0].icon], ['Garden', 'droplet']);
  assert.ok(put.body.pages[0].add.some((c) => c.device === 'd_lamp'));
  assert.doesNotMatch(JSON.stringify(put.body), /blank/);
});

test('opened where nothing of the home is shown, as in the marketplace, it asks for the home’s things before it offers any', async () => {
  const there = live.places.value;
  live.places.value = undefined;
  live.startEvents();
  const { UsePage } = await load('/src/home/edit/shared-pages.tsx');
  page = await draw(h(UsePage, { item: 'ann.garden', onClose() {}, onAdded() {} }));
  await settle();
  assert.match(page.textContent, /Loading/);
  openNewest();
  await settle();
  const asked = sockets.at(-1).got.filter((m) => m.op === 'sub').flatMap((m) => m.topics);
  assert.ok(asked.includes('places') && asked.includes('devices'), asked.join());
  live.places.value = there;
  await settle();
  assert.ok(field('The garden').all((n) => n.localName === 'option').some((o) => o.textContent === 'Shed'));
  live.stopEvents();
});

test('Share a page: the names others read are the author’s to change, in Latin letters, and the core checks the result', async () => {
  layer = { format: 2, pages: [{ id: 'mine', name: 'My garden', icon: 'sun', add: [{ id: 'c_a', type: 'device', device: 'd_lamp' }, { id: 'c_b', type: 'chat', options: { conversation: 'cv_a' } }] }] };
  await screen.loadScreen();
  const { SharePage } = await load('/src/home/edit/shared-pages.tsx');
  page = await draw(h(SharePage, { page: 'mine', onClose() {} }));
  await settle();
  assert.match(page.textContent, /Chat cards: they show your home’s conversations/);
  const type = async (label, text) => {
    const f = field(label);
    f.value = text;
    f.fire('input');
    await settle();
  };
  const go = async () => {
    page.all((n) => n.localName === 'form')[0].fire('submit');
    await settle();
    return requests.find((r) => r.path === '/marketplace/share');
  };
  await type('Hall lamp', 'Лампа');
  assert.match(page.textContent, /Use Latin letters/);
  assert.equal(await go(), undefined, 'nothing is sent while a name cannot be read by everyone');
  await type('Hall lamp', 'A garden light');
  await type('What it is for, in a sentence', 'Lights for the evening.');
  const sent = await go();
  assert.equal(sent.body.kind, 'page');
  assert.deepEqual(JSON.parse(sent.body.document), {
    format: 1,
    type: 'page',
    id: 'my_garden',
    name: 'My garden',
    summary: 'Lights for the evening.',
    icon: 'sun',
    blanks: [{ id: 'light', type: 'device', name: 'A garden light', kind: 'light' }],
    cards: [{ type: 'device', device: { blank: 'light' } }],
  });
});

test('while editing, the pages made by others are offered where there are some, and to an administrator always', async () => {
  const { NewPageChip } = await load('/src/home/edit/Edit.tsx');
  const offered = async () => {
    if (page) render(null, page);
    page = await draw(h(NewPageChip, {}));
    await settle();
    return !!button('Pages made by others…');
  };
  assert.ok(await offered());
  pages = [];
  await made.loadSharedPages(true);
  assert.ok(await offered());
  system.session.value = { person: { id: 'u_kid', name: 'Kid' }, rights: { home: 'view' } };
  assert.ok(!(await offered()));
});
