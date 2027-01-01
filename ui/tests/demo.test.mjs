// A demo's own part of the page (src/demo/, docs/development/ui.md, "A demo"): merely looking sends
// nothing and is refused nothing; what a visitor arranges works and stays in the tab; a refused command
// is said at its control, everything else at once and without a request; the tour finds its stops by what
// two demos have in common and leaves out what is not there; and whom a visitor looks as is a cookie.
import assert from 'node:assert/strict';
import { h, render } from 'preact';
import { after, before, beforeEach, test } from 'node:test';
import { answers, done, draw, load, module_, refused, requests, settle } from './harness.mjs';

after(done);

/** The browser's storages, kept as a browser keeps them. */
const storage = () => {
  const m = new Map();
  return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, String(v)), removeItem: (k) => m.delete(k) };
};
globalThis.localStorage = storage();
globalThis.sessionStorage = storage();
globalThis.dispatchEvent ??= () => true;
let went;
globalThis.location.assign = (to) => (went = to);

/** A touch of the page, outside the tour. */
const heard = new Set();
globalThis.addEventListener = (type, f) => type === 'pointerdown' && heard.add(f);
globalThis.removeEventListener = (_type, f) => heard.delete(f);
const touchPage = () => [...heard].forEach((f) => f({ target: { closest: () => null } }));

const SYSTEM = { name: 'Lakeside house', home: 'p_home', version: '1.0', time_zone: 'UTC', setup_needed: false, build: { commit: 'abcdef1', built: '2026-01-01' }, units: { temperature: 'celsius' }, demo: true, energy_on: true, chat: true };
const VISITORS = [
  { person: 'u_eva', name: 'Eva' },
  { person: 'u_mia', name: 'Mia' },
  { person: 'u_vera', name: 'Vera' },
  { person: 'u_tom', name: 'Tom' },
];
const EVA = { person: { id: 'u_eva', name: 'Eva' }, rights: { home: 'administer' }, homes: 4, chat: true };
const MENU = { hidden: [], order: [], screens: {}, left_out: [], not_shown: { menu: [], settings: [], home_screen: [] } };

let client;
let system;
let commands;
let live;
let menu;
let toasts;
let demo;
let door;
let seen;
/** What was asked of the core that is no read. */
const sent = () => requests.filter((r) => r.method !== 'GET').map((r) => `${r.method} ${r.path}`);
/** The banner's words now. */
let banner;

before(async () => {
  client = await load('/src/api/client.ts');
  system = await load('/src/state/system.ts');
  commands = await load('/src/state/commands.ts');
  live = await load('/src/state/live.ts');
  menu = await load('/src/state/menu.ts');
  toasts = await load('/src/state/toasts.ts');
});

test('a home that is no demo asks the core everything, and reads nothing of the demo', async () => {
  answers(() => ({}));
  await system.openSystem({ ...SYSTEM, demo: undefined });
  assert.equal(system.demo.value, null);
  await client.request('PUT', '/calendar/view', { view: 'week' });
  assert.deepEqual(sent(), ['PUT /calendar/view']);
});

test('a demo reads its own part before its home is shown', async () => {
  answers(() => ({}));
  await system.openSystem({ ...SYSTEM, demo_visitors: VISITORS });
  demo = system.demo.value;
  assert.ok(demo);
  door = await load('/src/demo/door.ts');
  seen = await load('/src/demo/seen.ts');
  system.session.value = EVA;
  banner = await draw(h(demo.Banner, {}));
  assert.match(banner.textContent, /Demo: a simulated home\. Nothing you change is kept\. Version 1\.0 \(abcdef1\)\./);
  seen.setTour({ view: 'closed' });
});

beforeEach(() => {
  requests.length = 0;
  answers(() => ({}));
  toasts.toasts.value = [];
});

test('what the page sends by itself is not sent, and refused by nobody', async () => {
  await client.request('POST', '/calendar/watch', { open: true });
  await client.request('PUT', '/people/u_eva/location', { latitude: 46, longitude: 14 });
  await client.request('POST', '/chat/conversations/cv_family/read', { seq: 42, epoch: 'e' });
  assert.deepEqual(sent(), []);
  assert.match(banner.textContent, /Nothing you change is kept/);
});

