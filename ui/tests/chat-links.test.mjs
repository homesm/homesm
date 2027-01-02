// The home's own things in chat (src/chat/Links.tsx, AddLink.tsx and the
// writing field's part of them; docs/development/ui.md, "Chat"): the cards
// below a message's words, a list and a device drawn from what the page follows
// live, an event, a routine, a scene and an automation from the message, read
// again when they changed or after a while; a thing the reader does not see;
// "+" and its sheet, the picker, what is chosen shown and taken away, at most
// five; what goes to the core; a link that waits; an edit.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { answers, done, draw, load, requests, settle, sockets } from './harness.mjs';

const kept = new Map();
globalThis.localStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, String(v)), removeItem: (k) => kept.delete(k) };

const E = 'k3m9q2rt7a4x';
let live, message, writer, words, actions, addToList, store;

const people = [
  { id: 'u_amy', name: 'Amy', colour: 'teal', admin: true },
  { id: 'u_bob', name: 'Bob', colour: 'amber' },
];
const header = (id) => ({ id, kind: 'group', scope: 'home', name: 'Trip', members: people.map((p) => ({ kind: 'person', id: p.id, role: 'member' })), people, seq: 3, epoch: E, expired_before: 0, start: 0, pins: [], mine: { alerts: 'all' } });
const list = (id, name, extra = {}) => ({ id, name, kind: 'list', module: 'lists', availability: 'online', parts: [{ id: 'main', capabilities: [{ capability: 'list' }] }], ...extra });
const ref = (id, alt) => ({ kind: 'ref', to: 'list', id, ...(alt ? { alt } : {}) });
const msg = (parts, extra = {}) => ({ id: 'm_1', place: 1, rev: 1, wording: 1, at: '2026-11-24T08:00:00.000Z', kind: 'text', author: { kind: 'person', id: 'u_bob' }, parts, ...extra });
const ctx = (extra = {}) => ({ cv: 'cv_trip', h: header('cv_trip'), gone: new Map(), me: 'u_amy', online: true, focus() {}, menu() {}, react() {}, answer() {}, unhide() {}, ...extra });
const say = (device, value, data) => (live.reading(device, 'main', 'list', value).value = { device, part: 'main', capability: 'list', value, data, at: 1, quality: 'good' });
const button = (page, label) => page.all((n) => n.localName === 'button' && (n.textContent.trim() === label || n.attributes['aria-label'] === label))[0];
const cards = (page) => page.all((n) => n.is('chat-thing'));
const field = (page) => page.all((n) => n.localName === 'textarea')[0];
const type = (el, value) => el.fire('input', { currentTarget: { value, selectionStart: value.length } });
const writing = (props = {}) => draw(h(writer.Writer, { cv: 'cv_trip', h: header('cv_trip'), me: 'u_amy', online: true, endReply() {}, endEdit() {}, epoch: E, ...props }));
/** Presses "+", the kind and the thing, as a person does. */
async function link(page, name) {
  button(page, 'Add to the message').click();
  await settle();
  button(page, 'List').click();
  await settle();
  const one = page.all((n) => n.is('pick-item') && n.textContent.trim() === name)[0];
  one?.click();
  await settle();
  return one;
}
const chosen = (page) => page.all((n) => n.is('chat-chosen-name')).map((n) => n.textContent);
const written = () => requests.filter((r) => r.path.endsWith('/messages')).at(-1)?.body;

