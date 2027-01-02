// The Chat card and a wall panel (src/chat/Card.tsx), Settings › Chat
// (src/pages/settings/Chat.tsx) and chat in the rights of groups and people
// (src/people/chat-rights.tsx): docs/development/ui.md, "The Chat card and a
// wall panel", "Settings › Chat", "A person's own chat settings" and "Rights".
// The routes are answered by fixtures, the topics by frames a test says on
// the socket, as the core would.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { answers, done, draw, load, openNewest, refused, requests, settle, sockets } from './harness.mjs';

// What wouter tells the page when it moves to another address.
globalThis.dispatchEvent ??= () => true;
// The browser's local storage, kept for the test.
const kept = new Map();
globalThis.localStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, String(v)), removeItem: (k) => kept.delete(k) };

const E = 'k3m9q2rt7a4x';
const AT = '2026-11-24T08:00:00.000Z';
const socket = () => sockets.at(-1);
const tick = () => new Promise((r) => setImmediate(r));
let system, live, panel, hub, card, settings, rights, queue, gallery, dialog, screen, groups, api, toasts;

const people = [
  { id: 'u_amy', name: 'Amy', colour: 'teal', admin: true },
  { id: 'u_bob', name: 'Bob', colour: 'amber' },
  { id: 'u_ted', name: 'Ted', colour: 'blue' },
];
const header = (id, seq, extra = {}) => ({
  id,
  kind: 'home',
  scope: 'home',
  name: null,
  members: [{ kind: 'home', role: 'member' }, { kind: 'residents', role: 'member' }],
  people,
  seq,
  epoch: E,
  expired_before: 0,
  start: 0,
  pins: [],
  mine: { alerts: 'all' },
  home_hears: 'mentions',
  ...extra,
});
const text = (s) => [{ kind: 'text', text: s, alt: s }];
const msg = (place, extra = {}) => ({ id: `m_${place}`, place, rev: place, wording: place, at: AT, kind: 'text', author: { kind: 'person', id: 'u_bob' }, parts: text(`m${place}`), ...extra });
const buttons = (page, label) => page.all((n) => n.localName === 'button' && n.textContent.trim() === label);
const open = (page) => page.all((n) => n.localName === 'dialog' && n.open)[0];
const field = (page) => page.all((n) => n.localName === 'textarea')[0];
const type = (el, value) => el.fire('input', { currentTarget: { value, selectionStart: value.length } });
/** Whether an element is disabled, as Preact set it. */
const off = (n) => n.attributes.disabled !== undefined && n.attributes.disabled !== false && n.attributes.disabled !== 'false';
/** A field's value, as Preact set it. */
const val = (n) => n.value ?? n.attributes.value;
const items = (page) => page.all((n) => n.localName === 'li' && n.is('chat-msg'));
const chatCard = (cv, size = 'large') => h('div', null, h(card.ChatCard, { card: { type: 'chat', options: { conversation: cv } }, size }), h(dialog.ConfirmHost, {}));
/** Draws a Chat card and has the core answer its topic with this state. */
async function shown(cv, h0, messages, size) {
  const page = await draw(chatCard(cv, size));
  await tick();
  socket().say({ type: 'state', topic: `chat:${cv}`, data: { epoch: E, conversation: h0, messages, more: false, expired_before: 0 } });
  await settle();
  return page;
}
const asAdmin = (admin) => (system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: admin ? 'administer' : 'control' }, chat: true });
const setChat = (on) => system.setSystem({ name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', ...(on ? { chat: true } : {}) });
const onPanel = (pin) => {
  panel.panel.value = { page: '', id: 'pn_kitchen' };
  hub.panelHub.value = pin === undefined ? null : { id: 'pn_kitchen', name: 'Kitchen', start: 'home', clock: true, pin };
  openNewest();
};
const offPanel = () => {
  panel.panel.value = null;
  hub.panelHub.value = null;
  openNewest();
};

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  asAdmin(true);
  setChat(true);
  panel = await load('/src/state/panel.ts');
  hub = await load('/src/state/panel-hub.ts');
  card = await load('/src/chat/Card.tsx');
  settings = await load('/src/pages/settings/Chat.tsx');
  rights = await load('/src/people/chat-rights.tsx');
  queue = await load('/src/chat/queue.ts');
  gallery = await load('/src/home/edit/Gallery.tsx');
  dialog = await load('/src/kit/dialog.tsx');
  screen = await load('/src/home/screen.ts');
  groups = await load('/src/people/groups.ts');
  api = await load('/src/chat/api.ts');
  toasts = await load('/src/state/toasts.ts');
  live.startEvents();
  socket().open();
});
// When the file ends, every page it drew is taken down and the event connection stops, so that neither a
// page's timers (a message's day, a card's next minute) nor the connection's keep-alive hold the file open.
// Only the timers for leaving a topic run on, at most 10 s, and send nothing.
after(async () => {
  for (const at of [...document.body.childNodes]) render(null, at);
  live.stopEvents();
  await done();
});
beforeEach(() => {
  requests.length = 0;
  // The people are known already: no read of them among the requests.
  system.people.value = [];
  answers(() => ({}));
  offPanel();
  asAdmin(true);
  setChat(true);
  // Bubbles, as a person has it until they choose.
  api.own.value = { id: 'u_amy', s: { show_marks: true } };
});

// ---------------------------------------------------------------- the card

test('a Chat card shows its conversation\'s name, what the home hears, its pins and its newest messages with a field to write, as many as its size holds', async () => {
  const many = Array.from({ length: 12 }, (_, i) => msg(i + 1));
  const page = await shown('cv_fam', header('cv_fam', 12, { pins: [{ message: 'm_3', line: 'Bins out on Tuesday', by: 'u_bob', at: AT }] }), many);
  assert.match(page.textContent, /Family/);
  assert.match(page.textContent, /Home hears only messages with @Home/);
  assert.match(page.textContent, /Bins out on Tuesday/);
  assert.equal(items(page).length, card.CARD_FIT.large);
  // They scroll inside the card.
  assert.ok(page.all((n) => n.is('chat-card-list'))[0].all((n) => n.is('chat-msg')).length);
  // The newest, in the order of their places.
  assert.match(items(page).at(-1).textContent, /m12/);
  assert.ok(field(page));
  // Its name opens the conversation's own page.
  assert.ok(page.all((n) => n.localName === 'a' && n.attributes.href === '/chat/cv_fam').length);
  // The card holds the topic and moves no read mark.
  assert.ok(socket().got.some((m) => m.op === 'sub' && m.topics?.includes('chat:cv_fam')));
  assert.equal(requests.some((r) => r.path.endsWith('/read')), false);
  // A message's "⋯" opens the conversation's own page at that message, where its menu is.
  items(page).at(-1).all((n) => n.is('chat-more'))[0].click();
  await settle();
  assert.deepEqual((await load('/src/chat/store.ts')).target.value, { cv: 'cv_fam', id: 'm_12' });
  assert.equal(open(page), undefined);
  const wide = await shown('cv_fam', header('cv_fam', 12), many, 'wide');
  assert.equal(items(wide).length, card.CARD_FIT.wide);
});

test('a Chat card shows nothing, not even the name, to someone who is not a member, with chat off, or for a person without chat', async () => {
  const page = await draw(chatCard('cv_secret'));
  await tick();
  socket().say({ type: 'error', topic: 'chat:cv_secret', error: { code: 'not_member', message: 'not_member' } });
  await settle();
  assert.equal(page.textContent.trim(), '');
  // Nothing is drawn, so its cell leaves no gap (chat.css), and nothing is said: they never were in it.
  assert.equal(page.all((n) => n.is('chat-card') || n.is('tile')).length, 0);
  assert.deepEqual(toasts.toasts.value, []);
  // While arranging, one line: whom it shows to.
  screen.arranging.value = true;
  await settle();
  assert.equal(page.textContent.trim(), 'This card shows only to the members of its conversation.');
  assert.equal(page.textContent.includes('secret'), false);
  screen.arranging.value = false;
  setChat(false);
  const off = await draw(chatCard('cv_fam'));
  assert.equal(off.textContent.trim(), '');
  setChat(true);
  system.session.value = { ...system.session.value, chat: undefined };
  const none = await draw(chatCard('cv_fam'));
  assert.equal(none.textContent.trim(), '');
});