test('a conversation read in this tab has nothing unread, and the menu counts it no more', () => {
  const family = { id: 'cv_family', kind: 'home', unread: 3, mentions: 1 };
  assert.deepEqual(demo.readHere(family), { ...family, unread: 0, mentions: 0 });
  const other = { id: 'cv_other', kind: 'group', unread: 2, mentions: 0 };
  assert.equal(demo.readHere(other), other);
  assert.deepEqual(demo.leftToRead({ unread: 2, mentions: 1 }), { unread: 1, mentions: 1 });
  assert.deepEqual(demo.leftToRead({ unread: 1, mentions: 1 }), { unread: 0, mentions: 0 });
  assert.equal(demo.leftToRead(undefined), undefined);
});

test('a visitor’s own arrangements work and stay in the tab', async () => {
  // The calendar's view: what was put is read again.
  await client.request('PUT', '/calendar/view', { view: 'kids', settings: { kids: true } });
  assert.deepEqual(await client.request('GET', '/calendar/view'), { view: 'kids', settings: { kids: true } });
  // The menu: hidden at once, and still when the core says the menu again.
  await menu.loadMenu(Promise.resolve(MENU));
  await menu.setOwnMenu({ hidden: ['plan'] });
  assert.deepEqual(menu.menu.value.hidden, ['plan']);
  await menu.loadMenu(Promise.resolve(MENU));
  assert.deepEqual(menu.menu.value.hidden, ['plan']);
  // Their own home screen, over the layers the core has.
  answers((_m, path) => (path === '/people/u_eva/screen' ? { screen: { format: 2 }, own: false, layers: ['the home’s'] } : {}));
  await client.request('PUT', '/people/u_eva/screen', { format: 2, favourites: ['d_lamp'] });
  assert.deepEqual(await client.request('GET', '/people/u_eva/screen'), { screen: { format: 2, favourites: ['d_lamp'] }, own: true, layers: ['the home’s'] });
  // The unit of temperatures alone of the home's settings.
  const { units, ...rest } = SYSTEM;
  const s = await client.request('PATCH', '/system', { name: rest.name, time_zone: rest.time_zone, units: { temperature: 'fahrenheit' } });
  assert.equal(s.units.temperature, 'fahrenheit');
  system.setSystem({ ...SYSTEM, demo_visitors: VISITORS });
  assert.equal(system.system.value.units.temperature, 'fahrenheit');
  assert.deepEqual(sent(), []);
  assert.match(banner.textContent, /Nothing you change is kept/);
  assert.equal(units.temperature, 'celsius');
});

/** The family's demo, as far as the tour looks at it. */
const FAMILY = {
  '/places': [
    { id: 'p_home', name: 'Lakeside house', type: 'home' },
    { id: 'p_ground', name: 'Ground floor', type: 'floor' },
    { id: 'p_living', name: 'Living room', type: 'room' },
  ],
  '/devices': [
    { id: 'd_a', name: 'Ceiling lamp', module: 'sim', module_device: 'living_ceiling', place: 'p_living', network: 'net_z', parts: [{ id: 'main', kind: 'light', capabilities: [{ capability: 'onoff' }, { capability: 'power' }] }] },
  ],
  '/modules': [{ id: 'sim', name: 'Simulated', enabled: true, state: 'running', networks: [{ id: 'net_z', map: true }] }],
  '/places/p_ground/plan': { rooms: [], items: [{ device: 'd_a', x: 1, y: 1 }] },
  '/calendars': [{ id: 'holidays:SI' }, { id: 'cal_family' }],
  '/lists': [
    { id: 'l_shop', kind: 'shopping' },
    { id: 'l_chores', kind: 'chores', stars: { u_mia: 4 } },
  ],
  '/chat/conversations': [
    { id: 'cv_dm', kind: 'direct' },
    { id: 'cv_family', kind: 'home' },
  ],
  '/automation/rules': [
    { document: { id: 'aaa' }, state: {} },
    { document: { id: 'good_morning' }, state: { last_run: '2026-12-30T07:00:00Z' } },
    { document: { id: 'hall_light_on' }, state: { last_run: '2026-12-30T07:00:00Z' } },
  ],
  '/hunches': { on: true, hunches: [{ id: 'h_1' }] },
  '/homes': { limit: 20, homes: [{ id: 'p_home', name: 'Lakeside house', local: true, here: true }, { id: 'p_flat', home: 'p_flat', name: 'Grandma’s flat', local: true }] },
  '/panels': [{ id: 'pn_hall', name: 'Hall' }],
  '/people': [{ id: 'u_eva', name: 'Eva', colour: 'teal' }],
  '/changes?limit=1': { entries: [{ id: 'c_1' }] },
};