before(async () => {
  // The picker of devices brings the current one into sight: there is none here.
  Object.getPrototypeOf(document.createElement('div')).querySelector ??= () => null;
  live = await load('/src/state/live.ts');
  const system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'control' }, chat: true };
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', chat: true });
  system.people.value = [];
  message = await load('/src/chat/Message.tsx');
  writer = await load('/src/chat/Writer.tsx');
  words = await load('/src/chat/words.ts');
  actions = await load('/src/chat/Actions.tsx');
  addToList = await load('/src/chat/AddToList.tsx');
  store = await load('/src/chat/store.ts');
  live.startEvents();
  sockets.at(-1).open();
});
after(async () => {
  for (const at of [...document.body.childNodes]) render(null, at);
  live.stopEvents();
  await done();
});
beforeEach(() => {
  requests.length = 0;
  kept.clear();
  live.places.value = [];
  live.devices.value = [list('d_shop', 'Shopping'), list('d_house', 'House'), list('d_quiet', 'Presents', { hidden: true })];
  say('d_shop', 'open', 14);
  say('d_house', 'open', 0);
  answers((method, path, body) => {
    if (path === '/lists/today') return { lists: [{ id: 'd_shop', kind: 'shopping' }, { id: 'd_house', kind: 'todo' }], items: [] };
    if (method === 'POST' && path.endsWith('/messages')) return { epoch: E, message: msg(body.parts, { id: 'm_9', place: 9, rev: 9, client_id: body.client_id, author: { kind: 'person', id: 'u_amy' } }) };
    return {};
  });
});

test('a linked list is a card below the words: its name and how many are left as they are now, and a press opens it', async () => {
  const page = await draw(h(message.MessageView, { m: msg([{ kind: 'text', text: 'Oranges are on it.' }, ref('d_shop', 'Old name')]), x: ctx() }));
  await settle();
  const said = page.all((n) => n.is('chat-words'))[0].textContent;
  assert.equal(said, 'Oranges are on it.', 'the link is not in the words');
  const [card] = cards(page);
  assert.match(card.textContent, /Shopping14 left/);
  assert.doesNotMatch(card.textContent, /Old name/);
  assert.equal(card.all((n) => n.localName === 'a')[0].attributes.href, '/lists/d_shop');
  // It changes with the list, with no question of its own to the core.
  const asked = requests.length;
  say('d_shop', 'open', 13);
  live.devices.value = live.devices.value.map((d) => (d.id === 'd_shop' ? { ...d, name: 'Food' } : d));
  await settle();
  assert.match(cards(page)[0].textContent, /Food13 left/);
  say('d_shop', 'open', 0);
  await settle();
  assert.match(cards(page)[0].textContent, /Nothing to do/);
  assert.equal(requests.length, asked);
});

test('a list the reader does not see, and one that is gone, are a quiet line that leads nowhere and names nothing', async () => {
  // The core gives no id for one they do not see; one removed while the page is open goes from the devices.
  const page = await draw(h(message.MessageView, { m: msg([ref(undefined, 'a list'), ref('d_house', 'House')]), x: ctx() }));
  await settle();
  assert.equal(page.all((n) => n.is('chat-words')).length, 0, 'no words, no empty line for them');
  assert.equal(cards(page)[0].textContent, 'A list you cannot see');
  assert.match(cards(page)[1].textContent, /HouseNothing to do/);
  live.devices.value = live.devices.value.filter((d) => d.id !== 'd_house');
  await settle();
  assert.equal(cards(page)[1].textContent, 'A list you cannot see');
  assert.equal(page.all((n) => n.localName === 'a').length, 0);
  // A kind of a later version: by its words.
  const later = await draw(h(message.MessageView, { m: msg([{ kind: 'ref', to: 'song', alt: 'A song' }]), x: ctx() }));
  await settle();
  assert.equal(cards(later)[0].textContent, 'A song');
});