test('on a wall panel the card shows only while the hub knows the panel with a PIN', async () => {
  onPanel(undefined);
  const plain = await draw(chatCard('cv_fam'));
  assert.equal(plain.textContent.trim(), '');
  onPanel(false);
  const noPin = await draw(chatCard('cv_fam'));
  assert.equal(noPin.textContent.trim(), '');
  onPanel(true);
  const page = await shown('cv_fam', header('cv_fam', 1), [msg(1)]);
  assert.match(page.textContent, /Family/);
  // The PIN taken away: none.
  hub.panelHub.value = { ...hub.panelHub.value, pin: false };
  await settle();
  assert.equal(page.textContent.trim(), '');
});

test('at a wall panel the card offers only reading and writing: buttons and reactions without action, no menu but on what was written there in the last 5 minutes, no read or writing mark', async () => {
  onPanel(true);
  const now = Date.now();
  const recent = new Date(now - 60_000).toISOString();
  const ms = [
    msg(1, { author: { kind: 'home' }, buttons: [{ id: 'yes', label: 'I will' }], reactions: [{ emoji: '👍', people: ['u_bob'] }] }),
    msg(2, { author: { kind: 'person', id: 'u_amy' } }),
    msg(3, { author: { kind: 'person', id: 'u_amy' }, at: recent, via: { panel: 'pn_kitchen', panel_name: 'Kitchen', as: 'u_bob' } }),
    msg(4, { author: { kind: 'person', id: 'u_amy' }, at: recent, via: { panel: 'pn_hall', panel_name: 'Hall', as: 'u_ted' } }),
  ];
  const page = await shown('cv_wall', header('cv_wall', 4), ms);
  const it = items(page);
  assert.equal(off(buttons(page, 'I will')[0]), true);
  assert.equal(off(page.all((n) => n.is('chat-reaction'))[0]), true);
  // Only the message written at this panel in the last 5 minutes has a "⋯".
  assert.deepEqual(it.map((li) => li.all((n) => n.is('chat-more')).length), [0, 0, 1, 0]);
  // Holding or right-clicking another message opens nothing.
  it[1].fire('contextmenu');
  await settle();
  assert.equal(open(page), undefined);
  // Writing sends no writing mark, and nothing moved the read mark.
  const before = socket().got.length;
  type(field(page), 'Milk is in the fridge.');
  await settle();
  assert.equal(socket().got.slice(before).some((m) => m.op === 'typing'), false);
  assert.equal(requests.some((r) => r.path.endsWith('/read')), false);
  // Its menu changes and removes it there, naming the panel.
  it[2].all((n) => n.is('chat-more'))[0].click();
  await settle();
  assert.deepEqual(open(page).all((n) => n.localName === 'button' && n.is('row')).map((b) => b.textContent.trim()), ['Edit', 'Remove']);
  answers(() => ({ epoch: E, message: { ...ms[2], removed: { at: AT } } }));
  buttons(open(page), 'Remove')[0].click();
  await settle();
  buttons(open(page), 'Remove')[0].click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'DELETE', path: '/chat/conversations/cv_wall/messages/m_3?panel=pn_kitchen', body: undefined });
});

test('at a wall panel an edit names the panel', async () => {
  onPanel(true);
  const m = msg(1, { author: { kind: 'person', id: 'u_amy' }, at: new Date(Date.now() - 1000).toISOString(), via: { panel: 'pn_kitchen', panel_name: 'Kitchen' } });
  const page = await shown('cv_edit', header('cv_edit', 1), [m]);
  items(page)[0].all((n) => n.is('chat-more'))[0].click();
  await settle();
  const sheet = open(page);
  buttons(sheet, 'Edit')[0].click();
  // In the press itself the sheet is closed and the field has the cursor, so the panel's keyboard opens.
  assert.equal(sheet.open, false);
  assert.ok(document.activeElement === field(page), 'the field has the cursor in the press');
  await settle();
  type(field(page), 'm1 and more');
  await settle();
  answers(() => ({ epoch: E, message: { ...m, parts: text('m1 and more'), rev: 2 } }));
  buttons(page, 'Save')[0].click();
  await settle();
  assert.equal(requests.at(-1).method, 'PATCH');
  assert.equal(requests.at(-1).path, '/chat/conversations/cv_edit/messages/m_1?panel=pn_kitchen');
});

test('writing at a wall panel asks "Who is writing?" with the members\' faces and Someone, and sends the message marked as written there', async () => {
  onPanel(true);
  const page = await shown('cv_who', header('cv_who', 1, { people: [...people, { id: 'u_old', name: 'Old', colour: 'teal', gone: true }] }), [msg(1)]);
  answers((method, path, body) => (method === 'POST' && path.endsWith('/messages') ? { epoch: E, message: msg(2, { client_id: body.client_id, author: { kind: 'person', id: 'u_amy' }, via: { ...body.via, panel_name: 'Kitchen' } }) } : {}));
  type(field(page), 'Dinner at 7');
  await settle();
  buttons(page, 'Send')[0].click();
  await settle();
  const who = open(page);
  assert.match(who.textContent, /Who is writing\?/);
  // The members as they are now: someone no longer here is not offered.
  assert.deepEqual(who.all((n) => n.is('chat-who-pick')).map((b) => b.all((x) => x.localName === 'span' && !x.is('avatar'))[0]?.textContent.trim() ?? ''), ['Amy', 'Bob', 'Ted']);
  who.all((n) => n.is('chat-who-pick') && n.textContent.endsWith('Bob'))[0].click();
  await settle();
  const sent = requests.find((r) => r.method === 'POST' && r.path === '/chat/conversations/cv_who/messages');
  assert.deepEqual(sent.body.via, { panel: 'pn_kitchen', as: 'u_bob' });
  assert.deepEqual(sent.body.parts, [{ kind: 'text', text: 'Dinner at 7' }]);
  // Someone: the panel alone.
  requests.length = 0;
  type(field(page), 'Back soon');
  await settle();
  buttons(page, 'Send')[0].click();
  await settle();
  buttons(open(page), 'Someone')[0].click();
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'POST').body.via, { panel: 'pn_kitchen' });
  // Closing the question sends nothing.
  requests.length = 0;
  type(field(page), 'Not this');
  await settle();
  buttons(page, 'Send')[0].click();
  await settle();
  open(page).all((n) => n.attributes['aria-label'] === 'Close')[0].click();
  await settle();
  assert.equal(requests.some((r) => r.method === 'POST'), false);
  assert.equal(val(field(page)), 'Not this');
});

test('what a wall panel may change ends exactly 5 minutes after it was written', () => {
  const at = Date.parse(AT);
  const m = msg(1, { via: { panel: 'pn_kitchen', panel_name: 'Kitchen' } });
  assert.equal(card.panelMay(m, 'pn_kitchen', at + card.PANEL_CHANGE_MS - 1), true);
  assert.equal(card.panelMay(m, 'pn_kitchen', at + card.PANEL_CHANGE_MS), false);
  assert.equal(card.panelMay(m, 'pn_hall', at), false);
  assert.equal(card.panelMay({ ...m, removed: { at: AT } }, 'pn_kitchen', at), false);
  assert.equal(card.panelMay(msg(2), 'pn_kitchen', at), false);
  const later = msg(3, { at: new Date(at + 60_000).toISOString(), via: { panel: 'pn_kitchen', panel_name: 'Kitchen' } });
  assert.equal(card.nextPanelEnd([m, later], 'pn_kitchen', at), at + card.PANEL_CHANGE_MS);
  assert.equal(card.nextPanelEnd([m, later], 'pn_kitchen', at + card.PANEL_CHANGE_MS), at + 60_000 + card.PANEL_CHANGE_MS);
  assert.equal(card.nextPanelEnd([m, later], 'pn_kitchen', at + 60_000 + card.PANEL_CHANGE_MS), undefined);
});