test('the tour finds its stops by what the story fixes, and walks through them', async () => {
  answers((_m, path) => FAMILY[path] ?? {});
  live.devices.value = null;
  live.modules.value = undefined;
  const { findStops } = await load('/src/demo/stops.ts');
  const found = await findStops();
  assert.equal(found.plan.path, '/plan?floor=p_ground');
  assert.equal(found.light.path, '/room/p_living');
  assert.equal(found.lists.path, '/lists/l_chores');
  assert.equal(found.chat.path, '/chat/cv_family');
  assert.equal(found.rule.path, '/automation/rules/good_morning#flow');
  assert.equal(found.why.path, '/automation/rules/hall_light_on/runs');
  assert.equal(found.homes.count, 2);
  assert.deepEqual(found.grandma.home, { id: 'p_flat', name: 'Grandma’s flat' });
  assert.deepEqual(found.panel.panel, { id: 'pn_hall' });
  assert.equal(found.networks.path, '/plan?floor=p_ground&net=net_z');
  assert.deepEqual(sent(), []);
  // Read once for the tab.
  requests.length = 0;
  await findStops();
  assert.equal(requests.length, 0);

  const { Tour } = await load('/src/demo/Tour.tsx');
  seen.setTour({ view: 'stops', seen: [], at: undefined });
  const at = await draw(h(Tour, {}));
  const stops = () => at.all((n) => n.is('tour-stop'));
  assert.equal(stops().length, 17);
  assert.match(at.textContent, /0 of 17 seen/);
  assert.match(at.textContent, /First: The home screen/);
  stops()[0].click();
  await settle();
  // Where the panel would cover the page, a small card stands in its place.
  assert.deepEqual([seen.tour.value.view, seen.tour.value.at, seen.tour.value.seen], ['stop', 'home', ['u_eva/home']]);
  assert.match(at.textContent, /1 of 17/);
  assert.match(at.textContent, /Every room at a glance/);
  at.all((n) => n.localName === 'button' && n.textContent === 'Next')[0].click();
  await settle();
  assert.equal(seen.tour.value.at, 'plan');
  // What was seen is remembered by this browser.
  assert.deepEqual(JSON.parse(localStorage.getItem('homesm.demo.tour')).seen, ['u_eva/home', 'u_eva/plan']);
  // The list shows on request, and gives way to the page as soon as that is used.
  at.all((n) => n['aria-label'] === 'All stops' || n.getAttribute?.('aria-label') === 'All stops')[0].click();
  await settle();
  assert.equal(stops().length, 17);
  touchPage();
  await settle();
  assert.deepEqual([seen.tour.value.view, seen.tour.value.at], ['stop', 'plan']);
  // Whose photos these are stands at the panel's foot.
  seen.setTour({ view: 'stops' });
  await settle();
  assert.match(at.textContent, /The people and their photos are invented; the pictures were made with AI\.$/);
});

test('the wall panel shows also when its stop follows another home, once', async () => {
  const { panel } = await load('/src/state/panel.ts');
  const { Tour } = await load('/src/demo/Tour.tsx');
  seen.setTour({ view: 'closed', seen: [] });
  // The page has loaded again in the panel's home, which the stop left behind for it.
  sessionStorage.setItem('homesm.demo.panel', JSON.stringify({ page: '', id: 'pn_hall' }));
  const at = await draw(h(Tour, {}));
  assert.deepEqual(panel.value, { page: '', id: 'pn_hall' });
  panel.value = null;
  at.remove?.();
  await draw(h(Tour, {}));
  assert.equal(panel.value, null);
});

test('the greeting shows once, on the first page, and a small card stands above what stays in its place', async () => {
  const { Tour } = await load('/src/demo/Tour.tsx');
  seen.setTour({ view: 'hello', seen: [], at: undefined });
  const at = await draw(h(Tour, {}));
  assert.equal(at.all((n) => n.is('tour-small')).length, 1);
  // It stays while this page is looked at; the next page load starts without it.
  assert.equal(seen.tour.value.view, 'hello');
  assert.equal(JSON.parse(localStorage.getItem('homesm.demo.tour')).view, 'closed');
  seen.setTour({ view: 'closed' });

  const { lift } = await load('/src/demo/clear.ts');
  const card = { left: 1064, right: 1424, top: 880, bottom: 985 };
  const box = (left, top, width, height) => ({ left, right: left + width, top, bottom: top + height });
  assert.equal(lift(card, []), 0);
  // A field beside the card and one above it are in nobody's way; Send under it is.
  assert.equal(lift(card, [box(300, 930, 700, 40), box(1100, 800, 40, 40)]), 0);
  assert.equal(lift(card, [box(1380, 930, 40, 40)]), 63);
  // Moved above Send it would lie over the bar above, so it stands above both.
  assert.equal(lift(card, [box(1380, 930, 40, 40), box(1100, 840, 300, 30)]), 153);
});