test('"+" links a list: chosen from the ones the Lists page shows, shown above the field, taken away again, sent without words', async () => {
  const page = await writing();
  button(page, 'Add to the message').click();
  await settle();
  const rows = page.all((n) => n.localName === 'button' && n.is('row')).map((n) => n.textContent.trim());
  assert.deepEqual(rows, ['Picture or photo', 'List'], 'a picture first');
  button(page, 'List').click();
  await settle();
  assert.deepEqual(page.all((n) => n.is('pick-item')).map((n) => n.textContent.trim()), ['House', 'Shopping'], 'by name, a hidden one left out');
  page.all((n) => n.is('pick-item'))[1].click();
  await settle();
  assert.deepEqual(chosen(page), ['Shopping']);
  assert.equal(page.all((n) => n.is('pick-item')).length, 0, 'the sheets are gone');
  // The same one again is one link.
  await link(page, 'Shopping');
  await link(page, 'House');
  assert.deepEqual(chosen(page), ['Shopping', 'House']);
  button(page, 'Remove House').click();
  await settle();
  assert.deepEqual(chosen(page), ['Shopping']);
  assert.equal(requests.some((r) => r.path.endsWith('/messages')), false);
  button(page, 'Send').click();
  await settle();
  assert.deepEqual(written().parts, [ref('d_shop')], 'only what it is and its id');
  assert.deepEqual(chosen(page), [], 'gone from the field with the message');
});

test('at most five things: a sixth is said and not taken', async () => {
  live.devices.value = Array.from({ length: 6 }, (_, i) => list(`d_l${i}`, `List ${i}`));
  const toasts = (await load('/src/state/toasts.ts')).toasts;
  toasts.value = [];
  const page = await writing();
  for (let i = 0; i < 5; i++) assert.ok(await link(page, `List ${i}`));
  assert.equal(chosen(page).length, 5);
  assert.equal(await link(page, 'List 5'), undefined);
  assert.equal(chosen(page).length, 5);
  assert.match(toasts.value.at(-1).text, /can hold no more links/);
});

test('without the home a picture is not offered but a link is, and it waits with its message', async () => {
  answers(() => {
    throw new TypeError('no answer');
  });
  const page = await writing({ online: false });
  button(page, 'Add to the message').click();
  await settle();
  assert.equal(button(page, 'Picture or photo'), undefined);
  button(page, 'List').click();
  await settle();
  page.all((n) => n.is('pick-item') && n.textContent.trim() === 'Shopping')[0].click();
  await settle();
  type(field(page), 'All on it');
  await settle();
  button(page, 'Send').click();
  await settle();
  const [w] = store.waiting('cv_trip');
  assert.deepEqual(w.parts, [{ kind: 'text', text: 'All on it' }, ref('d_shop', 'Shopping')], 'on the device with its name');
  assert.deepEqual(requests.find((q) => q.path.endsWith('/messages')).body.parts, [{ kind: 'text', text: 'All on it' }, ref('d_shop')], 'to the core without it');
  const waits = await draw(h(message.WaitingView, { w, x: ctx({ online: false }), online: false, again() {}, discard() {}, reply() {} }));
  await settle();
  assert.match(cards(waits)[0].textContent, /Shopping/);
});

test('an edit has the links its message has, and the draft from before it keeps its own', async () => {
  let ended = 0;
  const at = document.createElement('div');
  document.body.append(at);
  const props = { cv: 'cv_trip', h: header('cv_trip'), me: 'u_amy', online: true, endReply() {}, endEdit: () => ended++, epoch: E };
  const show = async (extra) => {
    render(h(writer.Writer, { ...props, ...extra }), at);
    await settle();
  };
  await show({});
  await link(at, 'House');
  const editing = msg([{ kind: 'text', text: 'On it' }, ref('d_shop', 'Shopping'), ref(undefined, 'a list')], { author: { kind: 'person', id: 'u_amy' } });
  await show({ editing });
  assert.deepEqual(chosen(at), ['Shopping']);
  assert.equal(field(at).value ?? field(at).attributes.value, 'On it');
  answers(() => ({ epoch: E, message: editing }));
  type(field(at), 'All on it');
  await settle();
  button(at, 'Save').click();
  await settle();
  const sent = requests.find((r) => r.method === 'PATCH');
  assert.deepEqual(sent.body.parts, [{ kind: 'text', text: 'All on it' }, ref('d_shop')]);
  assert.equal(ended, 1);
  await show({ editing: undefined });
  assert.deepEqual(chosen(at), ['House']);
});

