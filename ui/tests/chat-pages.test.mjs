// Chat's pages (src/chat/Pages.tsx and what it draws; docs/development/
// ui.md, "Chat"): the list with Family first, its unread numbers and marks,
// New conversation, the first-time words; a conversation's messages drawn
// from their parts, in the order of their places with what waits below them,
// its states, marks and accessibility; the writing field; the menu of a
// message; and "Who reads this". The routes are answered by fixtures, the
// topics by frames a test says on the socket, as the core would.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { answers, done, draw, load, openNewest, refused, requests, settle, sockets } from './harness.mjs';

// The browser's local storage, kept for the test.
const kept = new Map();
globalThis.localStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, String(v)), removeItem: (k) => kept.delete(k) };

const E = 'k3m9q2rt7a4x';
const AT = '2026-11-24T08:00:00.000Z';
const socket = () => sockets.at(-1);
const tick = () => new Promise((r) => setImmediate(r));
let words, store, system, live, toasts, writer, actions, pages, list, fresh, faces, conversation, who, dialog, homeRow, api;
/** The signed-in person's view, as their own chat settings hold it (src/chat/api.ts). */
const setView = (view) => (api.own.value = { id: 'u_amy', s: { show_marks: true, ...(view ? { view } : {}) } });
/** chat.css, and the declarations of the rules whose selectors name exactly `sel`. */
const CSS = readFileSync(new URL('../src/chat/chat.css', import.meta.url), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const rule = (sel) =>
  CSS.split('}')
    .map((b) => b.split('{'))
    .filter((b) => b.length === 2 && b[0].split(',').map((s) => s.trim()).includes(sel))
    .map((b) => b[1])
    .join(';');

const people = [
  { id: 'u_amy', name: 'Amy', colour: 'teal', admin: true },
  { id: 'u_bob', name: 'Bob', colour: 'amber' },
  { id: 'u_ted', name: 'Ted', colour: 'blue' },
];
const header = (id, seq, extra = {}) => ({
  id,
  kind: 'group',
  scope: 'home',
  name: 'Trip',
  members: [{ kind: 'person', id: 'u_amy', role: 'admin' }, { kind: 'person', id: 'u_bob', role: 'member' }, { kind: 'person', id: 'u_ted', role: 'member' }],
  people,
  seq,
  epoch: E,
  expired_before: 0,
  start: 0,
  pins: [],
  mine: { alerts: 'all' },
  ...extra,
});
const text = (s) => [{ kind: 'text', text: s, alt: s }];
const msg = (place, extra = {}) => ({ id: `m_${place}`, place, rev: place, wording: place, at: AT, kind: 'text', author: { kind: 'person', id: 'u_bob' }, parts: text(`m${place}`), ...extra });
/** Opens a conversation as the page does, and has the core answer its topic with this state. */
async function opened(cv, h0, messages, more = false, props = {}) {
  const page = await draw(h(conversation.ConversationPage, { cv, ...props }));
  await tick();
  socket().say({ type: 'state', topic: `chat:${cv}`, data: { epoch: E, conversation: h0, messages, more, expired_before: 0 } });
  await settle();
  return page;
}
const items = (page) => page.all((n) => n.localName === 'li' && (n.is('chat-msg') || n.is('chat-line')));
const button = (page, label) => page.all((n) => n.localName === 'button' && n.textContent.trim() === label)[0];
const field = (page) => page.all((n) => n.localName === 'textarea')[0];
const type = (el, value, caret = value.length) => el.fire('input', { currentTarget: { value, selectionStart: caret } });

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'control' }, chat: true };
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', chat: true });
  toasts = (await load('/src/state/toasts.ts')).toasts;
  words = await load('/src/chat/words.ts');
  store = await load('/src/chat/store.ts');
  writer = await load('/src/chat/Writer.tsx');
  actions = await load('/src/chat/Actions.tsx');
  list = await load('/src/chat/List.tsx');
  fresh = await load('/src/chat/New.tsx');
  faces = await load('/src/chat/Faces.tsx');
  conversation = await load('/src/chat/Conversation.tsx');
  who = await load('/src/chat/Who.tsx');
  pages = await load('/src/chat/Pages.tsx');
  homeRow = await load('/src/chat/HomeRow.tsx');
  dialog = await load('/src/kit/dialog.tsx');
  api = await load('/src/chat/api.ts');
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
  toasts.value = [];
  answers(() => ({}));
  // Bubbles, as a person has it until they choose.
  setView();
});

// ---------------------------------------------------------------- words

test('a mention is only one chosen in the field, a link only an http or https address, and at most 20 mentions', () => {
  const amy = { label: '@Amy', part: { kind: 'person', person: 'u_amy' } };
  const home = { label: '@Home', part: { kind: 'home' } };
  assert.deepEqual(words.partsOf('@Home lights, @Amy and @Bob: see https://example.org/a.', [amy, home]), [
    { kind: 'home' },
    { kind: 'text', text: ' lights, ' },
    { kind: 'person', person: 'u_amy' },
    { kind: 'text', text: ' and @Bob: see ' },
    { kind: 'link', url: 'https://example.org/a' },
    { kind: 'text', text: '.' },
  ]);
  // Another scheme is words; an address inside a word is not one.
  assert.deepEqual(words.partsOf('javascript:alert(1) xhttps://a.b', []), [{ kind: 'text', text: 'javascript:alert(1) xhttps://a.b' }]);
  const many = words.partsOf(Array.from({ length: 25 }, () => '@Amy').join(' '), [amy]);
  assert.equal(many.filter((p) => p.kind === 'person').length, words.MENTIONS_MAX);
  // Back into the field for an edit, with the mentions it holds.
  const back = words.textOf([{ kind: 'home', alt: '@Home' }, { kind: 'text', text: ' hi ' }, { kind: 'link', url: 'http://x.y' }], () => '@Home');
  assert.deepEqual(back, { text: '@Home hi http://x.y', chosen: [{ label: '@Home', part: { kind: 'home' } }] });
  assert.deepEqual(words.atBefore('hi @An', 6), { from: 3, query: 'An' });
  assert.equal(words.atBefore('mail@home', 9), undefined);
});

test('initials take letters only, of the first and the last word that hold one, in every script, wherever a face is drawn', async () => {
  const { initials } = await load('/src/state/presence.ts');
  assert.equal(initials('Nina (babysitter)'), 'NB');
  assert.equal(initials('Amy'), 'A');
  assert.equal(initials('  amy  marija  kovač '), 'AK');
  assert.equal(initials('"Bob" 2nd'), 'BN');
  assert.equal(initials('Mum ❤️'), 'M');
  assert.equal(initials('Олена Петрівна'), 'ОП');
  assert.equal(initials('Ëlla'), 'Ë');
  assert.equal(initials('Éva'), 'É');
  // A name without a letter has none to show.
  assert.equal(initials('42 ❤️'), '?');
  assert.equal(initials(''), '?');
  // The kit's face draws them.
  const { Avatar } = await load('/src/kit/avatar.tsx');
  const face = await draw(h(Avatar, { id: 'u_nina', name: 'Nina (babysitter)', status: false }));
  assert.equal(face.textContent, 'NB');
});

test('"until tomorrow morning" is the next 07:00 in the home\'s time zone, also on the night the clocks move', () => {
  const tz = 'Europe/London';
  // 22:00 there: 07:00 the next day.
  assert.equal(new Date(words.tomorrowMorning(Date.parse('2026-11-24T22:00:00Z'), tz)).toISOString(), '2026-11-25T07:00:00.000Z');
  // 02:00 there: 07:00 the same day.
  assert.equal(new Date(words.tomorrowMorning(Date.parse('2026-11-25T02:00:00Z'), tz)).toISOString(), '2026-11-25T07:00:00.000Z');
  // The night summer time starts: 07:00 is 06:00 UTC.
  assert.equal(new Date(words.tomorrowMorning(Date.parse('2026-03-28T22:00:00Z'), tz)).toISOString(), '2026-03-29T06:00:00.000Z');
  assert.equal(new Date(words.tomorrowMorning(Date.parse('2026-11-24T12:00:00Z'), 'UTC')).toISOString(), '2026-11-25T07:00:00.000Z');
  assert.equal(words.mutedAt(true, 0), true);
  assert.equal(words.mutedAt('2026-11-24T10:00:00Z', Date.parse('2026-11-24T11:00:00Z')), false);
  assert.equal(words.pinDay('2026-11-30'), '2026-11-30');
  assert.equal(words.pinDay('2026-11-30T00:00'), undefined);
});

test('a line begins each day in the home\'s time zone: Today, Yesterday, then the date in the reader\'s language, its year only further back than 300 days', () => {
  const at = Date.parse;
  const now = at('2026-11-25T10:00:00Z');
  const starts = words.dayStarts([at('2026-11-23T09:55:00Z'), at('2026-11-23T21:55:00Z'), at('2026-11-24T08:00:00Z'), at('2026-11-25T00:00:00Z'), at('2026-11-25T09:00:00Z')]);
  assert.deepEqual(starts, [at('2026-11-23T00:00:00Z'), undefined, at('2026-11-24T00:00:00Z'), at('2026-11-25T00:00:00Z'), undefined]);
  assert.equal(words.dayText(starts[3], now), 'Today');
  assert.equal(words.dayText(starts[2], now), 'Yesterday');
  assert.equal(words.dayText(starts[0], now), 'Monday, November 23');
  assert.equal(words.dayText(at('2026-02-01T00:00:00Z'), now), 'Sunday, February 1');
  assert.equal(words.dayText(at('2025-11-20T00:00:00Z'), now), 'Thursday, November 20, 2025');
  // 23:30 and 00:30 UTC are two days in London.
  const lj = 'Europe/London';
  assert.deepEqual(words.dayStarts([at('2026-11-24T23:30:00Z'), at('2026-11-25T00:30:00Z')], lj), [at('2026-11-24T00:00:00Z'), at('2026-11-25T00:00:00Z')]);
  const before = system.system.value;
  system.setSystem({ ...before, time_zone: lj });
  try {
    // The night the clocks go back (a day of 25 hours, 00:30 and 23:30 there) is one day, and so is the night they go forward (23 hours).
    const autumn = words.dayStarts([at('2026-10-24T23:30:00Z'), at('2026-10-25T06:00:00Z'), at('2026-10-25T23:30:00Z'), at('2026-10-26T00:30:00Z')]);
    assert.deepEqual(autumn.map((d) => d !== undefined), [true, false, false, true]);
    assert.equal(words.dayText(autumn[0], at('2026-11-25T11:00:00Z')), 'Sunday, October 25');
    const spring = words.dayStarts([at('2026-03-29T00:30:00Z'), at('2026-03-29T02:30:00Z'), at('2026-03-29T22:30:00Z'), at('2026-03-29T23:30:00Z')]);
    assert.deepEqual(spring.map((d) => d !== undefined), [true, false, false, true]);
    assert.equal(words.dayText(spring[0], at('2026-03-29T13:00:00Z')), 'Today');
    assert.equal(words.dayText(spring[0], at('2026-03-30T13:00:00Z')), 'Yesterday');
    // A day ends exactly at the next midnight there, also those nights: when the page draws Today as Yesterday.
    assert.equal(new Date(words.dayEnd(at('2026-10-24T12:00:00Z'))).toISOString(), '2026-10-24T23:00:00.000Z');
    assert.equal(new Date(words.dayEnd(at('2026-10-25T12:00:00Z'))).toISOString(), '2026-10-26T00:00:00.000Z');
    assert.equal(new Date(words.dayEnd(at('2026-03-28T12:00:00Z'))).toISOString(), '2026-03-29T00:00:00.000Z');
    assert.equal(new Date(words.dayEnd(at('2026-03-29T12:00:00Z'))).toISOString(), '2026-03-29T23:00:00.000Z');
  } finally {
    system.setSystem(before);
  }
  assert.equal(new Date(words.dayEnd(at('2026-11-25T10:00:00Z'))).toISOString(), '2026-11-26T00:00:00.000Z');
});

test('Seen puts each face once, under the last message its mark reached; never the reader, never above 20 people', () => {
  const h0 = header('cv_x', 5, { read: [{ person: 'u_bob', seq: 4 }, { person: 'u_ted', seq: 5 }, { person: 'u_amy', seq: 5 }] });
  const ms = [msg(1), msg(3), msg(5, { removed: { at: AT } })];
  assert.deepEqual([...words.seenUnder(h0, ms, 'u_amy')], [['m_3', ['u_bob', 'u_ted']]]);
  const crowd = Array.from({ length: words.MARKS_MEMBERS_MAX + 1 }, (_, i) => ({ id: `u_p${i}`, name: `P${i}`, colour: 'teal' }));
  assert.equal(words.seenUnder({ ...h0, people: crowd }, ms, 'u_amy').size, 0);
});

test('the system\'s own lines, a value, the home\'s mark and a reaction are said in the reader\'s words', () => {
  const h0 = header('cv_x', 5, { members: [...header('cv_x', 5).members, { kind: 'group', id: 'g_guests', name: 'Guests', role: 'member' }] });
  const line = (system) => words.systemLine({ ...msg(1), kind: 'system', author: { kind: 'home' }, system }, h0, new Map());
  assert.match(line({ event: 'welcome' }), /^This is the chat of the people who live here\./);
  assert.equal(line({ event: 'joined', person: 'u_ted', through: 'g_guests' }), 'Ted joined through Guests');
  assert.equal(line({ event: 'earlier_shown', person: 'u_bob' }), 'Earlier messages were shown to Bob');
  assert.equal(line({ event: 'home_hears', by: 'u_amy', value: 'everything' }), 'Amy let Home hear everything written here');
  // The home added to a group conversation and taken out, with who did it.
  assert.equal(line({ event: 'home_added', by: 'u_amy' }), 'Amy added Home');
  assert.equal(line({ event: 'home_taken_out', by: 'u_bob' }), 'Bob took Home out');
  assert.equal(line({ event: 'something_new' }), 'The conversation changed');
  assert.equal(words.valueText({ kind: 'value', value: { time: '07:30' }, alt: '7:30' }), '7:30 AM');
  assert.equal(words.handledText({ handled: { as: 'done', rule: 'Good night' } }), 'Done: Good night');
  assert.equal(words.handledText({ handled: { as: 'nothing' } }), 'Home has nothing for this');
  assert.equal(words.handledText({ handled: { as: 'later_kind' } }), '');
  // A ready-made group nobody renamed comes with the name null: the lines name it by its preset, in the reader's words.
  const ready = header('cv_x', 5, { members: [...header('cv_x', 5).members, { kind: 'group', id: 'g_young', name: null, preset: 'young_ones', role: 'member' }, { kind: 'group', id: 'g_named', name: 'The kids', preset: 'young_ones', role: 'member' }] });
  const lineIn = (system) => words.systemLine({ ...msg(1), kind: 'system', author: { kind: 'home' }, system }, ready, new Map());
  assert.equal(lineIn({ event: 'joined', person: 'u_ted', through: 'g_young' }), 'Ted joined through Young ones');
  assert.equal(lineIn({ event: 'left', person: 'u_ted', through: 'g_young' }), 'Ted left with Young ones');
  assert.equal(lineIn({ event: 'joined', person: 'u_ted', through: 'g_named' }), 'Ted joined through The kids', 'a renamed one by its own name');
  assert.equal(words.reactionText('❤️', 2), '2 reacted with a heart');
  assert.equal(words.reactionText('🦊', 1), 'One reacted with 🦊');
});