test('a person is shown only the stops they can open, their own first', async () => {
  const { inTurn, look } = await load('/src/demo/stops.ts');
  answers((_m, path) => FAMILY[path] ?? {});
  menu.menu.value = { ...MENU, not_shown: { menu: ['energy', 'automation'], settings: ['assistants'], home_screen: [] } };
  system.session.value = { ...EVA, person: { id: 'u_mia', name: 'Mia' } };
  const turn = inTurn(await look()).map(({ id }) => id);
  assert.equal(turn[0], 'kids');
  for (const id of ['energy', 'rule', 'why', 'hunches', 'assistant']) assert.ok(!turn.includes(id), id);
  assert.ok(turn.includes('plan') && turn.includes('lists'));
  // Who may set nothing up is shown nothing of it.
  system.session.value = { ...EVA, person: { id: 'u_mia', name: 'Mia' }, rights: { home: 'control' } };
  const less = inTurn(await look()).map(({ id }) => id);
  for (const id of ['panel', 'undo']) assert.ok(!less.includes(id), id);
  system.session.value = EVA;
  menu.menu.value = MENU;
});

test('“See it as” names whom one is, and choosing another writes the cookie and starts at home', async () => {
  answers((_m, path) => (path === '/people' ? [{ id: 'u_mia', name: 'Mia', colour: 'pink' }] : {}));
  const { Tour } = await load('/src/demo/Tour.tsx');
  seen.setTour({ view: 'stops' });
  const at = await draw(h(Tour, {}));
  assert.match(at.textContent, /You see the home as Eva\. It is her home/);
  assert.match(at.textContent, /MiaA child’s view/);
  assert.match(at.textContent, /VeraHer own flat, and a few rooms here/);
  // It stands above the stops.
  assert.ok(at.textContent.indexOf('See it as') < at.textContent.indexOf('The home screen'));
  assert.doesNotMatch(at.textContent, /Back to Eva/);
  await client.request('PUT', '/calendar/view', { view: 'month' });
  at.all((n) => n.is('tour-person'))[1].click();
  assert.equal(document.cookie, 'homesm_demo_as=u_mia; path=/; SameSite=Lax');
  assert.equal(went, '/');
  // The next page says what is different, where the panel would cover the page.
  assert.deepEqual([seen.tour.value.view, seen.tour.value.at], ['as', undefined]);
  // What Eva arranged is not Mia's.
  answers(() => ({ view: 'week' }));
  assert.deepEqual(await client.request('GET', '/calendar/view'), { view: 'week' });
  // As Mia, the panel and the banner say so and lead back.
  system.session.value = { ...EVA, person: { id: 'u_mia', name: 'Mia' }, rights: { home: 'see' } };
  await settle();
  assert.match(at.textContent, /You see the home as Mia\.She switches lamps/);
  assert.match(at.textContent, /First: The children’s view/);
  assert.match(banner.textContent, /you see it as Mia/);
  at.all((n) => n.localName === 'button' && /Back to Eva/.test(n.textContent))[0].click();
  assert.equal(document.cookie, 'homesm_demo_as=u_eva; path=/; SameSite=Lax');
  system.session.value = EVA;
});