test('in plain words a link stands on a line of its own, and a message of links alone has no words for a list', () => {
  const m = msg([{ kind: 'text', text: 'Oranges' }, ref('d_shop', 'Shopping')]);
  assert.equal(words.plainText(m, undefined, new Map()), 'Oranges\nShopping');
  assert.equal(words.plainText(msg([ref('d_shop', 'Shopping')]), undefined, new Map()), 'Shopping');
  assert.equal(addToList.listWords(m, undefined, new Map()), 'Oranges');
  assert.equal(actions.mayDo(m, header('cv_trip'), 'u_amy').list, true);
  assert.equal(actions.mayDo(msg([ref('d_shop')]), header('cv_trip'), 'u_amy').list, false);
});

const lamp = (extra = {}) => ({
  id: 'd_porch',
  name: 'Porch lamp',
  kind: 'light',
  module: 'sim',
  place: 'p_porch',
  availability: 'online',
  parts: [{ id: 'main', capabilities: [{ capability: 'onoff' }] }],
  ...extra,
});
const device = (id, part, alt) => ({ kind: 'ref', to: 'device', id, ...(part ? { part } : {}), ...(alt ? { alt } : {}) });
const value = (d, part, capability, name, data) => (live.reading(d, part, capability, name).value = { device: d, part, capability, value: name, data, at: 1, quality: 'fresh' });
const switches = (page) => page.all((n) => n.attributes.role === 'switch');

test('a linked device is a card that says what its tile says, with its switch for who may use it, and a press opens it', async () => {
  live.devices.value = [lamp()];
  value('d_porch', 'main', 'onoff', 'on', false);
  const page = await draw(h(message.MessageView, { m: msg([{ kind: 'text', text: 'Did you see?' }, device('d_porch', undefined, 'Old name')]), x: ctx() }));
  await settle();
  assert.match(cards(page)[0].textContent, /Porch lampOff/);
  assert.equal(cards(page)[0].all((n) => n.localName === 'a')[0].attributes.href, '/device/d_porch');
  const [sw] = switches(page);
  assert.equal(sw.attributes['aria-label'], 'Porch lamp');
  sw.click();
  await settle();
  const sent = requests.find((q) => q.method === 'POST' && q.path.includes('d_porch'));
  assert.equal(sent.body.command, 'turn_on');
  value('d_porch', 'main', 'onoff', 'on', true);
  await settle();
  assert.match(cards(page)[0].textContent, /Porch lampOn/);
  live.devices.value = [lamp({ availability: 'offline' })];
  await settle();
  assert.doesNotMatch(cards(page)[0].textContent, /On$/, 'no state of a device that does not answer');
  live.devices.value = [];
  await settle();
  assert.equal(cards(page)[0].textContent, 'A device you cannot see');
});

test('one who may only see a device has no switch, and a reading, a part and a device of several are said', async () => {
  const system = await load('/src/state/system.ts');
  const was = system.session.value;
  system.session.value = { ...was, rights: { home: 'see' } };
  system.catalogue.value = { capabilities: [{ id: 'temperature_measurement', values: [{ id: 'temperature', type: 'number', unit: 'celsius' }] }], kinds: [] };
  const two = lamp({ id: 'd_two', name: 'Terrace', parts: [{ id: 'left', name: 'Left', capabilities: [{ capability: 'onoff' }] }, { id: 'right', name: 'Right', capabilities: [{ capability: 'onoff' }] }] });
  const warm = lamp({ id: 'd_warm', name: 'Hall', kind: 'sensor', parts: [{ id: 'main', capabilities: [{ capability: 'temperature_measurement' }] }] });
  live.devices.value = [lamp(), two, warm];
  value('d_porch', 'main', 'onoff', 'on', true);
  value('d_two', 'left', 'onoff', 'on', true);
  value('d_warm', 'main', 'temperature_measurement', 'temperature', 21.5);
  const page = await draw(h(message.MessageView, { m: msg([device('d_porch'), device('d_two', 'left'), device('d_two'), device('d_warm'), device('d_two', 'middle')]), x: ctx() }));
  await settle();
  const said = cards(page).map((c) => c.textContent);
  assert.match(said[0], /Porch lampOn/);
  assert.match(said[1], /Terrace · LeftOn/);
  assert.match(said[2], /^Terrace/);
  assert.match(said[3], /Hall.*21\.5/);
  assert.equal(said[4], 'A device you cannot see', 'a part it has no more');
  assert.equal(switches(page).length, 0);
  system.session.value = was;
  system.catalogue.value = null;
});