// ---------------------------------------------------------------- the list

test('a face in the list is the person\'s own picture, read with the people where nothing on the page read them before', async () => {
  system.people.value = undefined;
  answers((m, p) => (p === '/people' ? [{ id: 'u_bob', name: 'Bob', picture: 'v1' }] : {}));
  const page = await draw(h(list.ListPage, { now: Date.parse('2026-11-24T12:00:00Z') }));
  await tick();
  socket().say({ type: 'state', topic: 'chats', data: { epoch: E, conversations: [{ id: 'cv_trip', kind: 'group', epoch: E, name: 'Trip', faces: [people[1]], unread: 0 }] } });
  await settle();
  assert.equal(requests.filter((r) => r.path === '/people').length, 1);
  assert.match(page.all((n) => n.localName === 'img')[0]?.attributes.src ?? '', /\/people\/u_bob\/picture/);
  // The signed-in person's own is known with the session, before anyone's.
  const { pictureOf } = await load('/src/state/presence.ts');
  system.people.value = undefined;
  const was = system.session.value;
  system.session.value = { ...was, person: { ...was.person, picture: 'v7' } };
  assert.match(pictureOf(was.person.id) ?? '', /picture.*v7/);
  system.session.value = was;
});

test('the Chat page lists Family first, then by the last message, with unread up to 99+, mentions and muted ones quieter', async () => {
  kept.set('homesm.chat.told.p_home.u_amy', '1');
  answers((m, p) => (p === '/people/u_amy/chat' ? { show_marks: true } : {}));
  const page = await draw(h(list.ListPage, { now: Date.parse('2026-11-24T12:00:00Z') }));
  await tick();
  assert.deepEqual(socket().got.at(-1), { op: 'sub', topics: ['chats'] });
  socket().say({
    type: 'state',
    topic: 'chats',
    data: {
      epoch: E,
      conversations: [
        { id: 'cv_trip', kind: 'group', epoch: E, name: 'Trip', last: { at: '2026-11-24T11:00:00Z', author: { kind: 'person', id: 'u_bob' }, line: 'On my way' }, faces: [people[1]], unread: 100, mentions: 2 },
        { id: 'cv_fam', kind: 'home', epoch: E, name: null, last: { at: '2026-11-24T09:00:00Z', author: { kind: 'home' }, line: 'Washing done' }, unread: 0, muted: true },
        { id: 'cv_bob', kind: 'direct', epoch: E, name: null, faces: [people[0], people[1]], last: { at: '2026-11-24T11:30:00Z', author: { kind: 'person', id: 'u_amy' }, line: 'Yes' } },
        // Only its own lines so far ("Ted joined"): no `last`.
        { id: 'cv_quiet', kind: 'group', epoch: E, name: 'Quiet', faces: [people[2]], unread: 0 },
        { id: 'cv_new', kind: 'neighbours', epoch: E, name: 'Street' },
      ],
    },
  });
  await settle();
  // The row Home is first (its own test is below); the conversations follow.
  const [home, ...rows] = page.all((n) => n.is('chat-row'));
  assert.equal(home.attributes.href, '/chat/notifications');
  assert.deepEqual(
    rows.map((r) => r.all((n) => n.is('chat-row-name'))[0].textContent),
    ['FamilyMuted', 'Bob', 'Trip', 'Quiet', 'Street'],
  );
  // A conversation that holds only its own lines is listed after those with a message, with no line and no time, and opens.
  assert.equal(rows[3].all((n) => n.is('chat-row-last'))[0].textContent, '');
  assert.equal(rows[3].all((n) => n.localName === 'time').length, 0);
  assert.equal(rows[3].attributes.href, '/chat/cv_quiet');
  assert.ok(rows[0].is('is-muted'));
  assert.match(rows[2].textContent, /Bob: On my way/);
  assert.match(rows[2].textContent, /99\+/);
  assert.match(rows[2].textContent, /100 unread messages/);
  assert.match(rows[2].textContent, /Mentions you 2 times/);
  assert.match(rows[1].textContent, /You: Yes/);
  // A kind this version does not know is listed by its name and does not open.
  assert.equal(rows[4].localName, 'div');
  assert.match(rows[4].textContent, /cannot be opened in this version/);
  assert.equal(rows[0].attributes.href, '/chat/cv_fam');
});

test('the first time, Chat says where messages are kept and who can read them, until the person says they understand', async () => {
  kept.clear();
  // The person's chat settings as read when chat's part loaded: someone else set their password.
  api.own.value = { id: 'u_amy', s: { show_marks: true, reset: { what: 'password', by: 'u_olivia', by_name: 'Olivia', at: '2026-11-23T19:00:00.000Z' } } };
  const page = await draw(h(list.ListPage, {}));
  assert.match(page.textContent, /Messages are kept on the hub at home\./);
  assert.match(page.textContent, /Administrators cannot open conversations they are not in\./);
  assert.match(page.textContent, /Remote Link or a VPN/);
  assert.match(page.textContent, /Olivia set your password on/);
  const ok = page.all((n) => n.localName === 'button' && n.textContent.includes('I understand'));
  ok[1].click(); // the first-time words (the password's notice comes first)
  await settle();
  assert.equal(kept.get('homesm.chat.told.p_home.u_amy'), '1');
  answers((m, p, b) => (p === '/people/u_amy/chat' && m === 'PATCH' ? { show_marks: true } : {}));
  ok[0].click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'PATCH', path: '/people/u_amy/chat', body: { reset_seen: '2026-11-23T19:00:00.000Z' } });
  assert.doesNotMatch(page.textContent, /Olivia/);
  const again = await draw(h(list.ListPage, {}));
  assert.doesNotMatch(again.textContent, /Messages are kept on the hub/);
});

test('New conversation asks only with whom: one person a direct conversation, more a group, with one key', async () => {
  const contacts = [
    { kind: 'person', id: 'u_bob', name: 'Bob', colour: 'amber' },
    { kind: 'person', id: 'u_mum', name: 'Mum', colour: 'teal', administrator: true },
    { kind: 'group', id: 'g_guests', name: 'Guests', preset: 'guests' },
  ];
  answers((m, p) => (p === '/chat/people' ? contacts : m === 'POST' ? { id: 'cv_made' } : {}));
  const page = await draw(h(fresh.NewConversation, { close: () => {} }));
  assert.match(page.textContent, /With whom\?/);
  assert.doesNotMatch(page.textContent, /Home/);
  // Before anyone is chosen the button reads Start, and does nothing.
  assert.equal(button(page, 'Start').attributes.disabled !== undefined, true);
  assert.doesNotMatch(page.textContent, /Start with/);
  const face = (name) => page.all((n) => n.is('chat-pick-one') && n.textContent.includes(name))[0];
  face('Bob').click();
  await settle();
  assert.equal(face('Bob').attributes['aria-pressed'], 'true');
  button(page, 'Talk with Bob').click();
  await settle();
  const first = requests.at(-1);
  assert.equal(first.method, 'POST');
  assert.equal(first.path, '/chat/conversations');
  assert.equal(first.body.kind, 'direct');
  assert.match(first.body.client_id, /^[0-9a-f]{32}$/);
  assert.deepEqual(first.body.members, [{ kind: 'person', id: 'u_bob' }]);
  face('Guests').click();
  await settle();
  button(page, 'Start with 2').click();
  await settle();
  assert.equal(requests.at(-1).body.kind, 'group');
  assert.deepEqual(requests.at(-1).body.members, [{ kind: 'person', id: 'u_bob' }, { kind: 'group', id: 'g_guests' }]);
  // Tried again from the same sheet: the same key.
  assert.equal(requests.at(-1).body.client_id, first.body.client_id);
  // Someone whose chat is invited is offered only the home's administrators.
  system.session.value = { ...system.session.value, rights: { home: 'control', chat: { level: 'invited' } } };
  const invited = await draw(h(fresh.NewConversation, { close: () => {} }));
  assert.deepEqual(
    invited.all((n) => n.is('chat-pick-name')).map((n) => n.textContent),
    ['Mum'],
  );
  system.session.value = { ...system.session.value, rights: { home: 'control' } };
});

test('a ready-made group nobody renamed (its name null) shows its preset\'s name in the reader\'s language, a renamed one its own name as written', async () => {
  const contacts = [
    { kind: 'group', id: 'g_hosts', name: null, preset: 'hosts' },
    { kind: 'group', id: 'g_young', name: null, preset: 'young_ones' },
    // Renamed to what looks like a preset's id: shown as written, nothing is guessed from it.
    { kind: 'group', id: 'g_guests', name: 'guests', preset: 'guests' },
  ];
  assert.deepEqual(contacts.map(faces.contactName), ['Hosts', 'Young ones', 'guests']);
  answers((m, p) => (p === '/chat/people' ? contacts : m === 'POST' ? { id: 'cv_made' } : {}));
  const page = await draw(h(fresh.NewConversation, { close: () => {} }));
  // "With whom?" leaves Loading… and shows them (the walk in a browser, point 9).
  assert.doesNotMatch(page.textContent, /Loading/);
  assert.deepEqual(page.all((n) => n.is('chat-pick-name')).map((n) => n.textContent), ['Hosts', 'Young ones', 'guests']);
  page.all((n) => n.is('chat-pick-one') && n.textContent.includes('Hosts'))[0].click();
  await settle();
  button(page, 'Start with one').click();
  await settle();
  assert.deepEqual(requests.at(-1).body.members, [{ kind: 'group', id: 'g_hosts' }]);
  assert.equal(requests.at(-1).body.kind, 'group');
});

test('with chat off, or for a person without chat, the pages say so and show nothing of it', async () => {
  system.setSystem({ ...system.system.value, chat: undefined });
  const off = await draw(h(pages.ChatPage, { params: {} }));
  assert.match(off.textContent, /Chat is off in this home\./);
  system.setSystem({ ...system.system.value, chat: true });
  system.session.value = { ...system.session.value, chat: undefined };
  const none = await draw(h(pages.ChatPage, { params: { cv: 'cv_trip' } }));
  assert.match(none.textContent, /not part of what you may use/);
  system.session.value = { ...system.session.value, chat: true };
});

// ---------------------------------------------------------------- a conversation

test('messages are drawn from their parts in the order of their places, and what waits below them until it is stored', async () => {
  const renamed = people.map((p) => (p.id === 'u_bob' ? { ...p, name: 'Robert' } : p));
  const ms = [
    msg(3, { parts: [{ kind: 'person', person: 'u_bob', alt: '@Bob' }, { kind: 'text', text: ' look ', alt: ' look ' }, { kind: 'link', url: 'https://example.org', alt: 'https://example.org' }] }),
    { ...msg(1), kind: 'system', author: { kind: 'home' }, system: { event: 'welcome' }, parts: undefined },
    msg(2, { parts: [{ kind: 'link', url: 'javascript:alert(1)', alt: 'javascript:alert(1)' }, { kind: 'song', alt: 'Hall lamp' }, { kind: 'value', value: { number: 21.5, unit: 'celsius' }, alt: '21.5 °C' }] }),
  ];
  const page = await opened('cv_order', header('cv_order', 3, { people: renamed }), ms);
  const all = items(page);
  assert.match(all[0].textContent, /This is the chat of the people who live here/);
  // A mention by the name as it is now; a link only for https, in a new tab.
  assert.match(all[2].textContent, /@Robert look https:\/\/example\.org/);
  const links = all[2].all((n) => n.localName === 'a');
  assert.deepEqual([links[0].attributes.href, links[0].attributes.target, links[0].attributes.rel], ['https://example.org', '_blank', 'noopener noreferrer nofollow']);
  assert.equal(all[1].all((n) => n.localName === 'a').length, 0);
  assert.match(all[1].textContent, /javascript:alert\(1\)Hall lamp21\.5/);
  // Writer, time, then text, in this order.
  const by = all[2].all((n) => n.is('chat-by'))[0];
  assert.ok(all[2].textContent.indexOf(by.textContent) < all[2].textContent.indexOf('look'));
  // Written now: it waits below every stored message, and goes with its key.
  let sent;
  answers((m, p, b) => {
    if (m === 'POST' && p === '/chat/conversations/cv_order/messages') {
      sent = b;
      return { epoch: E, message: { ...msg(4, { author: { kind: 'person', id: 'u_amy' } }), client_id: b.client_id, parts: text('later') } };
    }
    return {};
  });
  const w = store.write('cv_order', [{ kind: 'text', text: 'later' }]);
  assert.equal(typeof w, 'object');
  await settle();
  assert.equal(sent.client_id, w.key);
  assert.equal(sent.waited, undefined, 'sent at once: it says no wait');
  const after = items(page);
  assert.equal(after.length, 4);
  assert.match(after[3].textContent, /later/);
  assert.match(after[3].textContent, /Sent/);
  assert.equal(page.all((n) => n.attributes['data-key'] === w.key).length, 0);
});

test('a message shows when it was written and when it arrived only where the two read differently, else its one time', async () => {
  const ms = [
    // Stored with a written time though it went at once, as a hub before this kept one for every wait.
    msg(1, { at: '2026-11-24T08:00:30.000Z', written: '2026-11-24T08:00:05.000Z' }),
    msg(2, { at: '2026-11-24T08:35:00.000Z', written: '2026-11-24T08:00:40.000Z' }),
    msg(3, { at: '2026-11-24T08:36:00.000Z' }),
  ];
  const page = await opened('cv_times', header('cv_times', 3), ms, false, { now: Date.parse('2026-11-24T09:00:00Z') });
  const shown = items(page).map((m) => m.all((n) => n.localName === 'time')[0].textContent);
  assert.deepEqual(shown, ['8:00 AM', 'written 8:00 AM, arrived 8:35 AM', '8:36 AM']);
});