test('the banner changes between the home’s owner and a child, from every page and both ways', async () => {
  const views = () => banner.all((n) => n.getAttribute('role') === 'radio');
  const marked = () => views().map((n) => [n.textContent, n.getAttribute('aria-checked')]);
  assert.equal(banner.all((n) => n.getAttribute('role') === 'radiogroup')[0].getAttribute('aria-label'), 'See it as');
  assert.deepEqual(marked(), [['Eva', 'true'], ['Kids', 'false']]);
  seen.setTour({ view: 'closed', at: undefined });
  document.cookie = '';
  went = undefined;
  // Whom one looks as already is not chosen again.
  views()[0].click();
  assert.deepEqual([document.cookie, went], ['', undefined]);
  views()[1].click();
  assert.equal(document.cookie, 'homesm_demo_as=u_mia; path=/; SameSite=Lax');
  // The page made for children, with no card over it.
  assert.equal(went, '/calendar?view=kids');
  assert.equal(seen.tour.value.view, 'closed');
  // The child may set up nothing, and is led back from the same place, also while the banner refuses something.
  system.session.value = { ...EVA, person: { id: 'u_mia', name: 'Mia' }, rights: { home: 'none' } };
  await assert.rejects(client.request('PATCH', '/devices/d_lamp', { name: 'Mine' }));
  await settle();
  assert.match(banner.textContent, /turned off in the demo/);
  assert.deepEqual(marked(), [['Eva', 'false'], ['Kids', 'true']]);
  views()[0].click();
  assert.equal(document.cookie, 'homesm_demo_as=u_eva; path=/; SameSite=Lax');
  assert.equal(went, '/');
  assert.equal(seen.tour.value.view, 'closed');
  // As someone else neither is marked; a home without the child has no switch.
  system.session.value = { ...EVA, person: { id: 'u_vera', name: 'Vera' } };
  await settle();
  assert.deepEqual(marked(), [['Eva', 'false'], ['Kids', 'false']]);
  system.setSystem({ ...SYSTEM, demo_visitors: VISITORS.filter((v) => v.name !== 'Mia') });
  await settle();
  assert.equal(views().length, 0);
  system.setSystem({ ...SYSTEM, demo_visitors: VISITORS });
  system.session.value = EVA;
});

test('a visitor is not asked whether they are home; their chip says the same and stays', async () => {
  const { PeopleBadge } = await load('/src/home/People.tsx');
  const { household } = await load('/src/state/presence.ts');
  household.value = { occupancy: 'nobody_home', residents_home: 0, people: [{ id: 'u_eva', name: 'Eva', role: 'resident', presence: { state: 'away' } }] };
  system.session.value = { ...EVA, home_network: true };
  const at = await draw(h(PeopleBadge, {}));
  assert.match(at.textContent, /I’m away/);
  assert.equal(at.all((n) => n.is('ask-home')).length, 0);
  // At a home of one's own the same is asked.
  system.setSystem({ ...SYSTEM, demo: undefined });
  await settle();
  assert.equal(at.all((n) => n.is('ask-home')).length, 1);
  system.setSystem(SYSTEM);
  system.session.value = EVA;
});

test('the pages a demo has nothing to show on say what they are for, and ask for nothing', async () => {
  const { InYourHome } = await load('/src/demo/InYourHome.tsx');
  for (const page of ['marketplace', 'updates', 'backup', 'connection', 'remote_link', 'phones']) {
    const at = await draw(h(InYourHome, { page }));
    assert.equal(at.all((n) => n.localName === 'li').length, 3, page);
    assert.match(at.textContent, /Not part of the demo\./);
    assert.doesNotMatch(at.textContent, /demo\.[a-z_]|settings\.[a-z_]/, page);
  }
  assert.equal(requests.length, 0);
});

/** The Marketplace as a demo's core answers it, with the list its story brought: no source, nothing of apps from elsewhere. */
const MARKET = {
  state: 'ready', issued: '2026-12-28T09:00:00.000Z', read: '2026-12-31T00:29:44.126Z',
  items: [
    { id: 'homesm.motion_light', kind: 'recipe', name: 'Light on with motion', label: 'official', licence: 'Apache-2.0', versions: [{ version: '1.0.1', homesm: '>=0.1.0', size: 5120, fits: true }], installable: true, asks: [], summary: 'Turns lights on.', offered: '1.0.1' },
    { id: 'demo-lake-cabin.pellet_stove', kind: 'device_descriptions', name: 'Pellet stove over Modbus', label: 'community', author: { name: 'demo-lake-cabin', url: 'https://github.com/demo-lake-cabin' }, licence: 'MIT', versions: [{ version: '0.2.0', homesm: '>=0.1.0', size: 5120, fits: true }], installable: true, asks: [], offered: '0.2.0' },
    { id: 'homesm.linen', kind: 'look', name: 'Linen', label: 'official', licence: 'Apache-2.0', versions: [], installable: false, not_installable: 'kind', asks: [] },
  ],
};