const DAY = 86_400_000;
const noon = Math.floor(Date.now() / DAY) * DAY + 12 * 3_600_000;
const iso = (t) => new Date(t).toISOString();
const event = (extra = {}) => ({ kind: 'ref', to: 'event', id: 'ev_swim', calendar: 'd_club', occurrence: 'ev_swim~1', alt: 'Swimming', starts: iso(noon + DAY), ends: iso(noon + DAY + 45 * 60_000), all_day: false, ...extra });
const item = (extra = {}) => ({ kind: 'event', calendar: 'd_club', event: 'ev_swim', occurrence: 'ev_swim~1', title: 'Swimming', starts: iso(noon + DAY), ends: iso(noon + DAY + 45 * 60_000), all_day: false, busy: true, detail: 'full', repeats: true, ...extra });
const club = { id: 'd_club', name: 'Clubs', module: 'calendars', availability: 'online', parts: [{ id: 'main', capabilities: [{ capability: 'calendar' }] }] };

test('a linked event is a card with its day and time from the message, and a press opens its sheet', async () => {
  answers((method, path) => {
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items: [item({ occurrence: 'ev_swim~0', starts: iso(noon - 6 * DAY) }), item()] };
    if (path === '/calendars') return [{ id: 'd_club', name: 'Clubs', source: 'homesm', colour: 'teal' }];
    if (path === '/calendars/d_club/events/ev_swim') return { id: 'ev_swim', calendar: 'd_club', title: 'Swimming', detail: 'full', notes: 'Goggles', starts: iso(noon + DAY), ends: iso(noon + DAY), all_day: false };
    return {};
  });
  const page = await draw(h(message.MessageView, { m: msg([event(), event({ id: 'ev_trip', occurrence: undefined, alt: 'Trip', starts: '2027-06-10', ends: '2027-06-12', all_day: true })]), x: ctx() }));
  await settle();
  assert.match(cards(page)[0].textContent, /^SwimmingTomorrow · 12:00.*–12:45/);
  assert.match(cards(page)[1].textContent, /^Trip.*10.*12/);
  assert.equal(requests.length, 0, 'nothing is asked to draw it');
  button(cards(page)[0], cards(page)[0].textContent).click();
  await settle();
  const asked = requests.find((q) => q.path.startsWith('/calendar/items'));
  assert.match(asked.path, /calendars=d_club/);
  assert.match(document.body.textContent, /Goggles/, 'its sheet, with what the calendar holds of it');
});

test('a linked event follows its calendar: moved, then out of the reader sight, and no other calendar asks anything', async () => {
  let now = [event({ alt: 'Swimming, late', starts: iso(noon + DAY + 3_600_000) })];
  answers((method, path) => (path === '/chat/conversations/cv_trip/messages/m_1' ? { epoch: E, message: msg(now) } : {}));
  const page = await draw(h(message.MessageView, { m: msg([event()]), x: ctx() }));
  await settle();
  const told = (data) => sockets.at(-1).say({ type: 'changed', topic: 'calendar', data });
  told({ calendars: ['d_other'], from: iso(noon), to: iso(noon + DAY) });
  told({ calendars: ['d_club'], reminder: { calendar: 'd_club', occurrence: 'ev_swim~1', at: iso(noon) } });
  await settle();
  assert.equal(requests.filter((q) => q.path.includes('/messages/')).length, 0);
  told({ calendars: ['d_club'], from: iso(noon), to: iso(noon + 2 * DAY) });
  await settle();
  assert.match(cards(page)[0].textContent, /^Swimming, late.* 1:00/);
  now = [{ kind: 'ref', to: 'event', alt: 'an event' }];
  told({ list: true });
  await settle();
  assert.equal(cards(page)[0].textContent, 'An event you cannot see');
  assert.equal(cards(page)[0].all((n) => n.localName === 'button').length, 0);
});