test('what waits on the device keeps where it was written at a wall panel, and sends it', () => {
  let raw = null;
  const sh = { get: () => raw, set: (v) => (raw = v) };
  const q = new queue.Queue(sh, { send: async () => ({}) });
  const w = q.add('cv_x', text('hi'), 1000, { via: { panel: 'pn_kitchen', as: 'u_bob' } });
  assert.deepEqual(q.list()[0].via, { panel: 'pn_kitchen', as: 'u_bob' });
  assert.deepEqual(queue.messageOf(w, 'PT0S').via, { panel: 'pn_kitchen', as: 'u_bob' });
  // What is not a panel's is left out when read back.
  raw = JSON.stringify([{ ...q.list()[0], via: { panel: 'kitchen', as: 'bob' } }]);
  assert.equal(q.list()[0].via, undefined);
  raw = JSON.stringify([{ ...w, via: { panel: 'pn_hall', as: 'bob' } }]);
  assert.deepEqual(q.list()[0].via, { panel: 'pn_hall' });
});

// ---------------------------------------------------------------- the gallery

test('the gallery offers a Chat card only while chat shows, in the layer this browser edits for itself, and on a wall panel only with a PIN', async () => {
  assert.equal(gallery.chatOffered(), true);
  screen.editingFor.value = { kind: 'person', id: 'u_bob' };
  assert.equal(gallery.chatOffered(), false);
  screen.editingFor.value = { kind: 'home' };
  assert.equal(gallery.chatOffered(), false);
  screen.editingFor.value = null;
  onPanel(false);
  assert.equal(gallery.chatOffered(), false);
  onPanel(true);
  assert.equal(gallery.chatOffered(), true);
  offPanel();
  setChat(false);
  assert.equal(gallery.chatOffered(), false);
});

test('saving the home screen for everyone leaves Chat cards out of the home\'s layer, and they stay the person\'s own', async () => {
  const ops = await load('/src/home/edit/ops.ts');
  const chatCard = (id, cv) => ({ id, type: 'chat', options: { conversation: cv } });
  const note = (id) => ({ id, type: 'text', options: { text: 'Hi' } });
  screen.changeMine(() => ({ format: 2, places: { p_home: { add: [chatCard('c1', 'cv_fam'), note('t1')] } }, pages: [{ id: 'pg_mine', name: 'Mine', add: [chatCard('c2', 'cv_trip'), note('t2')] }], favourites: [chatCard('c3', 'cv_fam'), 'd_lamp'] }));
  const layer = ops.flatten();
  assert.doesNotMatch(JSON.stringify(layer), /"chat"/);
  assert.deepEqual(layer.places.p_home.add.map((c) => c.id), ['t1']);
  assert.deepEqual(layer.pages.map((p) => [p.id, p.add.map((c) => c.id)]), [['pg_mine', ['t2']]]);
  assert.deepEqual(layer.favourites, ['d_lamp']);
  // What stays the person's: the Chat cards in their places and pages, and among the favourites after everyone's.
  const keep = ops.chatCardsOf(screen.mine.peek(), layer);
  assert.deepEqual(keep, { format: 2, places: { p_home: { add: [chatCard('c1', 'cv_fam')] } }, pages: [{ id: 'pg_mine', add: [chatCard('c2', 'cv_trip')] }], favourites: ['d_lamp', chatCard('c3', 'cv_fam')] });
  // Saved: the home's layer without them, the person's with them alone.
  answers((m, path, body) => (m === 'PUT' ? body : {}));
  requests.length = 0;
  await screen.saveForEveryone(layer, keep);
  const puts = requests.filter((r) => r.method === 'PUT');
  assert.deepEqual(puts.map((r) => r.path), ['/system/screen', '/people/u_amy/screen']);
  assert.doesNotMatch(JSON.stringify(puts[0].body), /"chat"/);
  assert.deepEqual(puts[1].body, keep);
  // Without Chat cards nothing stays the person's.
  assert.deepEqual(ops.chatCardsOf({ format: 2, places: { p_home: { add: [note('t1')] } } }, layer), { format: 2 });
  // Within the contract's 50 favourites: the person's Chat cards stay, after as many of everyone's as fit.
  const many = { format: 2, favourites: Array.from({ length: 50 }, (_, i) => `d_f${i}`) };
  const full = ops.chatCardsOf({ format: 2, favourites: [chatCard('c4', 'cv_fam'), chatCard('c5', 'cv_trip')] }, many);
  assert.equal(full.favourites.length, 50);
  assert.deepEqual(full.favourites.slice(-3), ['d_f47', chatCard('c4', 'cv_fam'), chatCard('c5', 'cv_trip')]);
});

test('"Use for everyone" keeps the person’s Chat cards of every kind of screen, each kind’s under its own kind', async () => {
  const ops = await load('/src/home/edit/ops.ts');
  const chatCard = (id, cv) => ({ id, type: 'chat', options: { conversation: cv } });
  const note = (id) => ({ id, type: 'text', options: { text: 'Hi' } });
  // A layer with its layout for every kind of screen, and one of its own for phones and one for wide screens.
  const whole = {
    format: 2,
    places: { p_home: { add: [chatCard('c1', 'cv_fam'), note('t1')] } },
    screens: {
      phone: { places: { p_home: { add: [chatCard('c2', 'cv_trip'), note('t2')] } }, favourites: [chatCard('c3', 'cv_fam'), 'd_lamp'] },
      wide: { places: { p_home: { add: [note('t3')] } } },
    },
  };
  const everyone = { format: 2, favourites: ['d_door'] };
  const home = { format: 2, favourites: ['d_heat'] };
  const asked = [];
  const keep = ops.chatCardsKept(whole, (kind) => (asked.push(kind ?? 'every'), kind === 'phone' ? everyone : home));
  assert.deepEqual(keep, {
    format: 2,
    places: { p_home: { add: [chatCard('c1', 'cv_fam')] } },
    // Each kind's under its own kind, its favourites after everyone's of that kind; a kind without Chat cards keeps nothing.
    screens: { phone: { places: { p_home: { add: [chatCard('c2', 'cv_trip')] } }, favourites: ['d_door', chatCard('c3', 'cv_fam')] } },
  });
  assert.deepEqual(asked, ['every', 'phone', 'wide']);
  // A layer without Chat cards keeps nothing.
  assert.deepEqual(ops.chatCardsKept({ format: 2, screens: { wide: { places: { p_home: { add: [note('t4')] } } } } }, () => home), { format: 2 });
});

test('"Use for everyone" puts the person’s Chat favourites of each layout after the home’s favourites as the save makes them', async () => {
  const ops = await load('/src/home/edit/ops.ts');
  const chatCard = (id, cv) => ({ id, type: 'chat', options: { conversation: cv } });
  const kind = screen.viewKind.peek();
  const other = kind === 'phone' ? 'wide' : 'phone';
  // The person has a layout of their own for this kind of screen and for another, with Chat cards among the favourites of each and of every kind.
  const whole = { format: 2, favourites: [chatCard('c1', 'cv_fam')], screens: { [kind]: { favourites: [chatCard('c2', 'cv_trip'), 'd_lamp'] }, [other]: { favourites: [chatCard('c3', 'cv_fam')] } } };
  const everyone = async (home) => {
    answers((m, path, body) => (m === 'GET' && path === '/people/u_amy/screen' ? { screen: whole, own: true, layers: [{ screen: home }] } : m === 'PUT' ? body : {}));
    await screen.loadScreen();
    const layer = ops.flatten();
    assert.deepEqual(layer.favourites, ['d_lamp']);
    // As the button does it (home/edit/Edit.tsx).
    const keep = ops.chatCardsKept(screen.keptWhole(), (k) => screen.homeShown(layer, k));
    requests.length = 0;
    await screen.saveForEveryone(layer, keep);
    const puts = requests.filter((r) => r.method === 'PUT');
    assert.deepEqual(puts.map((r) => r.path), ['/system/screen', '/people/u_amy/screen']);
    assert.deepEqual(puts[1].body, keep);
    return { saved: puts[0].body, keep };
  };
  // The home keeps one layout for every kind: the save makes it, and every layout of the person's has its Chat favourites after the new one's.
  const one = await everyone({ format: 2, favourites: ['d_old'] });
  assert.deepEqual(one.saved.favourites, ['d_lamp']);
  assert.deepEqual(one.keep.favourites, ['d_lamp', chatCard('c1', 'cv_fam')]);
  assert.deepEqual(one.keep.screens[kind].favourites, ['d_lamp', chatCard('c2', 'cv_trip')]);
  assert.deepEqual(one.keep.screens[other].favourites, ['d_lamp', chatCard('c3', 'cv_fam')]);
  // The home keeps a layout of this kind: the save makes only that one, and the others stay the home's as they were.
  const own = await everyone({ format: 2, favourites: ['d_old'], screens: { [kind]: { favourites: ['d_mine'] } } });
  assert.deepEqual(own.saved.favourites, ['d_old']);
  assert.deepEqual(own.saved.screens[kind].favourites, ['d_lamp']);
  assert.deepEqual(own.keep.favourites, ['d_old', chatCard('c1', 'cv_fam')]);
  assert.deepEqual(own.keep.screens[kind].favourites, ['d_lamp', chatCard('c2', 'cv_trip')]);
  assert.deepEqual(own.keep.screens[other].favourites, ['d_old', chatCard('c3', 'cv_fam')]);
});