test('the Marketplace shows the list the story brought, and refuses what is asked of it like every other change', async () => {
  let market = MARKET;
  answers((_m, path) => (path === '/marketplace' ? market : {}));
  const { SettingsPage } = await load('/src/pages/Settings.tsx');
  const { MarketItemPage } = await load('/src/pages/settings/Marketplace.tsx');
  const REFUSED = 'This is a demo, so this is turned off.';
  const button = (at, name) => at.all((n) => n.localName === 'button' && n.textContent === name)[0];
  const at = await draw(h(SettingsPage, { params: { section: 'marketplace' } }));
  assert.deepEqual(at.all((n) => n.is('market-row')).map((n) => n.attributes.href), ['/settings/marketplace/homesm/motion_light', '/settings/marketplace/demo-lake-cabin/pellet_stove']);
  assert.equal(at.all((n) => n.is('in-home')).length, 0);
  // What opens a form elsewhere is not there; an app from its link is, and its address is not looked up.
  assert.doesNotMatch(at.textContent, /Share your app|Check for a new version/);
  button(at, 'Add from link').click();
  await settle();
  at.all((n) => n.localName === 'input' && n.attributes.placeholder)[0].fire('input', { target: { value: 'https://github.com/octo-cat/desk-plug' } });
  await settle();
  at.all((n) => n.localName === 'dialog')[0].all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.equal(at.all((n) => n.is('field-error'))[0].textContent, REFUSED);
  render(null, at);
  // An item: its question says that it is turned off, and nothing can be installed.
  const item = await draw(h(MarketItemPage, { params: { publisher: 'homesm', name: 'motion_light' } }));
  button(item, 'Install').click();
  await settle();
  const [question] = item.all((n) => n.localName === 'dialog');
  assert.equal(question.all((n) => n.is('field-error'))[0].textContent, REFUSED);
  assert.ok(button(question, 'Install').disabled || button(question, 'Install').getAttribute('disabled') !== null);
  render(null, item);
  // The author is invented: no address of theirs to open.
  const other = await draw(h(MarketItemPage, { params: { publisher: 'demo-lake-cabin', name: 'pellet_stove' } }));
  assert.match(other.textContent, /Community · by demo-lake-cabin/);
  assert.equal(other.all((n) => n.localName === 'a' && /github/.test(n.attributes.href)).length, 0);
  render(null, other);
  assert.deepEqual(sent(), []);
  await settle();
  assert.match(banner.textContent, /turned off in the demo/);
  // A demo without a list says what the page is for.
  market = { state: 'demo', items: [] };
  const none = await draw(h(SettingsPage, { params: { section: 'marketplace' } }));
  assert.equal(none.all((n) => n.is('in-home')).length, 1);
  assert.match(none.textContent, /Not part of the demo\./);
  assert.equal(button(none, 'Add from link'), undefined);
  render(null, none);
});

test('a demo’s modules: the one that runs as a row, the others as what a home of one’s own has', async () => {
  const { ModulesList } = await load('/src/pages/Modules.tsx');
  live.modules.value = [
    module_({ id: 'sim', name: 'Simulated devices' }),
    module_({ id: 'zigbee', name: 'Zigbee', enabled: false, state: 'stopped', available: false, brands: ['IKEA', 'Aqara'] }),
  ];
  const at = await draw(h(ModulesList, {}));
  assert.equal(at.all((n) => n.is('module-row')).length, 1);
  assert.match(at.textContent, /In your own home/);
  const [card] = at.all((n) => n.is('module-card'));
  assert.match(card.textContent, /ZigbeeIKEA, Aqara/);
  assert.equal(card.all((n) => n.localName === 'button').length, 0);
});

test('any other change is refused at once, sends nothing, and the banner says so', async () => {
  for (const [method, path, body] of [
    ['PATCH', '/devices/d_lamp', { name: 'Mine' }],
    ['PATCH', '/system', { name: 'Mine', time_zone: 'UTC', units: { temperature: 'celsius' } }],
    ['PUT', '/people/u_mia/screen', { format: 2 }],
    ['POST', '/chat/conversations/cv_family/messages', { parts: [] }],
    ['POST', '/devices/d_voice/say', { text: 'Hello' }],
    ['DELETE', '/places/p_x', undefined],
  ])
    await assert.rejects(client.request(method, path, body), (e) => e.status === 403 && e.code === 'not_in_demo', path);
  // A file too, which is sent without `request`.
  const { moving } = await load('/src/api/moving.ts');
  await assert.rejects(moving.sendPackage(new Blob(['{}'])), (e) => e.code === 'not_in_demo');
  assert.deepEqual(sent(), []);
  await settle();
  assert.match(banner.textContent, /This is turned off in the demo\. In your own home it works\. Get HomeSM/);
});