test('"+" links a device from its room and a coming event of the calendars, and the core gets only their ids', async () => {
  live.devices.value = [list('d_shop', 'Shopping'), lamp(), club];
  answers((method, path, body) => {
    if (path.startsWith('/calendar/items')) return { from: '', to: '', more: false, items: [item(), item({ detail: 'busy', title: undefined, event: 'ev_x', occurrence: 'ev_x' }), item({ kind: 'holiday', event: 'h', occurrence: 'h', title: 'Easter' }), item({ event: 'ev_one', occurrence: 'ev_one', title: 'Dentist' })] };
    if (path === '/calendars') return [{ id: 'd_club', name: 'Clubs', source: 'homesm', colour: 'teal' }];
    if (method === 'POST' && path.endsWith('/messages')) return { epoch: E, message: msg(body.parts, { id: 'm_9', place: 9, rev: 9, client_id: body.client_id, author: { kind: 'person', id: 'u_amy' } }) };
    return {};
  });
  const page = await writing();
  const open = async (kind) => {
    button(page, 'Add to the message').click();
    await settle();
    button(page, kind).click();
    await settle();
  };
  await open('Device');
  const lamps = page.all((n) => n.localName === 'button' && /Porch lamp/.test(n.textContent));
  assert.equal(lamps.length, 1, 'no list and no calendar among the devices');
  lamps[0].click();
  await settle();
  await open('Event');
  assert.deepEqual(page.all((n) => n.is('pick-label')).map((n) => n.textContent), ['Swimming', 'Dentist'], 'those whose title is seen');
  assert.match(page.all((n) => n.is('pick-sub'))[0].textContent, /12:00.*Clubs/);
  page.all((n) => n.is('pick-item'))[0].click();
  await settle();
  await open('Event');
  page.all((n) => n.is('pick-item'))[1].click();
  await settle();
  assert.deepEqual(chosen(page), ['Porch lamp', 'Swimming', 'Dentist']);
  button(page, 'Send').click();
  await settle();
  assert.deepEqual(written().parts, [
    { kind: 'ref', to: 'device', id: 'd_porch' },
    { kind: 'ref', to: 'event', id: 'ev_swim', calendar: 'd_club', occurrence: 'ev_swim~1' },
    { kind: 'ref', to: 'event', id: 'ev_one', calendar: 'd_club' },
  ]);
});

const place = (id, name, type = 'room', parent = 'p_home') => ({ id, name, type, parent });
const documentRef = (to, id, alt, extra = {}) => ({ kind: 'ref', to, id, alt, ...extra });
/** The session with other rights in the home, for the length of a test. */
async function rights(home) {
  const system = await load('/src/state/system.ts');
  const was = system.session.value;
  system.session.value = { ...was, rights: { home } };
  return () => void (system.session.value = was);
}

test('a linked room is a card with its name as it is now that opens the room, and a quiet line once it is gone', async () => {
  live.places.value = [{ id: 'p_home', name: 'Home', type: 'home' }, place('p_hall', 'Hall')];
  const page = await draw(h(message.MessageView, { m: msg([documentRef('place', 'p_hall', 'Old name'), documentRef('place', undefined, 'a room')]), x: ctx() }));
  await settle();
  assert.equal(cards(page)[0].textContent, 'Hall');
  assert.equal(cards(page)[0].all((n) => n.localName === 'a')[0].attributes.href, '/room/p_hall');
  assert.equal(cards(page)[1].textContent, 'A room you cannot see');
  live.places.value = live.places.value.map((p) => (p.id === 'p_hall' ? { ...p, name: 'Entrance' } : p));
  await settle();
  assert.equal(cards(page)[0].textContent, 'Entrance');
  live.places.value = [live.places.value[0]];
  await settle();
  assert.equal(cards(page)[0].textContent, 'A room you cannot see');
  assert.equal(requests.length, 0);
});