test('a conversation draws a line between days, so a message shows its time alone; its own lines show their time apart from their words', async () => {
  const now = Date.parse('2026-11-25T10:00:00Z');
  const ms = [
    { ...msg(1, { at: '2026-11-23T21:55:00.000Z' }), kind: 'system', author: { kind: 'home' }, system: { event: 'welcome' }, parts: undefined },
    msg(2, { at: '2026-11-23T21:56:00.000Z' }),
    msg(3, { at: '2026-11-24T08:00:00.000Z' }),
    msg(4, { at: '2026-11-25T09:00:00.000Z' }),
  ];
  const page = await opened('cv_days', header('cv_days', 4), ms, false, { now });
  const rows = page.all((n) => n.localName === 'li' && (n.is('chat-day') || n.is('chat-msg') || n.is('chat-line')));
  assert.deepEqual(
    rows.map((r) => (r.is('chat-day') ? r.textContent : r.attributes['data-id'])),
    ['Monday, November 23', 'm_1', 'm_2', 'Yesterday', 'm_3', 'Today', 'm_4'],
  );
  // Under its day's line, a message's time is its time alone.
  assert.equal(rows[2].all((n) => n.localName === 'time')[0].textContent, '9:56 PM');
  // The welcome line: its words, then its time on a line of its own, not ending its sentence.
  const welcome = rows[1];
  const [words_, when_] = welcome.childNodes.filter((n) => n.nodeType === 1);
  assert.match(words_.textContent, /administrators cannot open conversations they are not in\.$/);
  assert.equal(when_.localName, 'time');
  assert.ok(when_.is('chat-line-time'));
  assert.equal(when_.textContent, '9:55 PM');
  assert.match(rule('.chat-line-time'), /display: block/);
  // Lines between days, and the conversation's own, stand in the middle in either view.
  assert.match(rule('.chat-day'), /align-self: center/);
  assert.match(rule('.chat-line'), /align-self: center/);
  assert.doesNotMatch(CSS, /\.is-bubbles[^{}]*\.chat-(line|day)/);
});