test('a Chat card is put on a conversation of the person\'s own, Family first; on a wall panel the step says who can then read', async () => {
  answers((m, path) => (path === '/chat/conversations' ? [{ id: 'cv_fam', kind: 'home', epoch: E, name: null }, { id: 'cv_trip', kind: 'group', epoch: E, name: 'Trip' }, { id: 'cv_x', kind: 'notices', epoch: E, name: 'Notices' }] : {}));
  let picked;
  const page = await draw(h(card.ChatPick, { onPick: (cv) => (picked = cv) }));
  const rows = page.all((n) => n.localName === 'button' && n.is('row'));
  assert.deepEqual(rows.map((r) => r.all((x) => x.is('row-title'))[0].textContent), ['Family', 'Trip']);
  rows[0].click();
  assert.equal(picked, 'cv_fam');
  assert.equal(page.textContent.includes('Whoever leaves panel mode here'), false);
  onPanel(true);
  const wall = await draw(h(card.ChatPick, { onPick: () => undefined }));
  assert.match(wall.textContent, /Whoever leaves panel mode here can read all of your conversations\./);
});

// ---------------------------------------------------------------- Settings › Chat

/** A person's chat settings as the core answers them: Bubbles, the view they have until they choose, left out. */
const asCore = ({ view, ...s }) => (view && view !== 'bubbles' ? { ...s, view } : s);
/** The core's answers for Settings › Chat: the home's settings (with chat off, whether it keeps a chat file), a coming erase, the person's conversations and own settings. */
const home = ({ on = true, kept = false, keep, erase = {}, conversations = [{ id: 'cv_fam', kind: 'home', epoch: E, name: null }], mine = { show_marks: true }, channels = [] } = {}) =>
  answers((method, path, body) => {
    if (path === '/chat' && method === 'GET') return on ? { on: true, epoch: E, keep: keep ?? { messages: 365, people_pictures: 90, home_pictures: 30 } } : { on: false, ...(kept ? { kept: true } : {}) };
    if (path === '/chat' && method === 'PUT') return body.on ? { on: true, epoch: E, keep: body.keep ?? keep ?? { messages: 365, people_pictures: 90, home_pictures: 30 } } : { on: false };
    if (path === '/chat/erase') return method === 'POST' ? { at: '2026-12-01T10:00:00.000Z', by: 'u_amy', asked: AT } : method === 'DELETE' ? {} : erase;
    if (path === '/chat/conversations') return conversations;
    if (path === '/people/u_amy/chat') return method === 'PATCH' ? asCore({ ...mine, ...body }) : mine;
    if (path === '/people/u_amy/channels') return { channels };
    if (path === '/chat/mine') return { id: 'op_1', kind: 'chat_erase_mine', state: 'running' };
    return {};
  });
const section = () => draw(h('div', null, h(settings.ChatSection, {}), h(dialog.ConfirmHost, {})));
const switchOf = (page, label) => page.all((n) => n.is('switch-row') && n.textContent.includes(label))[0]?.all((n) => n.attributes.role === 'switch')[0];

test('before chat is on, an administrator reads what turning it on means and the first line it writes, then turns it on', async () => {
  setChat(false);
  home({ on: false, conversations: [] });
  const page = await section();
  for (const words of [/Messages are kept on the hub at home\./, /Whoever holds the hub or can make its backups can read them, and an administrator can set a person's password\./, /Administrators cannot open conversations they are not in\./, /Remote Link or a VPN/, /A backup of the home holds the messages too\./, /This is the chat of the people who live here\./])
    assert.match(page.textContent, words);
  // Nothing else of chat: no own settings, no saving, no erasing.
  assert.equal(page.textContent.includes('Save my conversations'), false);
  assert.equal(page.textContent.includes('Show others when I am writing'), false);
  buttons(page, 'Turn chat on')[0].click();
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'PUT'), { method: 'PUT', path: '/chat', body: { on: true } });
});

test('a vacant flat or the common areas say chat cannot be turned on there', async () => {
  setChat(false);
  const toasts = (await load('/src/state/toasts.ts')).toasts;
  toasts.value = [];
  answers((method, path) => (path === '/chat' && method === 'PUT' ? refused(409, 'conflict') : path === '/chat' ? { on: false } : path === '/chat/conversations' ? [] : {}));
  const page = await section();
  buttons(page, 'Turn chat on')[0].click();
  await settle();
  assert.match(toasts.value.at(-1).text, /cannot be turned on here/);
});

test('turning chat off asks first and says what stays and what stops', async () => {
  home();
  const page = await section();
  switchOf(page, 'Chat is on').click();
  await settle();
  assert.match(open(page).textContent, /The messages stay kept on the hub, closed/);
  buttons(open(page), 'Turn off')[0].click();
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'PUT').body, { on: false });
});

test('keeping times are whole days from 1 to 365, or the building\'s longest, and a shorter one waits 7 days', async () => {
  home();
  const page = await section();
  const inputs = () => page.all((n) => n.localName === 'input' && n.attributes.type === 'number');
  assert.deepEqual(inputs().map(val), ['365', '90', '30']);
  assert.match(page.textContent, /A shorter time takes away what was sent before the change only 7 days later/);
  const save = () => buttons(page, 'Save')[0];
  assert.equal(off(save()), true);
  inputs()[0].fire('input', { target: { value: '366' } });
  await settle();
  assert.match(page.textContent, /Whole days, from 1 to 365\./);
  assert.equal(off(save()), true);
  inputs()[0].fire('input', { target: { value: '0' } });
  await settle();
  assert.equal(off(save()), true);
  inputs()[0].fire('input', { target: { value: '90' } });
  await settle();
  assert.equal(off(save()), false);
  save().click();
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'PUT').body, { on: true, keep: { messages: 90, people_pictures: 90, home_pictures: 30 } });
  assert.equal(settings.keepOk({ messages: 1, people_pictures: 365, home_pictures: 30 }), true);
  assert.equal(settings.keepOk({ messages: 1.5, people_pictures: 365, home_pictures: 30 }), false);
  assert.equal(settings.keepOk({ messages: 300, people_pictures: 30, home_pictures: 30 }, 200), false);
});

test('erasing all of the home\'s chat says what it removes and that the switch stays, waits for the typed word, and a coming erase can be taken back', async () => {
  home();
  const page = await section();
  buttons(page, 'Erase all of the home\'s chat')[0].click();
  await settle();
  const ask = open(page);
  assert.match(ask.textContent, /Every conversation, its messages and its pictures are erased, for everyone/);
  assert.match(ask.textContent, /It takes effect in 7 days\. Every member is told at once and can save theirs until then/);
  assert.match(ask.textContent, /Chat stays on: the home starts anew at once, with Family and its first message\./);
  const erase = () => buttons(open(page), 'Erase all of the home\'s chat')[0];
  assert.equal(off(erase()), true);
  const word = open(page).all((n) => n.localName === 'input')[0];
  word.fire('input', { target: { value: 'eras' } });
  await settle();
  assert.equal(off(erase()), true);
  word.fire('input', { target: { value: ' Erase ' } });
  await settle();
  erase().click();
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'POST'), { method: 'POST', path: '/chat/erase', body: undefined });
  assert.match(page.textContent, /All of the home's chat is erased on/);
  buttons(page, 'Take it back')[0].click();
  await settle();
  assert.equal(requests.at(-1).method, 'DELETE');
  assert.equal(requests.at(-1).path, '/chat/erase');
  assert.equal(settings.eraseConfirmed('ERASE'), true);
  assert.equal(settings.eraseConfirmed('delete'), false);
});