test('a linked routine and a scene are started from their cards by who may run them, and one who may only see has no button', async () => {
  answers((method, path) => {
    if (method === 'GET' && path === '/automation/routines/good_night') return { document: { id: 'good_night', name: 'Good night' }, state: {} };
    if (method === 'GET' && path === '/automation/scenes/film') return { document: { id: 'film', name: 'Film night' }, state: {} };
    return {};
  });
  const m = msg([documentRef('routine', 'good_night', 'Good night'), documentRef('scene', 'film', 'Film night'), documentRef('scene', undefined, 'a scene')]);
  const page = await draw(h(message.MessageView, { m, x: ctx() }));
  await settle();
  assert.match(cards(page)[0].textContent, /^Good nightRoutine/);
  assert.match(cards(page)[1].textContent, /^Film nightScene/);
  assert.equal(cards(page)[2].textContent, 'A scene you cannot see');
  assert.equal(cards(page)[0].all((n) => n.localName === 'a')[0].attributes.href, '/automation/routines/good_night/runs', 'its runs for who may not change it');
  assert.equal(requests.length, 0, 'nothing is asked to draw them');
  button(page, 'Run: Good night').click();
  await settle();
  button(page, 'Apply: Film night').click();
  await settle();
  const posted = requests.filter((r) => r.method === 'POST').map((r) => r.path);
  assert.deepEqual(posted, ['/automation/routines/good_night/run', '/automation/scenes/film/run']);
  const back = await rights('see');
  const other = await draw(h(message.MessageView, { m, x: ctx() }));
  await settle();
  assert.match(cards(other)[0].textContent, /^Good nightRoutine$/);
  assert.equal(other.all((n) => n.localName === 'button' && /Run|Apply/.test(n.attributes['aria-label'] ?? '')).length, 0);
  back();
});

test('a linked automation says whether it is on, follows it, and is a quiet line for who sees none', async () => {
  const back = await rights('configure');
  let now = [documentRef('rule', 'bins', 'Bins out', { on: false })];
  answers((method, path) => (path === '/chat/conversations/cv_trip/messages/m_auto' ? { epoch: E, message: msg(now, { id: 'm_auto' }) } : {}));
  const page = await draw(h(message.MessageView, { m: msg([documentRef('rule', 'bins', 'Bins out', { on: true })], { id: 'm_auto' }), x: ctx() }));
  await settle();
  assert.match(cards(page)[0].textContent, /^Bins outOn$/);
  assert.equal(cards(page)[0].all((n) => n.localName === 'a')[0].attributes.href, '/automation/rules/bins');
  const told = (...data) => sockets.at(-1).say({ type: 'changed', topic: 'rules', data });
  told({ type: 'rule', id: 'other', saved: true }, { type: 'scene', id: 'bins', saved: true }, { type: 'rule', id: 'bins', state: { runs: 3 } });
  await settle();
  assert.equal(requests.filter((q) => q.path.includes('/messages/')).length, 0, 'another document, and a run of this one');
  told({ type: 'rule', id: 'bins', saved: true });
  await settle();
  assert.match(cards(page)[0].textContent, /^Bins outOff$/);
  now = [{ kind: 'ref', to: 'rule', alt: 'an automation' }];
  told({ type: 'rule', id: 'bins', removed: true });
  await settle();
  assert.equal(cards(page)[0].textContent, 'An automation you cannot see');
  assert.equal(cards(page)[0].all((n) => n.localName === 'a').length, 0);
  back();
});