test('at phone width the name and Back stay at the top, "is writing" stands above the writing field at the foot, and opening goes to the page\'s end so that the newest shows whole', async () => {
  const scrolls = [];
  globalThis.scrollTo = (o) => scrolls.push(o);
  document.documentElement.scrollHeight = 4321;
  try {
    const page = await opened('cv_end', header('cv_end', 3), [msg(1), msg(2), msg(3)]);
    // At once when it opens: the end of the page, where the list ends above the field and the bar.
    assert.deepEqual(scrolls[0], { top: 4321, behavior: 'auto' });
    // A new message while the newest is read: smoothly to the end. (The tab counts as hidden meanwhile, so that no
    // read mark of this page waits for its 2 seconds into another test.)
    document.hidden = true;
    socket().say({ type: 'changed', topic: 'chat:cv_end', data: { epoch: E, seq: 4, message: msg(4) } });
    await settle();
    document.hidden = false;
    assert.deepEqual(scrolls.at(-1), { top: 4321, behavior: 'smooth' });
    // The person's view read after the first drawing changes every message's height: to the end again, at once.
    const before = scrolls.length;
    setView('standard');
    await settle();
    assert.equal(page.all((n) => n.is('chat-list'))[0].is('is-bubbles'), false);
    // (Pages drawn by earlier tests are still drawn here and go to the end too, the same way.)
    assert.ok(scrolls.length > before);
    for (const s of scrolls.slice(before)) assert.deepEqual(s, { top: 4321, behavior: 'auto' });
    // The foot holds "is writing" above the field, after the list; the head holds Back and the name.
    const root = page.all((n) => n.is('chat-page'))[0];
    const parts = root.childNodes.filter((n) => n.nodeType === 1);
    const foot = parts.findIndex((n) => n.is('chat-bottom'));
    assert.ok(foot > parts.findIndex((n) => n.is('chat-list')));
    const inFoot = parts[foot].childNodes.filter((n) => n.nodeType === 1);
    assert.ok(inFoot.findIndex((n) => n.is('chat-typing')) < inFoot.findIndex((n) => n.is('chat-writer')));
    const head = parts[0];
    assert.ok(head.is('chat-head'));
    assert.ok(head.all((n) => n.attributes.href === '/chat').length && head.all((n) => n.is('chat-title')).length);
    // chat.css keeps the head at the top and the foot above the bar.
    assert.match(rule('.chat-head'), /position: sticky;\s*inset-block-start: var\(--banner-h, 0px\)/);
    assert.match(rule('.chat-bottom'), /position: sticky;\s*inset-block-end: calc\(var\(--bottom-nav-h\)/);
  } finally {
    delete globalThis.scrollTo;
  }
});

test('a conversation\'s head, which stays at the top, ends with a little space under its second line and a hairline of the page\'s border colour, so that messages scrolling under it never seem to touch it', () => {
  assert.match(rule('.chat-head'), /position: sticky;/);
  assert.match(rule('.chat-head'), /padding-block-end: var\(--s-2\);\s*border-block-end: 1px solid var\(--border\);/);
});

test('however short a conversation, its page fills the height the shell leaves it with the messages just above the foot; the row Home keeps its own layout', async () => {
  const page = await opened('cv_short', header('cv_short', 1), [msg(1)]);
  const root = page.all((n) => n.is('chat-page'))[0];
  assert.ok(root.is('chat-conv'), 'the conversation names its page');
  // chat.css: the shell's main lays the page out in a column of the viewport's height, its foot's room only the bar's
  // on a phone and none on a PC, and the page takes what is left.
  const main = rule('.main:has(> .chat-conv)');
  assert.match(main, /display: flex;\s*flex-direction: column;\s*min-block-size: 100dvh;/);
  assert.match(main, /padding-block-end: calc\(var\(--bottom-nav-h\) \+ env\(safe-area-inset-bottom\)\)/);
  assert.match(CSS, /@media \(min-width: 900px\) \{[^@]*\.main:has\(> \.chat-conv\) \{\s*padding-block-end: 0;/);
  assert.match(rule('.chat-conv'), /flex: 1 0 auto/);
  // The room left goes above the first of what holds the messages (the earlier ones' button, "no messages", the list).
  assert.match(CSS, /\.chat-conv > :is\(\.chat-older, \.chat-empty, \.chat-list\) \{\s*margin-block-start: auto;/);
  assert.match(CSS, /\.chat-conv > :is\(\.chat-older, \.chat-empty, \.chat-list\) ~ :is\(\.chat-older, \.chat-empty, \.chat-list\) \{\s*margin-block-start: 0;/);
  // The row Home is no conversation: its page keeps the shell's own layout.
  answers((m, p) => (p === '/notifications' ? [] : {}));
  const home = await draw(h(homeRow.HomePage, {}));
  await settle();
  const homeRoot = home.all((n) => n.is('chat-page'))[0];
  assert.ok(homeRoot && !homeRoot.is('chat-conv'));
});

test('while the person is at the end, the foot growing (lines typed, the faces after @) keeps the newest in view above it', async () => {
  const scrolls = [];
  globalThis.scrollTo = (o) => scrolls.push(o);
  let grew;
  const observed = [];
  globalThis.ResizeObserver = class {
    constructor(f) {
      grew = f;
    }
    observe(el) {
      observed.push(el);
    }
    disconnect() {}
  };
  document.documentElement.scrollHeight = 5000;
  try {
    const page = await opened('cv_foot', header('cv_foot', 2), [msg(1), msg(2)]);
    assert.ok(observed.includes(page.all((n) => n.is('chat-bottom'))[0]), 'the foot is watched');
    const before = scrolls.length;
    document.documentElement.scrollHeight = 5100;
    grew([]);
    assert.equal(scrolls.length, before + 1);
    assert.deepEqual(scrolls.at(-1), { top: 5100, behavior: 'auto' });
  } finally {
    delete globalThis.scrollTo;
    delete globalThis.ResizeObserver;
  }
});

test('a message not sent says why and offers Send again and Discard; one that waits says it waits', async () => {
  const page = await opened('cv_wait', header('cv_wait', 1), [msg(1)]);
  answers(() => refused(409, 'conflict'));
  const w = store.write('cv_wait', [{ kind: 'text', text: 'too old' }]);
  await settle();
  const item = page.all((n) => n.attributes['data-key'] === w.key)[0];
  assert.match(item.textContent, /Not sent:/);
  answers(() => ({ epoch: E, message: { ...msg(2, { author: { kind: 'person', id: 'u_amy' } }), client_id: w.key } }));
  button(item, 'Send again').click();
  await settle();
  assert.equal(page.all((n) => n.attributes['data-key'] === w.key).length, 0);
  answers(() => refused(403, 'forbidden'));
  const w2 = store.write('cv_wait', [{ kind: 'text', text: 'no' }]);
  await settle();
  button(page.all((n) => n.attributes['data-key'] === w2.key)[0], 'Discard').click();
  await settle();
  assert.equal(page.all((n) => n.attributes['data-key'] === w2.key).length, 0);
  // A fault of the hub is no refusal: the message waits, and a reply to it names it by its key.
  answers(() => refused(503, 'internal'));
  const w3 = store.write('cv_wait', [{ kind: 'text', text: 'first' }]);
  await settle();
  const waits = page.all((n) => n.attributes['data-key'] === w3.key)[0];
  assert.match(waits.textContent, /Sending…/);
  button(waits, 'Reply').click();
  await settle();
  assert.match(page.textContent, /Replying to Amy: first/);
  type(field(page), 'second');
  await settle();
  field(page).fire('keydown', { key: 'Enter' });
  await settle();
  const queued = store.queue().list('cv_wait');
  assert.deepEqual(
    queued.map((q) => [q.parts[0].text, q.reply_to_key]),
    [
      ['first', undefined],
      ['second', w3.key],
    ],
  );
  for (const q of queued) store.queue().discard(q.key);
});

// What a message holds is one set of markup in both views: the same test holds in each.
for (const view of ['standard', 'bubbles'])
test(`a reply, an edit, a removal, reactions, a picture's states, the home's buttons and its mark are each drawn (${view})`, async () => {
  setView(view);
  const cv = `cv_kinds_${view}`;
  const ms = [
    msg(1, { reply_to: 'm_0', reply: { author: { kind: 'person', id: 'u_ted' }, line: 'Who comes?' }, edited: '2026-11-24T08:05:00.000Z' }),
    msg(2, { reply_to: 'm_0', reply: { removed: true }, reactions: [{ emoji: '👍', people: ['u_bob', 'u_amy'] }] }),
    msg(3, { removed: { by: { kind: 'person', id: 'u_bob' }, at: AT }, parts: undefined }),
    msg(4, { parts: [], attachment: { kind: 'picture', from: 'camera', state: 'coming' } }),
    msg(5, { parts: [], attachment: { kind: 'picture', from: 'camera', state: 'no_answer' } }),
    msg(6, { parts: [], attachment: { kind: 'picture', id: 'cp_a', from: 'person', gone: true } }),
    msg(7, { parts: [], attachment: { kind: 'picture', from: 'camera', hidden: true } }),
    msg(8, { parts: [], attachment: { kind: 'picture', id: 'cp_b', from: 'person', small: true, width: 800, height: 600 } }),
    msg(9, { author: { kind: 'home' }, parts: text('Washing done. Who hangs it up?'), buttons: [{ id: 'mine', label: 'I will' }], answers: [{ by: 'u_bob', button: 'mine', label: 'I will' }] }),
    msg(10, { author: { kind: 'person', id: 'u_amy' }, parts: [{ kind: 'home', alt: '@Home' }, { kind: 'text', text: ' lights off', alt: ' lights off' }], handled: { as: 'not_allowed' } }),
    msg(11, { author: { kind: 'home' }, no_longer_asked: true }),
    msg(12, { kind: 'voice', parts: [{ kind: 'text', alt: 'A voice message' }] }),
    msg(13, { written: '2026-11-24T07:30:00.000Z', via: { panel: 'pn_kitchen', panel_name: 'Kitchen', as: 'u_ted' } }),
  ];
  const page = await opened(cv, header(cv, 13), ms);
  assert.equal(page.all((n) => n.is('chat-list'))[0].is('is-bubbles'), view === 'bubbles');
  const it = items(page);
  assert.match(it[0].textContent, /Ted: Who comes\?/);
  assert.match(it[0].textContent, /edited 8:05 AM/);
  assert.match(it[1].textContent, /A reply to a removed message/);
  const reaction = it[1].all((n) => n.is('chat-reaction'))[0];
  assert.equal(reaction.attributes['aria-label'], '2 reacted with a thumbs up');
  assert.equal(reaction.attributes['aria-pressed'], 'true');
  assert.match(it[2].textContent, /Bob removed a message/);
  assert.match(it[3].textContent, /The camera's picture is coming/);
  assert.match(it[4].textContent, /The camera did not answer/);
  assert.match(it[5].textContent, /Picture no longer kept/);
  assert.match(it[6].textContent, /A picture from a camera you cannot see/);
  // A picture is fetched once it comes near the view (src/chat/Picture.tsx).
  for (const o of observers.filter((o) => !o.off)) for (const el of o.els) if (el.all((n) => n.is('chat-pic-wait')).length) o.f([{ isIntersecting: true, target: el }]);
  await settle();
  const img = it[7].all((n) => n.localName === 'img')[0];
  assert.equal(img.attributes.alt, 'Picture from Bob, 8:00 AM');
  // Its small form, fetched with the session and shown from an object address (tests/chat-pictures.test.mjs).
  assert.match(img.attributes.src, /^blob:/);
  assert.ok(requests.some((r) => r.method === 'GET' && r.path === '/chat/pictures/cp_b/small'));
  assert.match(it[8].textContent, /Bob: I will/);
  assert.match(it[9].textContent, /Not allowed/);
  assert.match(it[10].textContent, /No longer asked/);
  assert.match(it[11].textContent, /A voice message/);
  assert.match(it[12].textContent, /Ted, at the Kitchen panel, on Bob's sign-in/);
  assert.match(it[12].textContent, /written 7:30 AM, arrived 8:00 AM/);
  // A button of the home answers, and the answer is applied.
  answers((m, p) => (p.endsWith('/m_9/answer') ? { epoch: E, message: { ...ms[8], rev: 14, answers: [...ms[8].answers, { by: 'u_amy', button: 'mine', label: 'I will' }] } } : {}));
  button(it[8], 'I will').click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'POST', path: `/chat/conversations/${cv}/messages/m_9/answer`, body: { button: 'mine' } });
  assert.match(items(page)[8].textContent, /Amy: I will/);
  // A reaction pressed again is taken back.
  answers((m) => (m === 'DELETE' ? { epoch: E, message: { ...ms[1], rev: 15, reactions: [{ emoji: '👍', people: ['u_bob'] }] } } : {}));
  items(page)[1].all((n) => n.is('chat-reaction'))[0].click();
  await settle();
  assert.equal(requests.at(-1).path, `/chat/conversations/${cv}/messages/m_2/reactions?emoji=%F0%9F%91%8D`);
});

test('Bubbles: the person\'s own on the right without face and name, the others\' on the left with them once for a run of one writer, the home with its face, no name in a direct conversation', async () => {
  setView('bubbles');
  const ms = [
    { ...msg(1), kind: 'system', author: { kind: 'home' }, system: { event: 'welcome' }, parts: undefined },
    msg(2),
    msg(3),
    msg(4, { author: { kind: 'person', id: 'u_amy' } }),
    msg(5, { author: { kind: 'home' } }),
    msg(6, { author: { kind: 'home' } }),
    msg(7),
    // Written at a wall panel on Bob's sign-in: another way of writing, its line always shown.
    msg(8, { via: { panel: 'pn_kitchen', panel_name: 'Kitchen', as: 'u_ted' } }),
    msg(9, { removed: { at: AT }, parts: undefined }),
    msg(10),
  ];
  const page = await opened('cv_bubbles', header('cv_bubbles', 10), ms);
  const list = page.all((n) => n.is('chat-list'))[0];
  assert.ok(list.is('is-bubbles'));
  assert.equal(list.is('is-direct'), false);
  const it = items(page);
  const marks = (n) => (n.is('chat-line') ? 'line' : ['is-mine', 'is-home', 'is-via', 'is-run'].filter((c) => n.is(c)).join(' '));
  // A run goes on while one writer writes the same way; a line, another writer or another way begins a new one.
  assert.deepEqual(it.map(marks), ['line', '', 'is-run', 'is-mine', 'is-home', 'is-home is-run', '', 'is-via', 'line', '']);
  // The names left out are still read: each item reads its writer, its time and its text.
  assert.match(it[2].all((n) => n.is('chat-name'))[0].textContent, /^Bob$/);
  assert.match(it[3].all((n) => n.is('chat-name'))[0].textContent, /^Amy$/);
  assert.ok(it[4].all((n) => n.is('chat-home-face')).length);
  // A direct conversation says so on its list, where no name is drawn.
  const direct = await opened('cv_bubbles_direct', header('cv_bubbles_direct', 1, { kind: 'direct', name: null, people: people.slice(0, 2) }), [msg(1)]);
  assert.ok(direct.all((n) => n.is('chat-list'))[0].is('is-direct'));
  // chat.css draws the rest: alignment, at most about 75 % of the column, the names left out, the face once for a run, the time inside the bubble, the ⋯ beside it.
  assert.match(rule('.is-bubbles > .chat-msg'), /align-self: flex-start;\s*max-inline-size: calc\(75% \+ 2 \* var\(--tap\)\)/);
  assert.match(rule('.is-bubbles > .is-mine'), /align-self: flex-end;\s*max-inline-size: calc\(75% \+ var\(--tap\)\)/);
  assert.match(rule('.is-bubbles > .is-mine > .chat-face'), /display: none/);
  assert.match(rule('.is-bubbles > .is-mine > .chat-more'), /grid-area: 1 \/ 1/);
  assert.match(rule('.is-bubbles > .is-run > .chat-face'), /visibility: hidden/);
  for (const sel of ['.is-bubbles > .is-mine .chat-name', '.is-bubbles.is-direct > :not(.is-via) .chat-name', '.is-bubbles > .is-run:not(.is-via) .chat-name']) assert.match(rule(sel), /clip: rect\(0 0 0 0\)/, sel);
  assert.match(rule('.is-bubbles .chat-when'), /order: 1;\s*align-self: flex-end;\s*font-size: var\(--fs-xs\)/);
  // Standard is the rules as they were: nothing of it names a view.
  assert.doesNotMatch(rule('.chat-msg') + rule('.chat-name') + rule('.chat-by'), /bubbles/);
});

test('a person who never chose has Bubbles: with no settings read yet and with none chosen', async () => {
  api.own.value = undefined;
  assert.equal(api.viewOf('u_amy'), 'bubbles');
  setView();
  assert.equal(api.viewOf('u_amy'), 'bubbles');
  const page = await opened('cv_never', header('cv_never', 2), [msg(1), msg(2, { author: { kind: 'person', id: 'u_amy' } })]);
  assert.ok(page.all((n) => n.is('chat-list'))[0].is('is-bubbles'));
  // Another person's settings held are not this person's: Bubbles for Zoe.
  assert.equal(api.viewOf('u_zoe'), 'bubbles');
  setView('standard');
  assert.equal(api.viewOf('u_amy'), 'standard');
  assert.equal(api.viewOf('u_zoe'), 'bubbles');
});

test('the view is applied at once, without a reload, when the person\'s settings change', async () => {
  const page = await opened('cv_switch', header('cv_switch', 2), [msg(1), msg(2, { author: { kind: 'person', id: 'u_amy' } })]);
  const list = () => page.all((n) => n.is('chat-list'))[0];
  assert.ok(list().is('is-bubbles'));
  // Saved on Settings › Chat: the answer is kept, and the page draws it. The core leaves Bubbles out.
  answers((m, p, b) => (p === '/people/u_amy/chat' ? (b.view === 'bubbles' ? { show_marks: true } : { show_marks: true, ...b }) : {}));
  await api.chat.setPersonSettings('u_amy', { view: 'standard' });
  await settle();
  assert.equal(list().is('is-bubbles'), false);
  await api.chat.setPersonSettings('u_amy', { view: 'bubbles' });
  await settle();
  assert.ok(list().is('is-bubbles'));
});

test("the person's chat settings are read when chat's part loads, once for each person, never on a draw; a failed reading again when the event connection opens again", async () => {
  const before = system.session.value;
  let fail = true;
  const waiting = [];
  answers((m, p) => (p === '/people/u_zoe/chat' ? (fail ? refused(500, 'internal') : new Promise((r) => waiting.push(r))) : {}));
  const asks = () => requests.filter((r) => r.path === '/people/u_zoe/chat').length;
  // Zoe signs in on this browser, chat's part loaded: her settings are read at once, before any conversation is drawn.
  system.session.value = { ...before, person: { id: 'u_zoe', name: 'Zoe' } };
  try {
    await settle(20);
    assert.equal(asks(), 1);
    // Drawing conversations reads nothing; Bubbles while nothing came.
    const page = await opened('cv_first', header('cv_first', 1), [msg(1)]);
    await opened('cv_first_again', header('cv_first_again', 1), [msg(1)]);
    assert.equal(asks(), 1);
    assert.ok(page.all((n) => n.is('chat-list'))[0].is('is-bubbles'));
    // The reading failed: it is read again when the event connection opens again, not while it is lost.
    fail = false;
    live.connection.value = 'closed';
    await settle(20);
    assert.equal(asks(), 1);
    live.connection.value = 'open';
    await settle(20);
    assert.equal(asks(), 2);
    for (const r of waiting) r({ show_marks: true, view: 'standard' });
    await settle();
    assert.equal(page.all((n) => n.is('chat-list'))[0].is('is-bubbles'), false);
    assert.equal(api.viewOf('u_zoe'), 'standard');
    // Read once it came: the connection opening again reads nothing more.
    live.connection.value = 'closed';
    live.connection.value = 'open';
    await settle(20);
    assert.equal(asks(), 2);
  } finally {
    system.session.value = before;
    await settle();
  }
});

test('new messages from others are said in a polite live region, writing marks in none, and Seen shows faces', async () => {
  const h0 = header('cv_live', 2, { read: [{ person: 'u_bob', seq: 2 }] });
  const page = await opened('cv_live', h0, [msg(1, { author: { kind: 'person', id: 'u_amy' } }), msg(2)]);
  const region = page.all((n) => n.attributes['aria-live'] === 'polite')[0];
  assert.equal(region.textContent, '');
  socket().say({ type: 'changed', topic: 'chat:cv_live', data: { epoch: E, seq: 3, message: msg(3, { author: { kind: 'person', id: 'u_ted' }, parts: text('Hello there') }) } });
  await settle();
  assert.equal(region.textContent, 'Ted: Hello there');
  socket().say({ type: 'typing', data: { conversation: 'cv_live', by: 'u_bob', ttl_ms: 6000 } });
  await settle();
  const typing = page.all((n) => n.is('chat-typing'))[0];
  assert.match(typing.textContent, /Bob is writing…/);
  // Not hidden from a screen reader, and in no live region: nothing around it says it as it changes.
  assert.equal(typing.attributes['aria-hidden'], undefined);
  for (let n = typing; n; n = n.parentNode) assert.equal(n.attributes?.['aria-live'], undefined);
  assert.equal(page.all((n) => n.attributes['aria-live']).length, 1);
  const seen = page.all((n) => n.is('chat-seen'))[0];
  assert.match(seen.textContent, /Seen by Bob/);
  // The read mark moved while it was on the screen.
  assert.ok(requests.some((r) => r.path === '/chat/conversations/cv_live/read'));
});

test('a row is drawn again when its mute ends, by an exact timer', async () => {
  const page = await draw(h(list.ListPage, {}));
  const ends = new Date(Date.now() + 250).toISOString();
  // Beyond the longest delay a timer takes (about 24.8 days): it must not end at once.
  const far = new Date(Date.now() + 60 * 86_400_000).toISOString();
  socket().say({ type: 'state', topic: 'chats', data: { epoch: E, conversations: [{ id: 'cv_hush', kind: 'group', epoch: E, name: 'Hush', muted: ends }, { id: 'cv_loud', kind: 'group', epoch: E, name: 'Loud', muted: true }, { id: 'cv_long', kind: 'group', epoch: E, name: 'Long', muted: far }] } });
  await settle(50);
  const row = (name) => page.all((n) => n.is('chat-row') && n.textContent.includes(name))[0];
  assert.ok(row('Hush').is('is-muted'));
  await settle(400);
  assert.ok(!row('Hush').is('is-muted'), 'its mute ended');
  assert.ok(row('Loud').is('is-muted'), 'one muted until turned back on stays so');
  assert.ok(row('Long').is('is-muted'), 'one muted for 60 days stays so');
  assert.equal(list.nextMuteEnd([{ muted: true }, { muted: '2026-11-24T10:00:00Z' }, { muted: '2026-11-24T09:00:00Z' }, {}], Date.parse('2026-11-24T08:00:00Z')), Date.parse('2026-11-24T09:00:00Z'));
  assert.equal(list.nextMuteEnd([{ muted: '2026-11-24T07:00:00Z' }], Date.parse('2026-11-24T08:00:00Z')), undefined);
});

test('what was being replied to or edited is not carried into another conversation', async () => {
  const { render } = await import('preact');
  const page = await draw(h(pages.ChatPage, { params: { cv: 'cv_one' } }));
  await tick();
  socket().say({ type: 'state', topic: 'chat:cv_one', data: { epoch: E, conversation: header('cv_one', 1), messages: [msg(1, { parts: text('first words') })], more: false, expired_before: 0 } });
  await settle();
  items(page)[0].all((n) => n.is('chat-more'))[0].click();
  await settle();
  button(page.all((n) => n.localName === 'dialog' && n.open)[0], 'Reply').click();
  await settle();
  assert.match(page.textContent, /first words/);
  assert.equal(page.all((n) => n.is('chat-writer-what')).length, 1);
  // The same page, another conversation.
  render(h(pages.ChatPage, { params: { cv: 'cv_two' } }), page);
  await settle();
  socket().say({ type: 'state', topic: 'chat:cv_two', data: { epoch: E, conversation: header('cv_two', 1, { name: 'Other' }), messages: [msg(1, { parts: text('other words') })], more: false, expired_before: 0 } });
  await settle();
  assert.match(page.textContent, /other words/);
  assert.equal(page.all((n) => n.is('chat-writer-what')).length, 0, 'no reply bar');
});

test('choosing Reply or another Edit while editing ends the edit as Stop editing does: the draft from before the edit comes back', async () => {
  const page = await draw(h('div', null, h(conversation.ConversationPage, { cv: 'cv_edits' }), h(dialog.ConfirmHost, {})));
  await tick();
  const mine = (place, words) => msg(place, { author: { kind: 'person', id: 'u_amy' }, parts: text(words) });
  socket().say({ type: 'state', topic: 'chat:cv_edits', data: { epoch: E, conversation: header('cv_edits', 3), messages: [mine(1, 'On my way'), mine(2, 'Second words'), msg(3, { parts: text('Dinner?') })], more: false, expired_before: 0 } });
  await settle();
  const sheet = () => page.all((n) => n.localName === 'dialog' && n.open)[0];
  const choose = async (i, label) => {
    items(page)[i].all((n) => n.is('chat-more'))[0].click();
    await settle();
    button(sheet(), label).click();
    await settle();
  };
  const bar = () => page.all((n) => n.is('chat-writer-what')).map((n) => n.textContent);
  type(field(page), 'Buy milk and');
  await settle();
  await choose(0, 'Edit');
  assert.equal(field(page).value, 'On my way');
  await choose(2, 'Reply');
  assert.equal(field(page).value, 'Buy milk and', 'the draft, not the edited words, is replied with');
  assert.deepEqual(bar(), ['Replying to Bob: Dinner?']);
  field(page).fire('keydown', { key: 'Escape' });
  await settle();
  // A second edit started during a first: stopping it gives back the draft from before the first.
  await choose(0, 'Edit');
  await choose(1, 'Edit');
  assert.equal(field(page).value, 'Second words');
  field(page).fire('keydown', { key: 'Escape' });
  await settle();
  assert.equal(field(page).value, 'Buy milk and');
  assert.deepEqual(bar(), []);
  store.drafts().delete('cv_edits');
});

test('Reply and Edit give the writing field the cursor in the press itself, so that what is typed next goes there', async () => {
  const page = await draw(h('div', null, h(conversation.ConversationPage, { cv: 'cv_cursor' }), h(dialog.ConfirmHost, {})));
  await tick();
  const mine = msg(1, { author: { kind: 'person', id: 'u_amy' }, parts: text('On my way') });
  socket().say({ type: 'state', topic: 'chat:cv_cursor', data: { epoch: E, conversation: header('cv_cursor', 2), messages: [mine, msg(2, { parts: text('Dinner?') })], more: false, expired_before: 0 } });
  await settle();
  for (const [i, label] of [
    [1, 'Reply'],
    [0, 'Edit'],
  ]) {
    items(page)[i].all((n) => n.is('chat-more'))[0].click();
    await settle();
    const sheet = page.all((n) => n.localName === 'dialog' && n.open)[0];
    const b = button(sheet, label);
    b.focus();
    // While the sheet is open the page outside it takes no focus, as in a browser.
    field(page).focus();
    assert.ok(document.activeElement === b, `${label}: the sheet holds the focus`);
    b.click();
    // In the press itself, as a phone opens its keyboard only then: the sheet is closed and the field has the cursor.
    assert.equal(sheet.open, false, `${label}: the sheet closed in the press`);
    assert.ok(document.activeElement === field(page), `${label}: the field has the cursor in the press`);
    await settle();
    assert.ok(document.activeElement === field(page), `${label}: and keeps it once drawn`);
  }
  assert.equal(field(page).value, 'On my way', 'the edit is in the field');
  field(page).fire('keydown', { key: 'Escape' });
  await settle();
  store.drafts().delete('cv_cursor');
});

test('opened at a message, the read mark waits for the page around it, then moves only as far as the newest drawn', async () => {
  const range = (a, b) => Array.from({ length: b - a + 1 }, (_, i) => a + i);
  let arrive;
  const late = new Promise((r) => (arrive = r));
  answers(async (m, p) => {
    if (m === 'GET' && p.includes('around=m_120')) {
      await late;
      return { epoch: E, conversation: header('cv_aim', 500), messages: range(95, 145).map((x) => msg(x)), more: true, expired_before: 0 };
    }
    return {};
  });
  const reads = () => requests.filter((r) => r.method === 'POST' && r.path === '/chat/conversations/cv_aim/read').map((r) => r.body.seq);
  store.target.value = { cv: 'cv_aim', id: 'm_120' };
  await opened('cv_aim', header('cv_aim', 500), range(451, 500).map((x) => msg(x)), true);
  assert.deepEqual(reads(), [], 'the 50 newest are not marked read before the page around the find is shown');
  arrive();
  await settle();
  assert.equal(store.target.value, undefined);
  assert.deepEqual(reads(), [145], 'read up to the newest drawn around the find');
});

test('a conversation one is out of says so, and shows nothing of it', async () => {
  const page = await opened('cv_out', header('cv_out', 1, { name: 'Ski trip' }), [msg(1)]);
  socket().say({ type: 'changed', topic: 'chat:cv_out', data: { epoch: E, seq: 2, out: true } });
  await settle();
  assert.match(page.textContent, /You are no longer in Ski trip\./);
  assert.doesNotMatch(page.textContent, /m1/);
});

// ---------------------------------------------------------------- the writing field

test('Enter sends on a keyboard and Shift with Enter does not; @ offers the faces, and a message said to Home shows its face', async () => {
  const h0 = header('cv_write', 1, { members: [...header('cv_write', 1).members, { kind: 'home', role: 'member' }] });
  const page = await opened('cv_write', h0, [msg(1)]);
  const f = field(page);
  type(f, 'Hi @');
  await settle();
  const faces = page.all((n) => n.is('chat-face-name')).map((n) => n.textContent);
  assert.deepEqual(faces, ['Home', 'Bob', 'Ted', 'Everyone']);
  type(f, 'Hi @Te');
  await settle();
  assert.deepEqual(
    page.all((n) => n.is('chat-face-name')).map((n) => n.textContent),
    ['Ted'],
  );
  f.fire('keydown', { key: 'Enter', shiftKey: false });
  await settle(20);
  assert.equal(f.value ?? f.attributes.value, 'Hi @Ted ');
  // Kept for this conversation on the device.
  assert.equal(store.drafts().get('cv_write'), 'Hi @Ted ');
  type(f, 'Hi @Ted @Home now');
  await settle();
  assert.equal(page.all((n) => n.is('chat-to-home')).length, 0); // @Home typed by hand mentions nobody
  type(f, 'Hi @Ted @');
  await settle();
  f.fire('keydown', { key: 'Enter', shiftKey: false });
  await settle(20);
  assert.equal(page.all((n) => n.is('chat-to-home')).length, 1);
  let body;
  answers((m, p, b) => {
    if (m === 'POST') body = b;
    return m === 'POST' ? { epoch: E, message: { ...msg(2, { author: { kind: 'person', id: 'u_amy' } }), client_id: b.client_id } } : {};
  });
  f.fire('keydown', { key: 'Enter', shiftKey: true });
  await settle();
  assert.equal(body, undefined);
  f.fire('keydown', { key: 'Enter', shiftKey: false });
  await settle();
  assert.deepEqual(body.parts, [{ kind: 'text', text: 'Hi ' }, { kind: 'person', person: 'u_ted' }, { kind: 'text', text: ' ' }, { kind: 'home' }]);
  assert.equal(store.drafts().get('cv_write'), '');
});

test('at most 8 faces are offered at once, and everyone only to who runs a conversation above 20 people', () => {
  const crowd = Array.from({ length: 30 }, (_, i) => ({ id: `u_p${i}`, name: `Pat ${i}`, colour: 'teal' }));
  const big = header('cv_big', 1, { people: [{ id: 'u_amy', name: 'Amy', colour: 'teal' }, ...crowd] });
  const all = writer.offers(big, 'u_amy');
  assert.equal(all.some((o) => o.key === 'everyone'), false);
  assert.equal(writer.matching(all, 'pat').length, writer.FACES_SHOWN);
  const runs = { ...big, people: [{ id: 'u_amy', name: 'Amy', colour: 'teal', admin: true }, ...crowd] };
  assert.equal(writer.offers(runs, 'u_amy').some((o) => o.key === 'everyone'), true);
  // Everyone stands among the names as a name is written: with a capital (tests/chat-texts.test.mjs holds it in each language).
  const everyone = writer.offers(runs, 'u_amy').find((o) => o.key === 'everyone');
  assert.deepEqual([everyone.name, everyone.chosen.label], ['Everyone', '@Everyone']);
  assert.equal(words.mentionText({ kind: 'everyone' }, runs, new Map()), '@Everyone');
});

test('@ offers a conversation\'s groups by their names, a ready-made group nobody renamed (its name null) by its preset in the reader\'s words', () => {
  const groups = header('cv_groups', 1, { members: [...header('cv_groups', 1).members, { kind: 'group', id: 'g_young', name: null, preset: 'young_ones', role: 'member' }, { kind: 'group', id: 'g_friends', name: 'Friends', role: 'member' }, { kind: 'group', id: 'g_none', name: null, role: 'member' }] });
  const offered = writer.offers(groups, 'u_amy').filter((o) => o.chosen.part.kind === 'group');
  assert.deepEqual(
    offered.map((o) => [o.key, o.name, o.chosen.label, o.chosen.part.group]),
    [
      ['g_young', 'Young ones', '@Young ones', 'g_young'],
      ['g_friends', 'Friends', '@Friends', 'g_friends'],
    ],
    'a group with neither a name nor a preset is not offered',
  );
  assert.deepEqual(writer.matching(writer.offers(groups, 'u_amy'), 'you').map((o) => o.key), ['g_young']);
});

// ---------------------------------------------------------------- a message's menu

test('the ⋯, holding, right-clicking and Enter on a message open its menu, which offers what the reader may do', async () => {
  const page = await draw(h('div', null, h(conversation.ConversationPage, { cv: 'cv_menu' }), h(dialog.ConfirmHost, {})));
  await tick();
  socket().say({ type: 'state', topic: 'chat:cv_menu', data: { epoch: E, conversation: header('cv_menu', 2), messages: [msg(1, { author: { kind: 'person', id: 'u_amy' } }), msg(2)], more: false, expired_before: 0 } });
  await settle();
  const sheet = () => page.all((n) => n.localName === 'dialog' && n.open)[0];
  const labels = () => sheet().all((n) => n.localName === 'button' && !n.attributes['aria-label']).map((n) => n.textContent.trim());
  const [mine, bobs] = items(page);
  mine.all((n) => n.is('chat-more'))[0].click();
  await settle();
  assert.deepEqual(labels(), ['Reply', 'React', 'Edit', 'Pin', 'Remove']);
  // Remove is a quiet danger action at the menu's end, set apart, not the loudest thing in it.
  const remove = button(sheet(), 'Remove');
  assert.ok(remove.is('btn-quiet') && remove.is('chat-act-danger') && !remove.is('btn-danger'));
  assert.match(rule('.chat-actions .chat-act-danger'), /margin-block-start: var\(--s-2\);\s*color: var\(--danger-text\)/);
  sheet().all((n) => n.localName === 'button' && n.attributes['aria-label'] === 'Close')[0].click();
  await settle();
  // Another's message, opened by Enter while it has the focus: no Edit; who runs a group removes it.
  bobs.fire('keydown', { key: 'Enter' });
  await settle();
  assert.deepEqual(labels(), ['Reply', 'React', 'Pin', 'Remove']);
  sheet().all((n) => n.localName === 'button' && n.attributes['aria-label'] === 'Close')[0].click();
  await settle();
  bobs.fire('contextmenu');
  await settle();
  assert.ok(sheet());
  // Remove says what it cannot take back.
  button(sheet(), 'Remove').click();
  await settle();
  assert.match(page.textContent, /it may already have been read, and it may remain in a backup made before/);
  sheet().all((n) => n.localName === 'button' && n.textContent.trim() === 'Remove')[0].click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'DELETE', path: '/chat/conversations/cv_menu/messages/m_2', body: undefined });
});

test('Add to a list: the words as plain text, each line an item of at most 200 characters, at most 20, one after another with only its text', async () => {
  const sheetDone = await load('/src/chat/AddToList.tsx');
  (await load('/src/text/format.ts')).unitTable.value = { kilogram: { symbol: 'kg', quantity: 'mass', factor: 1, offset: 0 } };
  // A mention as the name, a value as the reader sees it, a link as its address.
  const words = sheetDone.listWords(
    msg(1, { parts: [{ kind: 'text', text: 'Milk for ' }, { kind: 'person', person: 'u_bob', alt: '@Bob' }, { kind: 'text', text: '\nsee ' }, { kind: 'link', url: 'https://example.org/oat' }, { kind: 'text', text: '\n' }, { kind: 'value', value: { number: 2, unit: 'kilogram' }, alt: '2 kg' }, { kind: 'text', text: ' flour' }] }),
    header('cv_x', 1),
    new Map(),
  );
  assert.equal(words, 'Milk for Bob\nsee https://example.org/oat\n2 kg flour');
  // Each line that is not empty, trimmed; a line of 200 characters goes, one of 201 is said; 20 go, 21 are said.
  assert.deepEqual(sheetDone.itemsOf(' a \n\n\tb\r\n'), { items: ['a', 'b'], long: undefined, many: false });
  assert.equal(sheetDone.itemsOf('é'.repeat(sheetDone.ITEM_CHARS)).long, undefined);
  assert.equal(sheetDone.itemsOf(`ok\n${'é'.repeat(sheetDone.ITEM_CHARS + 1)}`).long, 'é'.repeat(sheetDone.ITEM_CHARS + 1));
  assert.equal(sheetDone.itemsOf(Array.from({ length: sheetDone.ITEMS_MAX }, (_, i) => `x${i}`).join('\n')).many, false);
  assert.equal(sheetDone.itemsOf(Array.from({ length: sheetDone.ITEMS_MAX + 1 }, (_, i) => `x${i}`).join('\n')).many, true);
  assert.equal(actions.LISTS_MAX, 100);
});

test('Add to a list stands before Remove only when the person may add to a list, reads the lists once, adds each line and says where, or why not', async () => {
  const was = system.session.value;
  // Amy controls Shopping, To do and Old jobs, and only sees Notes: the lists' pages judge it so. Old jobs is hidden, and the Lists page leaves it out.
  system.session.value = { ...was, rights: { home: 'view', devices: { d_shop: 'control', d_todo: 'control', d_old: 'control' } } };
  const LISTS = [
    { id: 'd_todo', name: 'To do', kind: 'todo', default: true, open: 0, due: 0 },
    { id: 'd_shop', name: 'Shopping', kind: 'shopping', default: true, open: 0, due: 0 },
    { id: 'd_notes', name: 'Notes', kind: 'todo', default: false, open: 0, due: 0 },
    { id: 'd_old', name: 'Old jobs', kind: 'todo', default: false, open: 0, due: 0, hidden: true },
  ];
  let refuseSecond = false;
  let onlyHidden = false;
  let posts = 0;
  answers((m, p) => {
    if (p === '/lists') return onlyHidden ? LISTS.filter((l) => l.hidden || l.id === 'd_notes') : LISTS;
    if (m === 'POST' && p.startsWith('/lists/')) {
      posts++;
      return refuseSecond && posts === 2 ? refused(403, 'forbidden') : { id: `i_${posts}`, text: 'x', done: false, position: posts };
    }
    return {};
  });
  const page = await draw(h('div', null, h(conversation.ConversationPage, { cv: 'cv_list' }), h(dialog.ConfirmHost, {})));
  await tick();
  socket().say({
    type: 'state',
    topic: 'chat:cv_list',
    data: {
      epoch: E,
      conversation: header('cv_list', 4),
      messages: [msg(1, { parts: [{ kind: 'text', text: 'Milk\n' }, { kind: 'home', alt: '@Home' }, { kind: 'text', text: ' eggs\n\n  bread  ' }] }), msg(2, { author: { kind: 'home' } }), msg(3, { removed: { at: AT }, parts: undefined }), { id: 'm_4', place: 4, rev: 4, at: AT, kind: 'system', author: { kind: 'home' }, system: { event: 'welcome' } }],
      more: false,
      expired_before: 0,
    },
  });
  await settle();
  const sheet = () => page.all((n) => n.localName === 'dialog' && n.open)[0];
  const labels = () => sheet().all((n) => n.localName === 'button' && !n.attributes['aria-label'] && !n.attributes.role).map((n) => n.textContent.trim());
  const close = async () => {
    sheet().all((n) => n.localName === 'button' && n.attributes['aria-label'] === 'Close')[0].click();
    await settle();
  };
  const menuOf = async (i) => {
    items(page)[i].all((n) => n.is('chat-more'))[0].click();
    await settle();
  };
  await menuOf(0);
  assert.deepEqual(labels(), ['Reply', 'React', 'Pin', 'Add to a list', 'Remove']);
  await close();
  // The home's message too; the lists are asked once, not for every message.
  await menuOf(1);
  assert.ok(labels().includes('Add to a list'));
  assert.equal(requests.filter((r) => r.path === '/lists').length, 1);
  await close();
  // The sheet: the words as plain text, the lists Amy may add to by name, the home's main one first chosen.
  await menuOf(0);
  button(sheet(), 'Add to a list').click();
  await settle();
  assert.equal(sheet().all((n) => n.is('dlg-title'))[0].textContent, 'Add to a list');
  assert.equal(field(sheet()).value ?? field(sheet()).attributes.value, 'Milk\nHome eggs\n\n  bread  ');
  const chips = () => sheet().all((n) => n.attributes.role === 'radio');
  assert.deepEqual(chips().map((c) => c.textContent), ['Shopping', 'To do']);
  assert.deepEqual(chips().map((c) => c.attributes['aria-checked']), ['true', 'false']);
  assert.equal(requests.filter((r) => r.path === '/lists').length, 2, 'read again as the sheet opens');
  // A line too long and too many lines are said before anything is added.
  type(field(sheet()), `Milk\n${'x'.repeat(201)}`);
  await settle(20);
  assert.match(sheet().textContent, /“x{24}…” is longer than 200 characters/);
  assert.ok(button(sheet(), 'Add to Shopping').attributes.disabled !== undefined || button(sheet(), 'Add to Shopping').disabled === true);
  type(field(sheet()), Array.from({ length: 21 }, (_, i) => `x${i}`).join('\n'));
  await settle(20);
  assert.match(sheet().textContent, /At most 20 items at once/);
  // To do, three lines: three items, one after another, each with only its text.
  chips()[1].click();
  type(field(sheet()), 'Milk\n Home eggs \n\nbread');
  await settle(20);
  requests.length = 0;
  sheet().all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.deepEqual(
    requests.filter((r) => r.method === 'POST'),
    ['Milk', 'Home eggs', 'bread'].map((text) => ({ method: 'POST', path: '/lists/d_todo/items', body: { text } })),
  );
  assert.equal(sheet(), undefined, 'the sheet closes');
  const done = toasts.value.at(-1);
  assert.equal(done.text, '3 items put on To do.');
  assert.deepEqual(done.actions.map((a) => a.label), ['Open the list']);
  // The toast opens the list.
  const pushState = history.pushState;
  const went = [];
  history.pushState = (s, _, to) => went.push(String(to));
  try {
    done.actions[0].run();
  } finally {
    history.pushState = pushState;
  }
  assert.deepEqual(went, ['/lists/d_todo']);
  assert.equal(kept.get('homesm.chat.list.p_home.u_amy'), 'd_todo', 'the choice is remembered on the device');
  // Not while the home does not answer: adding needs it.
  const answering = live.connection.value;
  assert.equal(answering, 'open');
  live.connection.value = 'closed';
  await settle();
  await menuOf(0);
  assert.ok(!labels().includes('Add to a list'));
  await close();
  live.connection.value = answering;
  await settle();
  // Next time the list chosen last is chosen; a refusal is said in the lists' own words, and what was added stays added.
  await menuOf(0);
  button(sheet(), 'Add to a list').click();
  await settle();
  assert.deepEqual(chips().map((c) => c.attributes['aria-checked']), ['false', 'true']);
  type(field(sheet()), 'a\nb\nc');
  await settle(20);
  refuseSecond = true;
  posts = 0;
  sheet().all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.equal(posts, 2, 'nothing after a refusal goes');
  assert.match(sheet().textContent, /One item was put on To do, the others not: /);
  assert.equal(field(sheet()).value ?? field(sheet()).attributes.value, 'b\nc');
  await close();
  // A removed message and the conversation's own line have no Add to a list; nor has any message without the home, nor at a wall panel.
  assert.equal(actions.mayDo(msg(3, { removed: { at: AT } }), header('cv_list', 4), 'u_amy').list, false);
  assert.equal(actions.mayDo({ id: 'm_4', place: 4, at: AT, kind: 'system', author: { kind: 'home' } }, header('cv_list', 4), 'u_amy').list, false);
  assert.equal(actions.mayDo(msg(5, { parts: [] }), header('cv_list', 4), 'u_amy').list, false, 'a picture without words');
  const panel = await load('/src/state/panel.ts');
  panel.panel.value = { page: '', id: 'pn_kitchen' };
  assert.equal(actions.mayDo(msg(1), header('cv_list', 4), 'u_amy').list, false);
  panel.panel.value = null;
  openNewest();
  // The sheet reads the lists again as it opens: with none left to add to, it says so.
  await menuOf(0);
  onlyHidden = true;
  button(sheet(), 'Add to a list').click();
  await settle();
  assert.match(sheet().textContent, /There is no list you may add to now\./);
  assert.equal(chips().length, 0);
  await close();
  onlyHidden = false;
  await actions.readLists(true);
  // Without a list Amy may add to, it is not offered.
  system.session.value = { ...was, rights: { home: 'view' } };
  await actions.readLists(true);
  await menuOf(0);
  assert.ok(!labels().includes('Add to a list'));
  await close();
  system.session.value = was;
  await actions.readLists(true);
  answers(() => ({}));
});

test('a part loaded when first opened that fails to load says so with Try again, which asks for it once more', async () => {
  const { lazyPart } = await load('/src/kit/lazy.tsx');
  let fail = true;
  let asked = 0;
  const Part = lazyPart(() => {
    asked++;
    return fail ? Promise.reject(new Error('no answer')) : Promise.resolve(() => h('p', null, 'The part'));
  });
  const page = await draw(h(Part, {}));
  await settle();
  assert.match(page.textContent, /This could not be loaded\./);
  assert.equal(asked, 1);
  fail = false;
  button(page, 'Try again').click();
  await settle();
  assert.equal(asked, 2);
  assert.equal(page.textContent, 'The part');
});

test('Pin sends no end, "tonight" or a date, as the contract takes them', async () => {
  const page = await opened('cv_pin', header('cv_pin', 1), [msg(1)]);
  const sheet = () => page.all((n) => n.localName === 'dialog' && n.open)[0];
  const pinAs = async (choose) => {
    items(page)[0].all((n) => n.is('chat-more'))[0].click();
    await settle();
    button(sheet(), 'Pin').click();
    await settle();
    await choose(sheet());
    await settle();
    const r = requests.at(-1);
    assert.equal(r.method, 'PUT');
    assert.equal(r.path, '/chat/conversations/cv_pin/messages/m_1/pin');
    return r.body;
  };
  answers(() => ({ epoch: E, pins: [] }));
  assert.deepEqual(await pinAs((s) => button(s, 'Pin without an end').click()), {});
  assert.deepEqual(await pinAs((s) => button(s, 'Pin until tonight').click()), { until: 'tonight' });
  // A date goes as the date: the core takes it down at that day's end in the home's time zone.
  assert.deepEqual(
    await pinAs((s) => {
      s.all((n) => n.localName === 'input' && n.attributes.type === 'date')[0].fire('input', { currentTarget: { value: '2026-11-30' } });
      return settle().then(() => sheet().all((n) => n.localName === 'form' && n.is('chat-pin-day'))[0].fire('submit'));
    }),
    { until: '2026-11-30' },
  );
});

test('without the home only Reply is offered; a typed reaction is at most 32 characters', () => {
  const m = { ...msg(1), author: { kind: 'person', id: 'u_bob' } };
  const may = actions.mayDo(m, header('cv_x', 1, { kind: 'direct', people: people.slice(0, 2) }), 'u_amy');
  assert.equal(may.remove, false); // nobody runs a direct conversation
  assert.equal(may.edit, false);
  const home = actions.mayDo({ ...m, author: { kind: 'home' }, source: { person: 'u_amy', message: 'm_0' } }, header('cv_x', 1), 'u_amy');
  assert.equal(home.remove, true);
  assert.equal(home.hide, true);
  assert.equal(words.EMOJI_MAX, 32);
});

// ---------------------------------------------------------------- Who reads this

test('Who reads this shows the members, what the home hears, the automations, passing on and where it is kept; More for who runs it', async () => {
  const h0 = header('cv_who', 4, {
    members: [{ kind: 'home', role: 'member' }, ...header('cv_who', 4).members],
    home_hears: 'everything',
    pass_on: false,
    automations: { count: 2 },
  });
  const now = Date.parse('2026-11-24T22:00:00Z');
  const page = await draw(h(who.WhoReads, { h: h0, me: 'u_amy', close: () => {}, now }));
  assert.match(page.textContent, /Amy \(you\)Runs it/);
  assert.match(page.textContent, /Home hears everything written here/);
  assert.match(page.textContent, /2 automations listen or add messages here/);
  assert.match(page.textContent, /Automations may not pass on what is written here\./);
  assert.match(page.textContent, /Whoever holds the hub or can make its backups can read them/);
  assert.doesNotMatch(page.textContent, /What Home hears/);
  button(page, 'More').click();
  await settle();
  assert.match(page.textContent, /What Home hears/);
  assert.match(page.textContent, /Words passed on are no longer chat's to erase\./);
  answers((m, p, b) => (p.endsWith('/mine') ? b : {}));
  button(page, 'Mute until tomorrow morning').click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'PATCH', path: '/chat/conversations/cv_who/mine', body: { muted: '2026-11-25T07:00:00.000Z' } });
  assert.match(page.textContent, /Muted until/);
  button(page, 'Turn back on').click();
  await settle();
  assert.deepEqual(requests.at(-1).body, { muted: false });
  button(page, 'Mute for an hour').click();
  await settle();
  assert.deepEqual(requests.at(-1).body, { muted: '2026-11-24T23:00:00.000Z' });
  // Save this conversation asks the hub for its file (chat/Saving.ts says how it goes).
  answers((m, p) => (p.endsWith('/export') ? refused(404, 'not_member') : {}));
  // Saving is a part loaded when first asked for: read in first, so that its loading does not race the test.
  await load('/src/chat/Saving.ts');
  button(page, 'Save this conversation').click();
  await settle();
  assert.ok(requests.some((r) => r.method === 'GET' && r.path === '/chat/conversations/cv_who/export'));
  answers(() => ({}));
  assert.ok(button(page, 'Leave'));
  // A member who does not run it sees no More, and no Leave in Family.
  const family = await draw(h(who.WhoReads, { h: { ...h0, kind: 'home', name: null }, me: 'u_bob', close: () => {}, now }));
  assert.equal(button(family, 'More'), undefined);
  assert.equal(button(family, 'Leave'), undefined);
  assert.equal(button(family, 'Take out'), undefined);
});

test('adding people says who was not added and why', async () => {
  answers((m, p) => {
    if (p === '/chat/people') return [{ kind: 'person', id: 'u_lea', name: 'Lea', colour: 'teal' }, { kind: 'person', id: 'u_bob', name: 'Bob', colour: 'amber' }];
    // Carl came in with nobody picked: the answer names him.
    if (m === 'POST') return { ...header('cv_add', 5), not_added: [{ person: 'u_carl', name: 'Carl', with: 'u_bob' }, { person: 'u_lea', name: 'Lea' }] };
    return {};
  });
  const page = await draw(h(who.WhoReads, { h: header('cv_add', 4), me: 'u_amy', close: () => {} }));
  button(page, 'Add people').click();
  await settle();
  // Members already in are not offered.
  const offered = page.all((n) => n.is('chat-pick-name')).map((n) => n.textContent);
  assert.deepEqual(offered, ['Lea']);
  page.all((n) => n.is('chat-pick-one'))[0].click();
  await settle();
  page.all((n) => n.localName === 'button' && n.attributes.role === 'switch').at(-1).click();
  await settle();
  button(page, 'Add').click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'POST', path: '/chat/conversations/cv_add/members', body: { members: [{ kind: 'person', id: 'u_lea' }], earlier: true } });
  assert.match(page.textContent, /Carl was not added: Carl and Bob may not talk\./);
  // Someone not added because the conversation was full is named without anyone else.
  assert.match(page.textContent, /Lea was not added: the conversation already has 100 people\./);
});