test('what a page would say of a refusal at the foot the banner says alone; in a dialog, which covers the banner, it stays there', async () => {
  const { openDialogs } = await load('/src/kit/dialog.tsx');
  const { t } = await load('/src/text/t.ts');
  const said = { tone: 'warn', text: t('error.not_in_demo') };
  toasts.toast(said);
  toasts.toast({ text: 'Saved' });
  assert.deepEqual(toasts.toasts.value.map((x) => x.text), ['Saved']);
  toasts.toasts.value = [];
  openDialogs.value = [{}];
  toasts.toast(said);
  assert.equal(toasts.toasts.value.length, 1);
  openDialogs.value = [];
  assert.deepEqual(toasts.toasts.value, []);
});

test('a refused command puts the value back and says so at the control; an allowed one goes its usual way', async () => {
  const lamp = { id: 'd_lamp', name: 'Ceiling lamp' };
  const onoff = [{ part: 'main', capability: 'onoff', value: 'on', data: true }];
  answers((method) => (method === 'POST' ? refused(403, 'not_in_demo') : {}));
  await commands.command(lamp, 'main', 'onoff', 'turn_on', undefined, onoff);
  assert.deepEqual(sent(), ['POST /devices/d_lamp/command']);
  assert.equal(commands.shown('d_lamp', 'main', 'onoff', 'on').data, undefined);
  assert.equal(commands.partOutcome('d_lamp', 'main').state, 'demo');
  assert.equal(commands.outcomeText('demo'), 'Turned off in the demo');
  assert.deepEqual(toasts.toasts.value, []);
  answers((method) => (method === 'POST' ? { id: 'op_1', state: 'confirmed', started: new Date().toISOString() } : {}));
  await commands.command(lamp, 'main', 'onoff', 'turn_on', undefined, onoff);
  assert.equal(commands.shown('d_lamp', 'main', 'onoff', 'on').data, true);
  assert.equal(commands.partOutcome('d_lamp', 'main').state, 'confirmed');
});

test('the chat’s field says that a demo keeps no messages; nothing is sent, waits or stays', async () => {
  const { Writer } = await load('/src/chat/Writer.tsx');
  const store = await load('/src/chat/store.ts');
  const at = await draw(h(Writer, { cv: 'cv_family', h: { id: 'cv_family', kind: 'home', members: [], people: [] }, me: 'u_eva', online: true, epoch: 'e', endReply() {}, endEdit() {} }));
  assert.doesNotMatch(at.textContent, /keeps no messages/);
  const [field] = at.all((n) => n.localName === 'textarea');
  field.value = 'Hello';
  field.fire('input');
  await settle();
  assert.match(at.textContent, /You can write, but this demo keeps no messages\./);
  at.all((n) => n.localName === 'button' && /Send/.test(n.textContent))[0].click();
  field.fire('keydown', { key: 'Enter' });
  await settle();
  assert.deepEqual(sent(), []);
  assert.equal(store.drafts().get('cv_family'), '');
  // "+" offers the home's things, and no picture.
  field.value = '';
  field.fire('input');
  answers((method, path) => (path === '/lists/today' ? { lists: [], items: [] } : {}));
  live.places.value = [];
  live.devices.value = [{ id: 'd_shop', name: 'Shopping', kind: 'list', module: 'lists', availability: 'online', parts: [{ id: 'main', capabilities: [{ capability: 'list' }] }] }];
  await settle();
  const button = (label) => at.all((n) => n.localName === 'button' && (n.textContent.trim() === label || n.attributes['aria-label'] === label))[0];
  button('Add to the message').click();
  await settle();
  assert.equal(button('Picture or photo'), undefined);
  button('List').click();
  await settle();
  at.all((n) => n.is('pick-item') && n.textContent.trim() === 'Shopping')[0].click();
  await settle();
  assert.equal(at.all((n) => n.is('chat-chosen-name'))[0].textContent, 'Shopping');
  assert.match(at.textContent, /this demo keeps no messages\./);
  button('Send').click();
  await settle();
  assert.deepEqual(sent(), []);
  live.devices.value = null;
});