test('a message drawn again after a while has its links read again, and one drawn again soon has not', async (c) => {
  let now = [documentRef('routine', 'night', 'Sleep well')];
  answers((method, path) => (path === '/chat/conversations/cv_trip/messages/m_old' ? { epoch: E, message: msg(now, { id: 'm_old' }) } : {}));
  const m = msg([documentRef('routine', 'night', 'Good night')], { id: 'm_old' });
  const shown = async () => {
    const page = await draw(h(message.MessageView, { m, x: ctx() }));
    await settle();
    const said = cards(page)[0].textContent;
    for (const at of [...document.body.childNodes]) render(null, at);
    return said;
  };
  const time = Date.now();
  let later = 0;
  c.mock.method(Date, 'now', () => time + later);
  assert.match(await shown(), /^Good night/);
  later = 30_000;
  assert.match(await shown(), /^Good night/);
  const asked = () => requests.map((r) => r.path).filter((p) => p.endsWith('/m_old')).length;
  assert.equal(asked(), 0);
  later = 100_000;
  assert.match(await shown(), /^Sleep well/);
  assert.equal(asked(), 1);
  now = [];
  later = 120_000;
  assert.match(await shown(), /^Sleep well/, 'as it was read last');
  assert.equal(asked(), 1);
});

test('"+" offers the rooms, and the routines, the scenes and the automations of who sees them, less drafts and archived ones', async () => {
  const back = await rights('configure');
  live.places.value = [{ id: 'p_home', name: 'Home', type: 'home' }, place('p_up', 'Upstairs', 'floor'), place('p_hall', 'Hall'), place('p_bath', 'Bathroom', 'room', 'p_up')];
  const one = (id, name, state = {}, extra = {}) => ({ document: { id, name, ...extra }, state });
  answers((method, path, body) => {
    if (path === '/automation/routines') return [one('night', 'Good night'), one('drafted', 'By an assistant', { draft: { by: 'x' } })];
    if (path === '/automation/scenes') return [one('drafted', 'By an assistant', { draft: { by: 'x' } })];
    if (path === '/automation/rules') return [one('wake', 'Wake up'), one('bins', 'Bins out'), one('old', 'Put away', {}, { archived: true })];
    if (method === 'POST' && path.endsWith('/messages')) return { epoch: E, message: msg(body.parts, { id: 'm_9', place: 9, rev: 9, client_id: body.client_id, author: { kind: 'person', id: 'u_amy' } }) };
    return {};
  });
  const page = await writing();
  const offered = async () => {
    button(page, 'Add to the message').click();
    await settle();
    return page.all((n) => n.localName === 'button' && n.is('row')).map((n) => n.textContent.trim());
  };
  const take = async (kind, name) => {
    button(page, kind).click();
    await settle();
    const all = page.all((n) => n.is('pick-item'));
    all.find((n) => n.textContent.trim() === name).click();
    await settle();
    return all.map((n) => n.textContent.trim());
  };
  assert.deepEqual(await offered(), ['Picture or photo', 'List', 'Room', 'Routine', 'Automation'], 'no scene: the only one is a draft');
  assert.deepEqual(await take('Room', 'Bathroom'), ['Hall', 'Bathroom']);
  await offered();
  assert.deepEqual(await take('Routine', 'Good night'), ['Good night']);
  await offered();
  assert.deepEqual(await take('Automation', 'Bins out'), ['Bins out', 'Wake up']);
  assert.deepEqual(chosen(page), ['Bathroom', 'Good night', 'Bins out']);
  button(page, 'Send').click();
  await settle();
  assert.deepEqual(written().parts, [
    { kind: 'ref', to: 'place', id: 'p_bath' },
    { kind: 'ref', to: 'routine', id: 'night' },
    { kind: 'ref', to: 'rule', id: 'bins' },
  ]);
  back();
  requests.length = 0;
  assert.deepEqual(await offered(), ['Picture or photo', 'List', 'Room', 'Routine'], 'who may not see rules is offered none');
  assert.equal(requests.some((r) => r.path === '/automation/rules'), false);
  button(page, 'Close')?.click();
});