test('the header names, by the names it gives, who could not be added when a group grew and who is left out of Family, to who runs it only', async () => {
  const grown = header('cv_grew', 4, { not_added: [{ person: 'u_carl', name: 'Carl', with: 'u_bob' }, { person: 'u_pat', name: 'Pat' }] });
  const page = await draw(h(who.WhoReads, { h: grown, me: 'u_amy', close: () => {} }));
  assert.match(page.textContent, /Carl was not added: Carl and Bob may not talk\./);
  assert.match(page.textContent, /Pat was not added: the conversation already has 100 people\./);
  const family = header('cv_fam', 4, { kind: 'home', name: null, members: [{ kind: 'home', role: 'member' }, { kind: 'residents', role: 'member' }], left_out: [{ id: 'u_leo', name: 'Leo' }, { id: 'u_mia', name: 'Mia' }] });
  const fam = await draw(h(who.WhoReads, { h: family, me: 'u_amy', close: () => {} }));
  assert.match(fam.textContent, /Left out: Leo and Mia/);
  // A member who does not run it is told neither.
  const bob = await draw(h(who.WhoReads, { h: grown, me: 'u_bob', close: () => {} }));
  assert.doesNotMatch(bob.textContent, /was not added/);
  const bobs = await draw(h(who.WhoReads, { h: family, me: 'u_bob', close: () => {} }));
  assert.doesNotMatch(bobs.textContent, /Left out/);
});