test('with chat off, erasing says nothing is left', async () => {
  setChat(false);
  home({ on: false, kept: true });
  const page = await section();
  buttons(page, 'Erase all of the home\'s chat')[0].click();
  await settle();
  assert.match(open(page).textContent, /Chat stays off: nothing of it is left\./);
});

test('a person\'s own chat settings are theirs alone: marks and the outside channel, read and changed only for the signed-in person', async () => {
  asAdmin(false);
  const devices = live.devices;
  devices.value = [{ id: 'd_tg', name: 'Telegram', parts: [{ id: 'amy', name: 'Amy', capabilities: [{ capability: 'messaging' }] }], place: undefined }];
  home({ channels: [{ device: 'd_tg', part: 'amy' }] });
  const page = await section();
  assert.match(page.textContent, /When this is off, you do not see this of others either\./);
  assert.match(page.textContent, /never the words/);
  // Nobody else's settings are asked for, and someone who may not administer has no switch.
  assert.deepEqual([...new Set(requests.filter((r) => r.path.startsWith('/people/')).map((r) => r.path))].sort(), ['/people/u_amy/channels', '/people/u_amy/chat']);
  assert.equal(page.textContent.includes('Chat is on'), false);
  assert.equal(page.textContent.includes('How long chat keeps'), false);
  switchOf(page, 'Show others when I am writing').click();
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'PATCH'), { method: 'PATCH', path: '/people/u_amy/chat', body: { show_marks: false } });
  const select = page.all((n) => n.localName === 'select')[0];
  select.fire('change', { target: { value: 'd_tg/amy' } });
  await settle();
  assert.deepEqual(requests.filter((r) => r.method === 'PATCH').at(-1).body, { channel: { device: 'd_tg', part: 'amy' } });
  select.fire('change', { target: { value: '' } });
  await settle();
  assert.deepEqual(requests.filter((r) => r.method === 'PATCH').at(-1).body, { channel: null });
});

test('a person chooses how their conversations look, Bubbles or Standard, each with a small drawing made of styles; it is saved as theirs and drawn at once', async () => {
  asAdmin(false);
  home();
  const page = await section();
  assert.match(page.textContent, /How your conversations look/);
  assert.match(page.textContent, /The same on every device of yours\./);
  const radios = page.all((n) => n.localName === 'input' && n.attributes.type === 'radio');
  assert.deepEqual(
    radios.map((r) => r.attributes.value),
    ['bubbles', 'standard'],
  );
  // Bubbles until they choose, Standard one choice away.
  const on = (n) => n.checked === true || n.attributes.checked === 'true';
  assert.deepEqual(radios.map(on), [true, false]);
  // Each drawn small with styles alone (no picture), hidden from a screen reader, which reads the name and its words.
  const drawings = page.all((n) => n.is('chat-view-draw'));
  assert.deepEqual(
    drawings.map((d) => [d.attributes['aria-hidden'], d.all((n) => n.localName === 'img').length]),
    [
      ['true', 0],
      ['true', 0],
    ],
  );
  assert.match(page.textContent, /Each message a row across the page, with its writer and time/);
  assert.match(page.textContent, /Each message as wide as its words, yours on the right/);
  radios[1].fire('change');
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'PATCH'), { method: 'PATCH', path: '/people/u_amy/chat', body: { view: 'standard' } });
  assert.deepEqual(page.all((n) => n.localName === 'input' && n.attributes.type === 'radio').map(on), [false, true]);
  // Chat's pages draw it at once: a card shown now is in Standard.
  assert.equal(api.own.value.s.view, 'standard');
  const shownNow = await shown('cv_fam', header('cv_fam', 1), [msg(1)]);
  assert.equal(shownNow.all((n) => n.is('chat-list'))[0].is('is-bubbles'), false);
});

test('a person who chose Standard sees it chosen, and choosing Bubbles again sends bubbles and is drawn so, though the core leaves it out', async () => {
  asAdmin(false);
  home({ mine: { show_marks: true, view: 'standard' } });
  const page = await section();
  const radios = () => page.all((n) => n.localName === 'input' && n.attributes.type === 'radio');
  const on = (n) => n.checked === true || n.attributes.checked === 'true';
  assert.deepEqual(
    radios().map((r) => [r.attributes.value, on(r)]),
    [
      ['bubbles', false],
      ['standard', true],
    ],
  );
  radios()[0].fire('change');
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'PATCH'), { method: 'PATCH', path: '/people/u_amy/chat', body: { view: 'bubbles' } });
  // The core's answer leaves Bubbles out: still Bubbles, here and on chat's pages.
  assert.deepEqual(api.own.value.s, { show_marks: true });
  assert.deepEqual(radios().map(on), [true, false]);
  assert.equal(api.viewOf('u_amy'), 'bubbles');
  const shownNow = await shown('cv_fam', header('cv_fam', 1), [msg(1)]);
  assert.ok(shownNow.all((n) => n.is('chat-list'))[0].is('is-bubbles'));
});

test('a Chat card and a wall panel draw the signed-in person\'s own view', async () => {
  api.own.value = { id: 'u_amy', s: { show_marks: true, view: 'bubbles' } };
  const page = await shown('cv_fam', header('cv_fam', 2), [msg(1), msg(2, { author: { kind: 'person', id: 'u_amy' } })]);
  assert.ok(page.all((n) => n.is('chat-list'))[0].is('is-bubbles'));
  assert.ok(items(page)[1].is('is-mine'));
  // With the lines between days, as on the conversation's page: one for the day of both, before them.
  const list = page.all((n) => n.is('chat-list'))[0];
  assert.equal(list.all((n) => n.is('chat-day')).length, 1);
  assert.ok(list.childNodes.filter((n) => n.nodeType === 1)[0].is('chat-day'));
  onPanel(true);
  const wall = await shown('cv_fam', header('cv_fam', 2), [msg(1)]);
  assert.ok(wall.all((n) => n.is('chat-list'))[0].is('is-bubbles'));
  api.own.value = { id: 'u_amy', s: { show_marks: true, view: 'standard' } };
  await settle();
  assert.equal(wall.all((n) => n.is('chat-list'))[0].is('is-bubbles'), false);
  // A person who never chose: Bubbles on the wall panel too, before their settings came and after.
  api.own.value = { id: 'u_amy', s: { show_marks: true } };
  await settle();
  assert.ok(wall.all((n) => n.is('chat-list'))[0].is('is-bubbles'));
  api.own.value = undefined;
  await settle();
  assert.ok(wall.all((n) => n.is('chat-list'))[0].is('is-bubbles'));
});

test('with chat off a person saves their conversations and erases their messages while the home keeps chat, and sees a coming erase; else nothing of chat', async () => {
  setChat(false);
  asAdmin(false);
  home({ on: false, kept: true, erase: { at: '2026-12-01T10:00:00.000Z', by: 'u_mum', asked: AT } });
  const page = await section();
  assert.equal(buttons(page, 'Save my conversations').length, 1);
  assert.match(page.textContent, /All of the home's chat is erased on/);
  // Someone who may not administer cannot take it back.
  assert.equal(buttons(page, 'Take it back').length, 0);
  assert.equal(page.textContent.includes('Show others when I am writing'), false);
  buttons(page, 'Erase my messages')[0].click();
  await settle();
  assert.match(open(page).textContent, /with the home's messages that hold your words and those sent at a wall panel on your sign-in/);
  buttons(open(page), 'Erase my messages')[0].click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'DELETE', path: '/chat/mine', body: undefined });
  // The home's settings say it keeps a chat file (ChatSettings.kept): saving and erasing one's own, with no erase coming.
  home({ on: false, kept: true });
  const keeps = await section();
  assert.equal(buttons(keeps, 'Save my conversations').length, 1);
  // A home that keeps no chat: only that it is off, whatever conversations are listed.
  home({ on: false });
  const none = await section();
  assert.equal(none.textContent.includes('Save my conversations'), false);
  assert.match(none.textContent, /An administrator of the home turns it on here\./);
});