test("Who reads this shows a request's own not added until the header's number moves on, then the header's again", async () => {
  answers((m, p) => {
    if (p === '/chat/people') return [{ kind: 'person', id: 'u_lea', name: 'Lea', colour: 'teal' }];
    if (m === 'POST') return { ...header('cv_seq', 5), not_added: [{ person: 'u_lea', name: 'Lea', with: 'u_bob' }] };
    return {};
  });
  const { render } = await import('preact');
  const at = await draw(h('div', null));
  const sheet = (h0) => render(h(who.WhoReads, { h: h0, me: 'u_amy', close: () => {} }), at);
  sheet(header('cv_seq', 4, { not_added: [{ person: 'u_pat', name: 'Pat' }] }));
  await settle();
  assert.match(at.textContent, /Pat was not added/);
  button(at, 'Add people').click();
  await settle();
  at.all((n) => n.is('chat-pick-one'))[0].click();
  await settle();
  button(at, 'Add').click();
  await settle();
  // The answer's list, which the core makes of the request's and the header's.
  assert.match(at.textContent, /Lea was not added: Lea and Bob may not talk\./);
  assert.doesNotMatch(at.textContent, /Pat was not added/);
  // The header as the answer left it (the same number) changes nothing.
  sheet(header('cv_seq', 5));
  await settle();
  assert.match(at.textContent, /Lea was not added/);
  // A later change of the header: its own list again, which no longer names Lea.
  sheet(header('cv_seq', 6, { not_added: [{ person: 'u_pat', name: 'Pat' }] }));
  await settle();
  assert.doesNotMatch(at.textContent, /Lea was not added/);
  assert.match(at.textContent, /Pat was not added: the conversation already has 100 people\./);
  render(null, at);
});