test("saving all of one's conversations hands the file over once whole, says what the hub answers while another saving runs, and fails when it stops before it is whole; never at a wall panel", async () => {
  const saving = await load('/src/chat/Saving.ts');
  const toasts = (await load('/src/state/toasts.ts')).toasts;
  const said = () => toasts.value.filter((x) => x.key === 'chat-save').map((x) => x.text);
  const files = [];
  const clicked = [];
  const revoked = [];
  const { createObjectURL, revokeObjectURL } = URL;
  const { createElement } = document;
  URL.createObjectURL = (b) => (files.push(b), `blob:${files.length}`);
  URL.revokeObjectURL = (u) => revoked.push(u);
  document.createElement = (n) => {
    const e = createElement(n);
    if (n === 'a') e.click = () => clicked.push(e.download);
    return e;
  };
  let busy = 0;
  let cut = false;
  let big = false;
  answers((method, path) => {
    if (path !== '/chat/export') return {};
    if (busy > 0) {
      busy--;
      return { refusedWith: 429, error: { code: 'limit_reached', message: 'chat_export', limit: 'chat_export', retry_after_s: 5 } };
    }
    const body = new ReadableStream({
      start(c) {
        if (big) {
          for (let i = 0; i < 3; i++) c.enqueue(new Uint8Array(saving.LOOSE_MAX / 2));
          return c.close();
        }
        c.enqueue(new Uint8Array([80, 75, 3, 4]));
        if (cut) c.error(new Error('the hub ended the download'));
        else {
          c.enqueue(new Uint8Array(6));
          c.close();
        }
      },
    });
    return new Response(body, { status: 200, headers: { 'Content-Type': 'application/zip', 'Content-Disposition': 'attachment; filename="homesm-chat-2026-11-25.zip"' } });
  });
  const waits = [];
  const wait = (ms) => (waits.push([ms, said().at(-1)]), Promise.resolve());
  try {
    // Another saving runs on the hub twice: said, and asked again after the time the hub gave.
    busy = 2;
    assert.equal(await saving.save('/api/v1/chat/export', wait), true);
    assert.deepEqual(waits.slice(0, 2), [
      [5000, 'Another saving is being made on the hub. Trying again in 5 seconds.'],
      [5000, 'Another saving is being made on the hub. Trying again in 5 seconds.'],
    ]);
    // The file's address is let go a minute after it was handed over, through the same wait.
    assert.equal(waits.length, 3);
    assert.equal(waits[2][0], 60_000);
    assert.match(waits[2][1], /^Saved \(.+\): the file is in your downloads\.$/);
    assert.deepEqual(revoked, ['blob:1']);
    // Handed over once whole, by the hub's name for it.
    assert.deepEqual(clicked, ['homesm-chat-2026-11-25.zip']);
    assert.equal(files[0].size, 10);
    assert.equal(files[0].type, 'application/zip');
    assert.match(said().at(-1), /^Saved \(.+\): the file is in your downloads\.$/);
    // It stops before the file is whole: said, and nothing handed over.
    cut = true;
    assert.equal(await saving.save('/api/v1/chat/export', wait), false);
    assert.equal(clicked.length, 1);
    assert.equal(said().at(-1), 'The saving stopped before the file was whole, so nothing was saved.');
    assert.equal(toasts.value.find((x) => x.key === 'chat-save').actions[0].label, 'Try again');
    // A large file: its pieces join the file in the browser's store as they come, never more than LOOSE_MAX of them loose in the page.
    cut = false;
    big = true;
    const { Blob: B } = globalThis;
    const loose = [];
    globalThis.Blob = class extends B {
      constructor(parts = [], o) {
        super(parts, o);
        loose.push(parts.filter((p) => !(p instanceof B)).reduce((n, p) => n + p.byteLength, 0));
      }
    };
    try {
      assert.equal(await saving.save('/api/v1/chat/export', wait), true);
    } finally {
      globalThis.Blob = B;
      big = false;
    }
    assert.equal(clicked.length, 2);
    assert.equal(files.at(-1).size, 3 * (saving.LOOSE_MAX / 2));
    assert.ok(loose.length >= 2 && Math.max(...loose) <= saving.LOOSE_MAX, String(loose));
    // Still busy after every try: left to the person.
    cut = false;
    busy = 99;
    waits.length = 0;
    assert.equal(await saving.save('/api/v1/chat/export', wait), false);
    assert.equal(waits.length, saving.SAVE_TRIES - 1);
    assert.equal(said().at(-1), 'Another saving is still being made on the hub. Try again in a minute.');
    // Another refusal is said in words.
    busy = 0;
    answers((method, path) => (path === '/chat/conversations/cv_x/export' ? refused(404, 'not_member') : {}));
    assert.equal(await saving.save('/api/v1/chat/conversations/cv_x/export', wait), false);
    assert.match(said().at(-1), /^It could not be saved: /);
    // A sign-in that ended leads to signing in, as every request does.
    const client = await load('/src/api/client.ts');
    let ended = 0;
    client.whenUnauthorized(() => ended++);
    answers((method, path) => (path === '/chat/export' ? refused(401, 'unauthorized') : {}));
    try {
      assert.equal(await saving.save('/api/v1/chat/export', wait), false);
      assert.equal(ended, 1);
    } finally {
      client.whenUnauthorized(() => {});
    }
    // At a wall panel nothing is saved, and Settings › Chat does not offer it.
    onPanel('1234');
    requests.length = 0;
    assert.equal(await saving.save('/api/v1/chat/export', wait), false);
    assert.equal(requests.length, 0);
    home({ on: true });
    const page = await section();
    assert.equal(buttons(page, 'Save my conversations').length, 0);
    offPanel();
    const off = await section();
    assert.equal(buttons(off, 'Save my conversations').length, 1);
  } finally {
    URL.createObjectURL = createObjectURL;
    URL.revokeObjectURL = revokeObjectURL;
    document.createElement = createElement;
    offPanel();
  }
});

test("a failed reading of the person's outside channels is said, with Try again, not taken for none chosen", async () => {
  setChat(true);
  asAdmin(false);
  live.devices.value = [{ id: 'd_tg', name: 'Telegram', parts: [{ id: 'amy', name: 'Amy', capabilities: [{ capability: 'messaging' }] }], place: undefined }];
  let fails = true;
  answers((method, path) => {
    if (path === '/people/u_amy/channels') return fails ? refused(503, 'internal') : { channels: [{ device: 'd_tg', part: 'amy' }] };
    if (path === '/chat') return { on: true, epoch: E, keep: { messages: 365, people_pictures: 90, home_pictures: 30 } };
    if (path === '/people/u_amy/chat') return { show_marks: true };
    return {};
  });
  const page = await section();
  assert.match(page.textContent, /Your outside channels could not be read, so they are not shown here/);
  assert.doesNotMatch(page.textContent, /None of your outside channels is chosen yet/);
  fails = false;
  buttons(page, 'Try again')[0].click();
  await settle();
  assert.doesNotMatch(page.textContent, /could not be read/);
  const select = page.all((n) => n.localName === 'select')[0];
  assert.ok(select.all((n) => n.localName === 'option').some((o) => o.attributes.value === 'd_tg/amy'), 'the channel is offered');
});