test('a direct conversation whose other person was removed is named by them, in its title and its row, and counts them nowhere: not among its people, writing or in Who reads this', async () => {
  const cv = 'cv_gran';
  const amy = { id: 'u_amy', name: 'Amy', colour: 'teal' };
  const gran = { id: 'u_gran', name: 'Gran', colour: 'amber', gone: true };
  const h0 = header(cv, 2, { kind: 'direct', name: null, members: [{ kind: 'person', id: 'u_amy', role: 'member' }], people: [amy, gran] });
  const page = await opened(cv, h0, [msg(1, { author: { kind: 'person', id: 'u_gran' } }), msg(2, { author: { kind: 'person', id: 'u_amy' } })]);
  const title = page.all((n) => n.is('chat-title'))[0];
  assert.ok(title.textContent.startsWith('Gran'), title.textContent);
  // The number of its people leaves the gone one out.
  assert.equal(page.all((n) => n.is('page-sub'))[0].textContent, 'One person');
  // Their messages stay under their name, marked as no longer here.
  assert.match(items(page)[0].textContent, /Gran \(no longer here\)/);
  // Who reads this lists only who is in it.
  title.click();
  await settle();
  const sheet = page.all((n) => n.is('chat-who-list'))[0];
  assert.deepEqual(sheet.all((n) => n.is('chat-who-name')).map((n) => n.textContent), ['Amy (you)']);
  // The overview's row names it by them too (ChatSummary.faces).
  kept.set('homesm.chat.told.p_home.u_amy', '1');
  const rows = await draw(h(list.ListPage, { now: Date.parse('2026-11-24T12:00:00Z') }));
  await tick();
  socket().say({ type: 'state', topic: 'chats', data: { epoch: E, conversations: [{ id: cv, kind: 'direct', epoch: E, name: null, faces: [amy, gran], last: { at: AT, author: { kind: 'person', id: 'u_gran' }, line: 'Hello' } }] } });
  await settle();
  const row = rows.all((n) => n.is('chat-row') && n.attributes.href === `/chat/${cv}`)[0];
  assert.equal(row.all((n) => n.is('chat-row-name'))[0].textContent, 'Gran');
  // Writing marks count only who is in a conversation: twenty people and one gone is not above twenty.
  const many = Array.from({ length: 20 }, (_, i) => ({ id: `u_p${i}`, name: `P${i}`, colour: 'teal' }));
  await opened('cv_many', header('cv_many', 1, { people: [...many, gran] }), [msg(1)]);
  socket().got.length = 0;
  store.writing('cv_many', Date.parse('2026-11-24T12:00:00Z'));
  assert.deepEqual(socket().got.at(-1), { op: 'typing', conversation: 'cv_many' });
});

test('a direct conversation whose other person is out of it while of the home is named by them, its lines name them, and it counts them nowhere', async () => {
  const cv = 'cv_ted';
  const amy = { id: 'u_amy', name: 'Amy', colour: 'teal' };
  const ted = { id: 'u_ted', name: 'Ted', colour: 'blue', out: true };
  const h0 = header(cv, 3, { kind: 'direct', name: null, read_only: true, members: [{ kind: 'person', id: 'u_amy', role: 'member' }], people: [amy, ted] });
  const left = { id: 'm_3', place: 3, rev: 3, at: AT, kind: 'system', author: { kind: 'home' }, system: { event: 'left', person: 'u_ted' } };
  const page = await opened(cv, h0, [msg(1, { author: { kind: 'person', id: 'u_ted' } }), msg(2, { author: { kind: 'person', id: 'u_amy' } }), left]);
  const title = page.all((n) => n.is('chat-title'))[0];
  assert.ok(title.textContent.startsWith('Ted'), title.textContent);
  assert.equal(page.all((n) => n.is('page-sub'))[0].textContent, 'One person');
  // His messages stay under his name, not marked as no longer here; the line of his leaving names him.
  assert.doesNotMatch(items(page)[0].textContent, /no longer here/);
  assert.match(items(page)[0].textContent, /Ted/);
  assert.match(items(page)[2].textContent, /Ted left/);
  // Who reads this lists only who is in it.
  title.click();
  await settle();
  const sheet = page.all((n) => n.is('chat-who-list'))[0];
  assert.deepEqual(sheet.all((n) => n.is('chat-who-name')).map((n) => n.textContent), ['Amy (you)']);
  // Nobody out of it is offered after @.
  assert.ok(!writer.offers(h0, 'u_amy').some((o) => o.key === 'u_ted'));
});

test('a press of a button whose step no longer waits puts the message as it is now in its place: settled, a routine\'s button still there and working', async () => {
  const cv = 'cv_press';
  const asked = msg(1, { author: { kind: 'home' }, parts: text('Who takes the bins out?'), buttons: [{ id: 'mine', label: 'I will' }, { id: 'routine.r_bins', label: 'Remind me', routine: true }], buttons_until: '2026-12-01T08:00:00.000Z' });
  const page = await opened(cv, header(cv, 1), [asked]);
  // The core answers 409 with the message as it is now: the answer's button gone, the routine's kept, settled.
  const now = { ...asked, rev: 2, buttons: [{ id: 'routine.r_bins', label: 'Remind me', routine: true }], no_longer_asked: true };
  answers((m, p) => (p.endsWith('/m_1/answer') ? { refusedWith: 409, error: { code: 'conflict', message: 'no longer waits', current: now } } : {}));
  button(items(page)[0], 'I will').click();
  await settle();
  const it = items(page)[0];
  assert.match(it.textContent, /No longer asked/);
  assert.equal(button(it, 'I will'), undefined);
  // Both shown: that it is no longer asked, and the routine's button, which still works.
  const remind = button(it, 'Remind me');
  assert.ok(remind);
  assert.equal(toasts.value.length, 0);
  answers((m, p) => (p.endsWith('/m_1/answer') ? { epoch: E, message: { ...now, rev: 3 } } : {}));
  remind.click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'POST', path: `/chat/conversations/${cv}/messages/m_1/answer`, body: { button: 'routine.r_bins' } });
  // A conflict without the message (buttons that no longer work at all) is said.
  answers((m, p) => (p.endsWith('/m_1/answer') ? refused(409, 'conflict') : {}));
  button(items(page)[0], 'Remind me').click();
  await settle();
  assert.equal(toasts.value.length, 1);
});

test('inside the phone app, saving is a plain navigation to the file, which the app takes and streams to disk; a browser reads it with the session', async () => {
  const { createElement } = document;
  const links = [];
  document.createElement = (n) => {
    const e = createElement(n);
    if (n === 'a') e.click = () => links.push({ href: e.href, download: e.download });
    return e;
  };
  const ua = navigator.userAgent;
  try {
    navigator.userAgent = 'Mozilla/5.0 (Linux; Android 15) AppleWebKit/537.36 Chrome/131.0 Mobile Safari/537.36 homesm-android/0.1.0';
    const page = await draw(h(who.WhoReads, { h: header('cv_app', 4), me: 'u_amy', close: () => {} }));
    requests.length = 0;
    button(page, 'Save this conversation').click();
    await settle();
    // No download attribute set: the web view then asks the app, which takes the link.
    assert.deepEqual(links, [{ href: '/api/v1/chat/conversations/cv_app/export', download: undefined }]);
    // The page reads nothing itself: the app does.
    assert.equal(requests.filter((r) => r.path.endsWith('/export')).length, 0);
  } finally {
    navigator.userAgent = ua;
    document.createElement = createElement;
  }
});

// ---------------------------------------------------------------- scrolling up and coming back

/** IntersectionObserver as a browser has it: the test says when an observed element comes into view. */
const observers = [];
globalThis.IntersectionObserver = class {
  constructor(f) {
    this.f = f;
    this.els = [];
    observers.push(this);
  }
  observe(el) {
    this.els.push(el);
  }
  disconnect() {
    this.off = true;
  }
};
/** The element that holds a button with these words comes into view. */
function inView(page, words) {
  const el = page.all((n) => n.is('chat-older') && n.textContent.includes(words))[0];
  assert.ok(el, `"${words}" is drawn`);
  const live = observers.filter((o) => !o.off && o.els.includes(el));
  assert.ok(live.length, `"${words}" is observed`);
  for (const o of live) o.f([{ isIntersecting: true, target: el }]);
}
/** The words of a drawn message end with its own: "m1851". */
const endsWith = (el, words) => assert.ok(el.textContent.endsWith(words), `${el.textContent} ends with ${words}`);

test('earlier messages load when the top comes into view, the button stays for a keyboard; past the copy\'s limit the newest end goes, and comes back with since', async () => {
  const scrolls = [];
  const before = globalThis.addEventListener;
  globalThis.addEventListener = (type, f) => type === 'scroll' && scrolls.push(f);
  const N = 3000;
  const range = (a, b) => Array.from({ length: b - a + 1 }, (_, i) => a + i);
  answers((m, p) => {
    const b = /messages\?before=(\d+)/.exec(p);
    if (m !== 'GET' || !b) return {};
    const to = Number(b[1]) - 1;
    return { epoch: E, conversation: header('cv_up', N), messages: range(Math.max(1, to - 99), to).map((x) => msg(x)), more: to > 100, expired_before: 0 };
  });
  const page = await opened('cv_up', header('cv_up', N), range(N - 49, N).map((x) => msg(x)), true);
  assert.equal(button(page, 'Show earlier messages')?.localName, 'button', 'the button for a keyboard');
  inView(page, 'Show earlier messages');
  await settle();
  assert.equal(requests.at(-1).path, `/chat/conversations/cv_up/messages?before=${N - 49}`);
  assert.equal(items(page).length, 150);
  // The top is still in view after a page: observed again, it asks for the next one.
  inView(page, 'Show earlier messages');
  await settle();
  assert.equal(requests.at(-1).path, `/chat/conversations/cv_up/messages?before=${N - 149}`);
  // Further up than a copy holds: the page read is kept, the newest end goes.
  for (let i = 0; i < 9; i++) {
    inView(page, 'Show earlier messages');
    await settle(30);
  }
  const shown = items(page);
  assert.equal(shown.length, store.heldOf('cv_up').copy.messages.size);
  assert.ok(shown.length <= 1000);
  endsWith(shown[0], `m${N - 1149}`);
  assert.ok(button(page, 'Show newer messages'), 'the end offers the newer ones');
  // Back at the end: only after the person scrolled does it come by itself; then since from the newest drawn.
  const top = store.heldOf('cv_up').copy.list().at(-1).place;
  socket().got.length = 0;
  inView(page, 'Show newer messages');
  assert.equal(socket().got.length, 0);
  for (const f of scrolls) f();
  inView(page, 'Show newer messages');
  assert.deepEqual(socket().got.at(-1), { op: 'resync', topic: 'chat:cv_up', since: top });
  socket().say({ type: 'state', topic: 'chat:cv_up', data: { epoch: E, conversation: header('cv_up', N), messages: range(top + 1, N).map((x) => msg(x)), more: false, upto: N, expired_before: 0 } });
  await settle();
  endsWith(items(page).at(-1), `m${N}`);
  assert.equal(button(page, 'Show newer messages'), undefined);
  globalThis.addEventListener = before;
});

test('a conversation opened at a message reads the page around it and gives that message the focus', async () => {
  const range = (a, b) => Array.from({ length: b - a + 1 }, (_, i) => a + i);
  answers((m, p) => (m === 'GET' && p.includes('around=m_120') ? { epoch: E, conversation: header('cv_far', 500), messages: range(95, 145).map((x) => msg(x)), more: true, expired_before: 0 } : {}));
  store.target.value = { cv: 'cv_far', id: 'm_120' };
  const page = await opened('cv_far', header('cv_far', 500), range(451, 500).map((x) => msg(x)), true);
  await settle();
  assert.ok(requests.some((r) => r.path === '/chat/conversations/cv_far/messages?around=m_120'));
  assert.equal(store.target.value, undefined);
  const found = items(page).find((n) => n.attributes['data-id'] === 'm_120');
  assert.ok(found);
  assert.equal(found.attributes.tabindex ?? found.attributes.tabIndex, '0', 'the found message has the focus');
  assert.ok(button(page, 'Show newer messages'), 'the newer ones are left to come back to');
});

// ---------------------------------------------------------------- search

test('the words around a find are found after one fold, a word or its start, and cut with … on each side', async () => {
  const search = await load('/src/chat/Search.tsx');
  assert.equal(search.fold('Čaj  OB   Petih'), 'caj ob petih');
  assert.deepEqual(search.wordsAround('Pridem na čaj ob petih', 'CAJ'), { before: 'Pridem na ', found: 'čaj', after: ' ob petih' });
  // The start of a word before a place inside one.
  assert.deepEqual(search.wordsAround('the bakery and the bake sale', 'bake'), { before: 'the ', found: 'bake', after: 'ry and the bake sale' });
  const long = `${'a'.repeat(60)} needle ${'b'.repeat(60)}`;
  const w = search.wordsAround(long, 'needle');
  assert.equal(w.found, 'needle');
  assert.equal(w.before, `…${'a'.repeat(search.AROUND - 1)} `);
  assert.equal(w.after, ` ${'b'.repeat(search.AROUND - 1)}…`);
  // Emoji count as one character each, and nothing found shows the start.
  assert.deepEqual(search.wordsAround('🙂 hi', 'hi'), { before: '🙂 ', found: 'hi', after: '' });
  assert.deepEqual(search.wordsAround('nothing here', 'zebra'), { before: '', found: '', after: 'nothing here' });
});