test('a coming erase that could not be read is said, with Try again, not taken for none', async () => {
  setChat(false);
  asAdmin(false);
  let fails = true;
  answers((method, path) => {
    if (path === '/chat/erase') return fails ? refused(500, 'internal') : { at: '2026-12-01T10:00:00.000Z', by: 'u_mum', asked: AT };
    if (path === '/chat') return { on: false, kept: true };
    return {};
  });
  const page = await section();
  assert.match(page.textContent, /Whether all of the home's chat is to be erased could not be read, so it is not shown here/);
  fails = false;
  buttons(page, 'Try again')[0].click();
  await settle();
  assert.match(page.textContent, /All of the home's chat is erased on/);
  assert.doesNotMatch(page.textContent, /could not be read/);
  // An administrator who tries again sees no "Erase all" while it is read: nothing is shown as if none were coming.
  asAdmin(true);
  let go;
  const held = new Promise((r) => (go = r));
  let answer = () => refused(500, 'internal');
  answers((method, path) => (path === '/chat/erase' ? answer() : path === '/chat' ? { on: false, kept: true } : {}));
  const admin = await section();
  assert.match(admin.textContent, /could not be read/);
  answer = () => held.then(() => ({ at: '2026-12-01T10:00:00.000Z', by: 'u_mum', asked: AT }));
  buttons(admin, 'Try again')[0].click();
  await settle();
  assert.equal(buttons(admin, "Erase all of the home's chat").length, 0);
  go();
  await settle();
  assert.match(admin.textContent, /All of the home's chat is erased on/);
  asAdmin(false);
});

test('restoring one home says what becomes of its chat as the check gives it: kept, restored or none; moving away waits while it keeps chat', async () => {
  const moving = await load('/src/pages/settings/Moving.tsx');
  const check = (chat) => ({
    backup: 'b_1',
    created: AT,
    home: { id: 'p_home', name: 'Home' },
    here: true,
    fixtures_only: false,
    places: { back: 2, removed: 0 },
    devices: [],
    documents: { back: 1, removed: 0 },
    screens: 1,
    helpers: 0,
    lists: 0,
    ...(chat ? { chat } : {}),
  });
  const said = async (chat) => {
    answers((method, path) => (path === '/system/backups/b_1/homes' ? { created: AT, installation: 'this', homes: [{ id: 'p_home', name: 'Home', devices: 0, here: true }] } : path === '/system/backups/b_1/homes/p_home' ? check(chat) : {}));
    const page = await draw(h(moving.RestoreHomeDialog, { backup: 'b_1', onClose: () => undefined }));
    await settle();
    buttons(page, 'Choose')[0].click();
    await settle();
    return page.textContent;
  };
  assert.match(await said('kept'), /Chat stays as it is here\. Whoever is not a person or group of the home as restored, or whom its restored rights forbid, is taken out of its conversations\./);
  assert.match(await said('restored'), /Chat comes back from the backup, with the messages removed since\. Its members are told, and their pages load it anew\./);
  assert.match(await said('none'), /No chat comes back with it\./);
  // Left out is none.
  assert.match(await said(undefined), /No chat comes back with it\./);
  // Moving a home away while it keeps chat: said, and the run is not offered.
  const away = (chat) => ({ home: 'p_home', name: 'Home', devices: [], documents: 0, screens: 0, lists: 0, history: 0, tokens: 0, people: 0, chat });
  for (const keeps of [true, false]) {
    answers((method, path) => (path === '/installation/homes/p_home/move-away' ? away(keeps) : {}));
    const page = await draw(h(moving.MoveAwayDialog, { home: { id: 'p_home', name: 'Home' }, onClose: () => undefined, onDone: () => undefined }));
    buttons(page, 'What will be removed?')[0].click();
    await settle();
    assert.equal(/This home keeps chat, which does not move\. Erase its chat first/.test(page.textContent), keeps);
    assert.equal(buttons(page, 'Remove it from this hub').length, keeps ? 0 : 1);
  }
});

// ---------------------------------------------------------------- rights

const G = [
  { id: 'g_hosts', preset: 'hosts', name: null, rights: { home: 'administer' } },
  { id: 'g_inner_circle', preset: 'inner_circle', name: null, rights: { home: 'control' } },
  { id: 'g_young_ones', preset: 'young_ones', name: null, rights: { home: 'control' } },
  { id: 'g_guests', preset: 'guests', name: null, rights: { home: 'none' } },
  { id: 'g_garage', name: 'Garage', rights: { home: 'none' } },
];

test('a ready-made group\'s chat left out is its default, shown as such; Young ones say in words whom children may write with', async () => {
  groups.groups.value = G;
  let r = { home: 'control' };
  const page = await draw(h(() => h(rights.ChatRightsRow, { rights: r, onChange: (x) => (r = x), group: true, preset: 'young_ones', name: 'Young ones' })));
  const select = page.all((n) => n.localName === 'select')[0];
  assert.equal(val(select) ?? '', '');
  assert.match(select.textContent, /As a ready-made group: Full/);
  assert.match(page.textContent, /Children may write with Hosts, Inner circle,? and Young ones, and with the home's administrators\./);
  // Sets nothing: an empty object, which on a ready-made group differs from leaving it out.
  select.fire('change', { target: { value: 'unset' } });
  assert.deepEqual(r.chat, {});
  select.fire('change', { target: { value: 'invited' } });
  assert.deepEqual(r.chat, { level: 'invited', with: ['g_hosts', 'g_inner_circle', 'g_young_ones'] });
  select.fire('change', { target: { value: '' } });
  assert.equal('chat' in r, false);
  assert.deepEqual(rights.chatOf({ home: 'none' }, 'guests'), { level: 'invited' });
  assert.equal(rights.chatOf({ home: 'none' }, undefined), undefined);
});

test('"May write with" is a limit: empty leaves only the home\'s administrators, a removed group shows as such, and nothing shows with chat off', async () => {
  groups.groups.value = G;
  let r = { home: 'control' };
  const draw1 = () => draw(h(rights.ChatRightsRow, { rights: r, onChange: (x) => (r = x), name: 'Ted' }));
  let page = await draw1();
  // A person's own: left out sets nothing, and there is no ready-made default.
  assert.match(page.all((n) => n.localName === 'select')[0].textContent, /^Sets nothing/);
  page.all((n) => n.is('switch-row') && n.textContent.includes('Limit whom they may talk with'))[0].all((n) => n.attributes.role === 'switch')[0].click();
  assert.deepEqual(r.chat, { with: [] });
  page = await draw1();
  assert.match(page.textContent, /Ted may write only with the home's administrators\./);
  page.all((n) => n.is('switch-row') && n.textContent.includes('May write with Garage'))[0].all((n) => n.attributes.role === 'switch')[0].click();
  assert.deepEqual(r.chat, { with: ['g_garage'] });
  r = { home: 'control', chat: { level: 'full', with: ['g_garage', 'g_gone'] } };
  page = await draw1();
  assert.match(page.textContent, /Ted may write with Garage and A removed group, and with the home's administrators\./);
  buttons(page, 'Remove')[0].click();
  assert.deepEqual(r.chat, { level: 'full', with: ['g_garage'] });
  // The limit lifted: no list at all.
  page.all((n) => n.is('switch-row') && n.textContent.includes('Limit whom'))[0].all((n) => n.attributes.role === 'switch')[0].click();
  assert.deepEqual(r.chat, { level: 'full' });
  setChat(false);
  page = await draw1();
  assert.equal(page.textContent, '');
});

test('what a person may do shows chat\'s level, who gives it and whom they may write with, while chat is on', async () => {
  const person = await load('/src/people/PersonPage.tsx');
  groups.groups.value = G;
  const ted = { id: 'u_ted', name: 'Ted', role: 'resident', groups: ['g_young_ones'], rights: { home: 'none' }, effective: { home: 'control', chat: { level: 'full', with: ['g_hosts', 'g_inner_circle', 'g_young_ones'] } } };
  const page = await draw(h(person.WhyCard, { p: ted, inGroups: [G[2]] }));
  assert.match(page.textContent, /Chat: Full/);
  assert.match(page.textContent, /Young ones/);
  assert.match(page.textContent, /Ted may write with Hosts, Inner circle,? and Young ones, and with the home's administrators\./);
  // Not set: the core's own, said as such.
  const guest = { id: 'u_g', name: 'Gil', role: 'visitor', groups: ['g_garage'], rights: { home: 'none' }, effective: { home: 'control', chat: { level: 'invited' } } };
  const g2 = await draw(h(person.WhyCard, { p: guest, inGroups: [G[4]] }));
  assert.match(g2.textContent, /Chat: When added/);
  assert.match(g2.textContent, /Not set: Full for someone who lives here, otherwise When added\./);
  // Nobody set a level: it is left out, and chat's own check gives Full to who lives here, When added to anyone else.
  for (const [role, inGroups, level] of [['resident', [], 'Full'], ['visitor', [G[4]], 'When added']]) {
    const p = { id: 'u_n', name: 'Nia', ...(role ? { role } : {}), groups: inGroups.map((g) => g.id), rights: { home: 'none' }, effective: { home: 'control', chat: {} } };
    const shown = await draw(h(person.WhyCard, { p, inGroups }));
    assert.match(shown.textContent, new RegExp(`Chat: ${level}`), String(role));
    assert.match(shown.textContent, /Not set: Full for someone who lives here/);
  }
  const none = await draw(h(person.WhyCard, { p: { id: 'u_n', name: 'Nia', role: 'resident', groups: [], rights: { home: 'none' }, effective: { home: 'control' } }, inGroups: [] }));
  assert.match(none.textContent, /Chat: Full/);
  setChat(false);
  const off = await draw(h(person.WhyCard, { p: ted, inGroups: [G[2]] }));
  assert.equal(off.textContent.includes('Chat:'), false);
});

test('what a person may do in the other homes of the installation is said without names this home does not know', async () => {
  const person = await load('/src/people/PersonPage.tsx');
  const { session } = await load('/src/state/system.ts');
  const { places } = await load('/src/state/live.ts');
  const before = [session.value, places.value];
  places.value = [{ id: 'p_here', name: 'Kitchen', type: 'room' }];
  const vera = { id: 'u_vera', name: 'Vera', role: 'visitor', groups: [], rights: { home: 'none', places: { p_here: 'see', p_flat: 'administer' }, devices: { d_there: 'control' } }, effective: { home: 'none' } };
  session.value = { ...before[0], homes: 2 };
  const page = await draw(h(person.WhyCard, { p: vera, inGroups: [] }));
  assert.match(page.textContent, /Kitchen: See/);
  assert.equal(page.textContent.split('Rooms and devices in other homes').length, 2, 'once for both');
  assert.doesNotMatch(page.textContent, /p_flat|d_there/);
  [session.value, places.value] = before;
});

test('removing a person while chat is on asks whether their messages stay or go, and says it leaves them no time to save theirs', async () => {
  const person = await load('/src/people/PersonPage.tsx');
  let chosen;
  const page = await draw(h(person.RemoveDialog, { name: 'Ted', onClose: () => undefined, onRemove: (m) => (chosen = m) }));
  assert.match(page.textContent, /A removal at once leaves Ted no time to save theirs\./);
  assert.match(page.textContent, /Their messages stay under their name, marked as no longer here\./);
  buttons(page, 'Go')[0].click();
  await settle();
  assert.match(page.textContent, /Their messages are erased, with the home's messages that hold their words\./);
  buttons(page, 'Remove')[0].click();
  assert.equal(chosen, 'go');
});

test('the person page sends the choice: with chat on, "Go" removes with chat_messages=go and "Stay" as before; with chat off it asks so while the home keeps a chat file, else as before', async () => {
  const person = await load('/src/people/PersonPage.tsx');
  groups.groups.value = G;
  const ted = { id: 'u_ted', name: 'Ted', role: 'resident', groups: [], rights: { home: 'control' }, effective: { home: 'control', chat: { level: 'full' } } };
  const amy = { id: 'u_amy', name: 'Amy', role: 'resident', groups: ['g_hosts'], rights: { home: 'none' }, effective: { home: 'administer', chat: { level: 'full' } } };
  let homeChat = { on: false };
  answers((method, path) => {
    if (method === 'GET' && path === '/chat') return homeChat;
    if (method === 'GET' && path === '/people/u_ted') return ted;
    if (method === 'GET' && path === '/people') return [amy, ted];
    if (method === 'GET' && path === '/people/groups') return G;
    if (method === 'GET' && path === '/presence') return { people: [] };
    if (method === 'GET' && path.startsWith('/automation/')) return [];
    if (method === 'GET' && path === '/people/u_ted/commands') return { commands: [] };
    if (method === 'GET' && path === '/people/u_ted/channels') return { channels: [] };
    if (method === 'GET' && path === '/people/u_ted/presence') return refused(404, 'not_found');
    if (method === 'GET' && (path === '/zones' || path.endsWith('/screen'))) return [];
    // What the page reads over HTTP when the event connection is slow to answer: lists, never objects.
    if (method === 'GET' && ['/devices', '/places', '/modules'].includes(path)) return [];
    if (method === 'DELETE') return {};
    return {};
  });
  const removing = async (choice) => {
    requests.length = 0;
    const page = await draw(h('div', null, h(person.PersonPage, { params: { id: 'u_ted' } }), h(dialog.ConfirmHost, {})));
    await settle();
    buttons(page, 'Remove Ted')[0].click();
    await settle();
    if (choice) buttons(open(page), choice === 'go' ? 'Go' : 'Stay')[0].click();
    await settle();
    const words = open(page).textContent;
    buttons(open(page), 'Remove')[0].click();
    await settle();
    return { sent: requests.filter((r) => r.method === 'DELETE').map((r) => r.path), asked: /no time to save theirs/.test(words) };
  };
  assert.deepEqual(await removing('go'), { sent: ['/people/u_ted?chat_messages=go'], asked: true });
  assert.deepEqual(await removing('stay'), { sent: ['/people/u_ted'], asked: true });
  // With chat off in a home that never kept a chat file it asks as before chat, and the messages stay (the route's default).
  setChat(false);
  assert.deepEqual(await removing(), { sent: ['/people/u_ted'], asked: false });
  // With chat off while the home keeps a chat file (ChatSettings.kept), it asks what becomes of them.
  homeChat = { on: false, kept: true };
  assert.deepEqual(await removing('go'), { sent: ['/people/u_ted?chat_messages=go'], asked: true });
  // When the home's chat settings cannot be read, it asks too: Stay is the default.
  homeChat = refused(500, 'internal');
  assert.deepEqual(await removing('stay'), { sent: ['/people/u_ted'], asked: true });
  // In a household of more than one home it always asks, since the choice holds in every home and this one keeps none; Stay is the default.
  homeChat = { on: false };
  const before = system.session.value;
  try {
    system.session.value = { ...before, homes: 2 };
    assert.deepEqual(await removing(), { sent: ['/people/u_ted'], asked: true });
    assert.deepEqual(await removing('go'), { sent: ['/people/u_ted?chat_messages=go'], asked: true });
    // In a building it holds in the request's home only: asked as that home's chat says.
    system.session.value = { ...before, homes: 2, use: 'building' };
    assert.deepEqual(await removing(), { sent: ['/people/u_ted'], asked: false });
  } finally {
    system.session.value = before;
  }
});

test("removing a home that keeps chat says why it is not removed, and a flat's move-out says that its chat is erased with its pictures while its members may save theirs", async () => {
  const { HomesHere } = await load('/src/pages/settings/HomesHere.tsx');
  const { MoveOutDialog } = await load('/src/pages/MoveOut.tsx');
  const toasts = (await load('/src/state/toasts.ts')).toasts;
  asAdmin(true);
  const homes = [
    { id: 'p_home', name: 'Home', first: true, devices: 0 },
    { id: 'p_cottage', name: 'Cottage', devices: 0 },
  ];
  let refusal = { refusedWith: 409, error: { code: 'conflict', message: 'erase its chat first', field: '/chat' } };
  answers((method, path) => {
    if (method === 'GET' && path === '/installation') return { homes };
    if (method === 'DELETE' && path === '/installation/homes/p_cottage') return refusal;
    return {};
  });
  const removeIt = async () => {
    toasts.value = [];
    const page = await draw(h('div', null, h(HomesHere, {}), h(dialog.ConfirmHost, {})));
    page.all((n) => n.localName === 'button' && n.attributes['aria-label'] === 'Remove Cottage?')[0].click();
    await settle();
    buttons(open(page), 'Remove')[0].click();
    await settle();
    return toasts.value.map((x) => x.text).join(' ');
  };
  assert.equal(await removeIt(), 'Cottage keeps chat, so it is not removed yet. Erase its chat first, on its Settings › Chat: every member is told and has 7 days to save theirs. Then remove it here.');
  // Another conflict says its own words.
  refusal = { refusedWith: 409, error: { code: 'conflict', message: 'the first home is never removed' } };
  assert.doesNotMatch(await removeIt(), /keeps chat/);
  asAdmin(false);
  // The move-out's check: the flat keeps a chat file (MoveOut.chat), or not.
  const check = (chat) => ({ home: 'p_flat', people: [{ id: 'u_ted', name: 'Ted', stays: false }], documents: 1, screens: 1, lists: 0, history: 3, devices: [], ...(chat ? { chat: true } : {}) });
  for (const chat of [true, false]) {
    answers((method, path) => (method === 'GET' && path.includes('move-out') ? check(chat) : {}));
    const page = await draw(h(MoveOutDialog, { home: 'p_flat', name: 'Flat 2', onClose: () => {}, onDone: () => {} }));
    assert.equal(page.textContent.includes('Its chat is erased with its pictures. Its members are told, and can save theirs until it moves out.'), chat);
  }
});