test('search shows results by conversation with writer, time and the words around the find, its writers named as the answer names them, and a tap opens the conversation at that message', async () => {
  const found = (cv, id, place, words, author = { kind: 'person', id: 'u_bob' }) => ({ ...msg(place, { id, author, parts: text(words) }), conversation: cv });
  let tries = 0;
  answers((m, p) => {
    if (!p.startsWith('/chat/search')) return {};
    tries++;
    if (p.includes('before=')) return { epoch: E, results: [found('cv_trip', 'm_3', 3, 'old bread news', { kind: 'person', id: 'u_eva' })], more: false, reached: '2025-11-24T08:00:00.000Z', people: [{ id: 'u_eva', name: 'Eva', colour: 'teal', gone: true }] };
    return { epoch: E, results: [found('cv_trip', 'm_9', 9, 'Buy bread on the way'), found('cv_fam', 'm_7', 7, 'Bread is in the oven', { kind: 'person', id: 'u_ted' }), found('cv_trip', 'm_5', 5, 'bread again', { kind: 'person', id: 'u_amy' })], more: true, people: [{ id: 'u_bob', name: 'Bob', colour: 'amber' }, { id: 'u_ted', name: 'Ted', colour: 'blue' }, { id: 'u_amy', name: 'Amy', colour: 'teal' }] };
  });
  // Search's part, loaded when its field is first used, is read in before the page is drawn: its loading does not race the test.
  await load('/src/chat/Search.tsx');
  const page = await draw(h(list.ListPage, {}));
  socket().say({ type: 'state', topic: 'chats', data: { epoch: E, conversations: [{ id: 'cv_trip', kind: 'group', epoch: E, name: 'Trip', faces: [people[1]] }, { id: 'cv_fam', kind: 'home', epoch: E, name: null }] } });
  await settle(30);
  const input = page.all((n) => n.localName === 'input' && n.attributes.type === 'search')[0];
  assert.equal(input.attributes.maxlength ?? input.attributes.maxLength, '100');
  input.fire('input', { target: { value: 'BREAD' } });
  await settle(20);
  const form = page.all((n) => n.localName === 'form' && n.attributes.role === 'search')[0];
  form.fire('submit');
  // One at a time: a second press while the first is asked sends nothing.
  form.fire('submit');
  await settle();
  assert.equal(tries, 1);
  assert.equal(requests.find((r) => r.path.startsWith('/chat/search')).path, '/chat/search?q=BREAD');
  const groups = page.all((n) => n.is('chat-found'));
  assert.deepEqual(groups.map((g) => g.all((n) => n.is('chat-found-name'))[0].textContent), ['Trip', 'Family']);
  const rows = groups[0].all((n) => n.is('chat-found-one'));
  assert.deepEqual(rows.map((r) => r.all((n) => n.is('chat-row-name'))[0].textContent), ['Bob', 'You']);
  assert.equal(groups[1].all((n) => n.is('chat-row-name'))[0].textContent, 'Ted', 'a writer the summary does not carry, as the answer names them');
  assert.ok(!requests.some((r) => r.path === '/chat/people'), 'nothing else is read for their names');
  assert.equal(rows[0].all((n) => n.localName === 'mark')[0].textContent, 'bread');
  assert.match(rows[0].textContent, /Buy bread on the way/);
  assert.ok(rows[0].all((n) => n.localName === 'time')[0]);
  // More: older ones, after the last one's conversation and place.
  button(page, 'More results').click();
  await settle();
  assert.equal(requests.filter((r) => r.path.startsWith('/chat/search')).at(-1).path, '/chat/search?q=BREAD&conversation=cv_trip&before=5');
  assert.match(page.textContent, /old bread news/);
  // One no longer here, by the name their messages stay under.
  assert.ok(page.all((n) => n.is('chat-row-name')).some((n) => n.textContent === 'Eva (no longer here)'));
  assert.match(page.textContent, /Looked back to/);
  assert.equal(button(page, 'More results'), undefined);
  // A tap opens the conversation at that message.
  // The page's address changes as a browser changes it.
  globalThis.dispatchEvent ??= () => true;
  page.all((n) => n.is('chat-found-one') && n.textContent.includes('Bread is in the oven'))[0].click();
  assert.deepEqual(store.target.value, { cv: 'cv_fam', id: 'm_7' });
  store.target.value = undefined;
});

test('search is loaded when its field is first used: what was typed before it is in stays in its field, and a search asked meanwhile goes once', async () => {
  answers((m, p) => (p.startsWith('/chat/search') ? { epoch: E, results: [], more: false } : p === '/chat/people' ? [] : {}));
  // Search's part, loaded when its field is first used, is read in before the page is drawn: its loading does not race the test.
  await load('/src/chat/Search.tsx');
  const page = await draw(h(list.ListPage, {}));
  const before = requests.length;
  const door = page.all((n) => n.localName === 'input' && n.attributes.type === 'search')[0];
  assert.equal(door.attributes.maxlength ?? door.attributes.maxLength, '100');
  // Focused and typed into at once, then asked, before search's part is in.
  door.fire('focus');
  door.fire('input', { target: { value: 'soup' } });
  page.all((n) => n.localName === 'form' && n.attributes.role === 'search')[0].fire('submit');
  assert.equal(requests.slice(before).filter((r) => r.path.startsWith('/chat/search')).length, 0, 'nothing is asked before search is in');
  await settle(400);
  const field = page.all((n) => n.localName === 'input' && n.attributes.type === 'search')[0];
  assert.equal(field.value ?? field.attributes.value, 'soup');
  assert.deepEqual(requests.slice(before).filter((r) => r.path.startsWith('/chat/search')).map((r) => r.path), ['/chat/search?q=soup']);
  assert.match(page.textContent, /Nothing found for “soup”\./);
});

test('while another search of the installation runs, a search goes again after the time the core said', async () => {
  let tries = 0;
  answers((m, p) => {
    if (!p.startsWith('/chat/search')) return p === '/chat/people' ? [] : {};
    tries++;
    return tries === 1 ? { refusedWith: 429, error: { code: 'limit_reached', message: 'busy', limit: 'chat_search', retry_after_s: 1 } } : { epoch: E, results: [], more: false };
  });
  // Search's part, loaded when its field is first used, is read in before the page is drawn: its loading does not race the test.
  await load('/src/chat/Search.tsx');
  const page = await draw(h(list.ListPage, {}));
  page.all((n) => n.localName === 'input' && n.attributes.type === 'search')[0].fire('input', { target: { value: 'tea' } });
  await settle(20);
  page.all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.equal(tries, 1);
  assert.match(page.textContent, /Another search is running/);
  await settle(700);
  assert.equal(tries, 1, 'not before the second the core said');
  await settle(500);
  assert.equal(tries, 2);
  assert.match(page.textContent, /Nothing found for “tea”\./);
  assert.doesNotMatch(page.textContent, /Another search is running/);
});

// ---------------------------------------------------------------- the row Home

const note = (id, at, extra = {}) => ({ id, at, title: `Title ${id}`, message: `Words ${id}`, importance: 'normal', ...extra });

test('the row Home is first, before Family, with the home\'s face, the last notification\'s first line and how many wait', async () => {
  const notes = (await load('/src/state/notifications.ts')).notifications;
  notes.value = [
    note('n_3', '2026-11-24T11:00:00Z', { title: 'Washing done' }),
    note('n_2', '2026-11-24T10:00:00Z', { actions: [{ id: 'yes', label: 'Yes' }] }),
    note('n_1', '2026-11-24T09:00:00Z', { actions: [{ id: 'yes', label: 'Yes' }] }),
    note('n_0', '2026-11-24T08:00:00Z', { actions: [{ id: 'yes', label: 'Yes' }], answered: 'yes' }),
  ];
  const page = await draw(h(list.ListPage, { now: Date.parse('2026-11-24T12:00:00Z') }));
  socket().say({ type: 'state', topic: 'chats', data: { epoch: E, conversations: [{ id: 'cv_fam', kind: 'home', epoch: E, name: null }] } });
  await settle(30);
  const rows = page.all((n) => n.is('chat-row'));
  assert.deepEqual(rows.map((r) => r.all((n) => n.is('chat-row-name'))[0].textContent), ['Home', 'Family']);
  assert.ok(rows[0].all((n) => n.is('chat-group-face')).length, "the home's face");
  assert.match(rows[0].textContent, /Washing done/);
  assert.match(rows[0].textContent, /2 wait for you/);
  notes.value = [];
});

test('the row Home draws the notifications as messages by the home, oldest first, what waits on top, answered through the notifications\' route, with no writing field', async () => {
  const notes = (await load('/src/state/notifications.ts')).notifications;
  const list_ = [
    note('n_late', '2026-11-24T11:00:00Z', { importance: 'high', title: 'Leak in the kitchen', message: 'Water under the sink' }),
    note('n_ask', '2026-11-24T10:00:00Z', { title: 'Close the garage?', actions: [{ id: 'close', label: 'Close' }, { id: 'leave', label: 'Leave it' }] }),
    note('n_done', '2026-11-24T09:00:00Z', { title: 'Lights on?', actions: [{ id: 'on', label: 'Turn on' }], answered: 'on' }),
    note('n_early', '2026-11-24T08:00:00Z', { title: undefined, message: 'Good morning' }),
  ];
  answers((m, p) => (p === '/notifications' ? list_ : {}));
  const before = socket().got.length;
  const page = await draw(h(homeRow.HomePage, {}));
  await settle();
  // What waits stands above the rest; the rest is oldest first.
  const [waiting, stream] = page.all((n) => n.localName === 'ol' && n.is('chat-list'));
  assert.deepEqual(waiting.all((n) => n.is('chat-note')).map((n) => n.attributes['data-id']), ['n_ask']);
  assert.deepEqual(stream.all((n) => n.is('chat-note')).map((n) => n.attributes['data-id']), ['n_early', 'n_done', 'n_late']);
  const [early, done_, late] = stream.all((n) => n.is('chat-note'));
  assert.match(early.textContent, /Good morning/);
  assert.match(late.textContent, /Leak in the kitchen/);
  assert.match(late.textContent, /Water under the sink/);
  assert.match(late.textContent, /Important/);
  assert.ok(late.all((n) => n.localName === 'time')[0]);
  // The answer given, not who gave it; no picture anywhere.
  assert.match(done_.textContent, /Answered: Turn on/);
  assert.equal(page.all((n) => n.localName === 'img').length, 0);
  // No writing field.
  assert.equal(page.all((n) => n.localName === 'textarea' || n.localName === 'input').length, 0);
  // Answering is the notifications' own route.
  button(waiting, 'Close').click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'POST', path: '/notifications/n_ask/answer', body: { action: 'close' } });
  // Dismissing too, as on the Notifications page.
  button(late, 'Dismiss').click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'POST', path: '/notifications/n_late/answer', body: {} });
  // Nothing of chat's was asked or followed.
  assert.equal(requests.filter((r) => r.path.startsWith('/chat')).length, 0);
  assert.equal(socket().got.slice(before).filter((g) => JSON.stringify(g).includes('chat')).length, 0);
  notes.value = [];
});

test('four of the same from one automation in a row are drawn as one with how many and the last time; opening it shows each', async () => {
  const notes = (await load('/src/state/notifications.ts')).notifications;
  const same = (id, at) => note(id, at, { title: 'Door open', message: 'The back door is open', cause: { by: 'rule', id: 'door' } });
  const list_ = [
    same('n_4', '2026-11-24T18:42:00Z'),
    same('n_3', '2026-11-24T18:30:00Z'),
    same('n_2', '2026-11-24T18:20:00Z'),
    same('n_1', '2026-11-24T18:10:00Z'),
    note('n_0', '2026-11-24T18:00:00Z', { title: 'Door open', message: 'The back door is open', cause: { by: 'rule', id: 'other' } }),
  ];
  answers((m, p) => (p === '/notifications' ? list_ : {}));
  const page = await draw(h(homeRow.HomePage, {}));
  await settle();
  const shown = page.all((n) => n.is('chat-note'));
  assert.deepEqual(shown.map((n) => n.attributes['data-id']), ['n_0', 'n_4'], 'another automation is not folded in');
  const times = shown[1].all((n) => n.localName === 'button' && /^4 times, last \S/.test(n.textContent.trim()))[0];
  assert.ok(times, '"4 times, last …"');
  assert.equal(times.attributes['aria-expanded'], 'false');
  times.click();
  await settle();
  assert.equal(page.all((n) => n.is('chat-note-each'))[0].all((n) => n.localName === 'li').length, 4);
  // Dismissing the one drawn dismisses each of them.
  requests.length = 0;
  button(shown[1], 'Dismiss').click();
  await settle();
  assert.deepEqual(requests.map((r) => r.path).sort(), ['/notifications/n_1/answer', '/notifications/n_2/answer', '/notifications/n_3/answer', '/notifications/n_4/answer']);
  assert.deepEqual(homeRow.runsOf(list_).map((r) => r.length), [1, 4]);
  notes.value = [];
});

test('the path /chat/notifications draws the row Home', async () => {
  const notes = (await load('/src/state/notifications.ts')).notifications;
  answers((m, p) => (p === '/notifications' ? [note('n_1', '2026-11-24T08:00:00Z', { title: 'Hello from home' })] : {}));
  location.pathname = '/chat/notifications';
  const page = await draw(h(pages.ChatPage, { params: {} }));
  await settle();
  location.pathname = '/';
  assert.match(page.textContent, /Hello from home/);
  assert.match(page.textContent, /What the home tells you/);
  notes.value = [];
});

test('a guest, whom the people name nobody, sees the pictures chat gives with its people: in the list, and in a conversation by its writers and where one is mentioned', async () => {
  system.people.value = undefined;
  answers((m, p) => (p === '/people' ? [{ id: 'u_amy', name: 'Amy' }] : {}));
  const bob = { ...people[1], picture: 'b7' };
  const of = (page) => page.all((n) => n.localName === 'img' && /\/people\//.test(n.attributes.src ?? '')).map((n) => n.attributes.src.replace(/^.*(\/people\/)/, '$1'));
  const page = await draw(h(list.ListPage, { now: Date.parse('2026-11-24T12:00:00Z') }));
  await tick();
  socket().say({ type: 'state', topic: 'chats', data: { epoch: E, conversations: [{ id: 'cv_trip', kind: 'group', epoch: E, name: 'Trip', faces: [bob, people[2]], unread: 0 }] } });
  await settle();
  assert.deepEqual(of(page), ['/people/u_bob/picture?v=b7'], 'Ted, without one, has his initials');
  render(null, page);
  const open = await opened('cv_faces', header('cv_faces', 2, { people: [people[0], bob, people[2]] }), [msg(1), msg(2, { author: { kind: 'person', id: 'u_ted' } })]);
  assert.deepEqual(of(open), ['/people/u_bob/picture?v=b7']);
  assert.equal(writer.offers(header('cv_faces', 2, { people: [people[0], bob] }), 'u_amy').find((o) => o.key === 'u_bob')?.person.picture, 'b7');
  // His picture taken away: his initials again, with the conversation's next header.
  socket().say({ type: 'changed', topic: 'chat:cv_faces', data: { seq: 3, epoch: E, conversation: header('cv_faces', 3) } });
  await settle();
  assert.deepEqual(of(open), []);
});
