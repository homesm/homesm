// Chat on the one event connection (chat/store.ts, state/chat.ts): a
// conversation's topic held only while it is open and subscribed again with
// `since`, a hole asked for with `resync`, read marks sent with the epoch,
// writing marks at most once in 3 s and shown for the time the frame says,
// being out deleting the copy, what waited and the unsent text, what waits
// sent when the home answers, and the badge.
import assert from 'node:assert/strict';
import { after, before, beforeEach, mock, test } from 'node:test';
import { answers, done, load, refused, requests, settle, sockets } from './harness.mjs';

// The browser's local storage, kept for the test.
const kept = new Map();
globalThis.localStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, String(v)), removeItem: (k) => kept.delete(k) };

let live, store, system, toasts, badge, notifications;
const E = 'k3m9q2rt7a4x';
const tick = () => new Promise((r) => setImmediate(r));
const socket = () => sockets.at(-1);
const last = () => socket().got.at(-1);
const header = (seq, extra = {}) => ({
  id: 'cv_trip',
  kind: 'group',
  scope: 'home',
  name: 'Trip',
  members: [],
  people: [
    { id: 'u_amy', name: 'Amy', colour: 'teal' },
    { id: 'u_bob', name: 'Bob', colour: 'amber' },
  ],
  seq,
  epoch: E,
  expired_before: 0,
  start: 0,
  pins: [],
  mine: { alerts: 'all' },
  ...extra,
});
const msg = (place, extra = {}) => ({ id: `m_${place}`, place, rev: place, at: '2026-11-24T08:00:00.000Z', kind: 'text', author: { kind: 'person', id: 'u_bob' }, parts: [{ kind: 'text', text: `m${place}`, alt: `m${place}` }], ...extra });

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'control' }, chat: true };
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', chat: true });
  toasts = (await load('/src/state/toasts.ts')).toasts;
  notifications = (await load('/src/state/notifications.ts')).notifications;
  badge = await load('/src/state/chat.ts');
  store = await load('/src/chat/store.ts');
  // Loaded once here, so that an alert shows without waiting for the part to be read.
  await load('/src/chat/alerts.ts');
  live.startEvents();
  socket().open();
});
after(done);
beforeEach(() => {
  requests.length = 0;
  toasts.value = [];
});

test('the badge holds chat_count while chat shows, and counts unread, mentions and notifications that wait', async () => {
  await tick();
  assert.deepEqual(last(), { op: 'sub', topics: ['chat_count'] });
  socket().say({ type: 'state', topic: 'chat_count', data: { unread: 2, mentions: 1 } });
  notifications.value = [
    { id: 'n_1', at: '2026-11-24T08:00:00.000Z', title: 'Washing', message: 'Done', importance: 'normal', actions: [{ id: 'mine', label: 'I will' }] },
    { id: 'n_2', at: '2026-11-24T08:00:00.000Z', title: 'Door', message: 'Open', importance: 'normal' },
    { id: 'n_3', at: '2026-11-24T08:00:00.000Z', title: 'Old', message: 'Answered', importance: 'normal', actions: [{ id: 'ok', label: 'OK' }], answered: 'ok' },
  ];
  assert.equal(badge.chatBadge.value, 4);
  // Chat turned off: no badge, and the count is let go.
  system.setSystem({ ...system.system.value, chat: undefined });
  assert.equal(badge.chatBadge.value, 0);
  assert.equal(badge.chatCount.value, undefined);
  system.setSystem({ ...system.system.value, chat: true });
});

test('a conversation is held while open: first in full, again with since; a hole asks again from the last number', async () => {
  const { held, close } = store.open('cv_trip');
  await tick();
  assert.deepEqual(last(), { op: 'sub', topics: ['chat:cv_trip'] });
  socket().say({ type: 'state', topic: 'chat:cv_trip', data: { epoch: E, conversation: header(3), messages: [msg(1), msg(2), msg(3)], more: false, expired_before: 0 } });
  assert.equal(held.tick.value, held.copy.version);
  assert.deepEqual(
    held.copy.list().map((m) => m.place),
    [1, 2, 3],
  );
  socket().say({ type: 'changed', topic: 'chat:cv_trip', data: { epoch: E, seq: 5, message: msg(5) } });
  assert.deepEqual(last(), { op: 'resync', topic: 'chat:cv_trip', since: 3 });
  socket().say({ type: 'state', topic: 'chat:cv_trip', data: { epoch: E, conversation: header(5), messages: [msg(4), msg(5)], more: false, upto: 5, expired_before: 0 } });
  assert.equal(held.copy.last, 5);
  // Closed: let go of 10 s later; opened again, subscribed with since.
  mock.timers.enable({ apis: ['setTimeout'] });
  try {
    close();
    mock.timers.tick(10_000);
    assert.deepEqual(last(), { op: 'unsub', topics: ['chat:cv_trip'] });
  } finally {
    mock.timers.reset();
  }
  const again = store.open('cv_trip');
  await tick();
  assert.deepEqual(last(), { op: 'sub', topics: ['chat:cv_trip'], since: { 'chat:cv_trip': 5 } });
  // The core tells this topic alone to load again.
  socket().say({ type: 'reload', topic: 'chat:cv_trip' });
  assert.deepEqual(last(), { op: 'sub', topics: ['chat:cv_trip'], since: { 'chat:cv_trip': 5 } });
  socket().say({ type: 'state', topic: 'chat:cv_trip', data: { epoch: E, conversation: header(5), messages: [], more: false, upto: 5, expired_before: 0 } });
  again.close();
});

test('read marks go with the epoch, at most once in 2 s, and never from a page in panel mode', async () => {
  const { close } = store.open('cv_trip');
  answers(() => undefined);
  mock.timers.enable({ apis: ['setTimeout'] });
  try {
    store.seen('cv_trip', 4, 100_000);
    store.seen('cv_trip', 5, 100_500);
    assert.deepEqual(
      requests.map((r) => [r.method, r.path, r.body]),
      [['POST', '/chat/conversations/cv_trip/read', { seq: 4, epoch: E }]],
    );
    // A mark beyond what the copy has goes as the last number it applied.
    store.seen('cv_trip', 9, 100_600);
    mock.timers.tick(2000);
    await tick();
    assert.deepEqual(requests.at(-1).body, { seq: 5, epoch: E });
    assert.equal(requests.length, 2);
  } finally {
    mock.timers.reset();
  }
  const panel = await load('/src/state/panel.ts');
  panel.panel.value = { page: '', id: 'pn_kitchen' };
  socket().open();
  store.seen('cv_trip', 5, 200_000);
  assert.equal(requests.length, 2);
  // Nor from a panel the hub does not know.
  panel.panel.value = { page: '' };
  socket().open();
  store.seen('cv_trip', 5, 200_000);
  assert.equal(requests.length, 2);
  // Panel mode left: the connection is the person's own again, and the conversation is caught up on it.
  panel.panel.value = null;
  socket().open();
  assert.deepEqual(last(), { op: 'sub', topics: ['chat_count', 'chat:cv_trip'], since: { 'chat:cv_trip': 5 } });
  socket().say({ type: 'state', topic: 'chat:cv_trip', data: { epoch: E, conversation: header(5), messages: [], more: false, upto: 5, expired_before: 0 } });
  close();
});

test('writing marks are sent at most once in 3 s; one received is shown for its time, and a message clears it', async () => {
  const { held, close } = store.open('cv_trip');
  store.writing('cv_trip', 50_000);
  store.writing('cv_trip', 52_999);
  store.writing('cv_trip', 53_000);
  assert.deepEqual(
    socket().got.filter((m) => m.op === 'typing'),
    [
      { op: 'typing', conversation: 'cv_trip' },
      { op: 'typing', conversation: 'cv_trip' },
    ],
  );
  socket().say({ type: 'typing', data: { conversation: 'cv_trip', by: 'u_bob', ttl_ms: 6000 } });
  assert.deepEqual(held.typing.value, ['u_bob']);
  socket().say({ type: 'changed', topic: 'chat:cv_trip', data: { epoch: E, seq: 6, message: msg(6) } });
  assert.deepEqual(held.typing.value, []);
  // Its time passes on an exact timer.
  mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  try {
    socket().say({ type: 'typing', data: { conversation: 'cv_trip', by: 'u_bob', ttl_ms: 6000 } });
    assert.deepEqual(held.typing.value, ['u_bob']);
    mock.timers.tick(5999);
    assert.deepEqual(held.typing.value, ['u_bob']);
    mock.timers.tick(1);
    assert.deepEqual(held.typing.value, []);
  } finally {
    mock.timers.reset();
  }
  // A read mark of another person moves theirs.
  socket().say({ type: 'read', data: { conversation: 'cv_trip', epoch: E, by: 'u_bob', seq: 6 } });
  assert.deepEqual(held.copy.header.read, [{ person: 'u_bob', seq: 6 }]);
  close();
});

test('what the person writes waits and goes when the home answers; a refusal shows as not sent', async () => {
  const { held, close } = store.open('cv_trip');
  let n = 7;
  answers((method, path, body) => {
    if (method !== 'POST' || !path.endsWith('/messages')) return undefined;
    if (body.parts[0].text === 'no') return refused(400, 'invalid');
    return { epoch: E, message: { ...msg(n++), author: { kind: 'person', id: 'u_amy' }, client_id: body.client_id, parts: body.parts } };
  });
  const w = store.write('cv_trip', [{ kind: 'text', text: 'on my way' }]);
  assert.equal(typeof w, 'object');
  await settle(50);
  const sent = requests.find((r) => r.path === '/chat/conversations/cv_trip/messages');
  assert.equal(sent.body.client_id, w.key);
  assert.equal(sent.body.waited, undefined, 'sent at once: it says no wait');
  assert.ok(held.copy.messages.has('m_7'), 'the answer is in the copy');
  assert.deepEqual(store.waiting('cv_trip'), []);
  store.write('cv_trip', [{ kind: 'text', text: 'no' }]);
  await settle(50);
  assert.deepEqual(
    store.waiting('cv_trip').map((x) => [x.parts[0].text, x.state, x.why]),
    [['no', 'not_sent', 'invalid']],
  );
  close();
});

test('a message written while the home cannot be reached says how long it waited when it goes, however soon', async () => {
  let n = 20;
  answers((method, path, body) => (method === 'POST' && path.endsWith('/messages') ? { epoch: E, message: { ...msg(n++), author: { kind: 'person', id: 'u_amy' }, client_id: body.client_id, parts: body.parts } } : undefined));
  live.stopEvents();
  requests.length = 0;
  let w;
  try {
    w = store.write('cv_away', [{ kind: 'text', text: 'written away' }]);
  } finally {
    live.startEvents();
    socket().open();
  }
  assert.equal(typeof w, 'object');
  assert.equal(w.late, true, 'it waits on the device');
  await settle(50);
  const sent = requests.filter((r) => r.method === 'POST' && r.path === '/chat/conversations/cv_away/messages');
  assert.ok(sent.length >= 1);
  assert.match(sent.at(-1).body.waited, /^PT\d+S$/);
  assert.deepEqual(store.waiting('cv_away'), []);
});

test('being out deletes the copy, what waited and the unsent text, and says so', async () => {
  const { held, close } = store.open('cv_trip');
  store.drafts().set('cv_trip', 'half a thought');
  answers(() => refused(503, 'internal'));
  store.write('cv_trip', [{ kind: 'text', text: 'waits' }]);
  await settle(50);
  assert.equal(store.waiting('cv_trip').length, 2, 'the refused one and the one that waits');
  socket().say({ type: 'changed', topic: 'chat:cv_trip', data: { epoch: E, seq: 99, out: true } });
  assert.equal(held.copy.out, true);
  assert.equal(held.copy.messages.size, 0);
  assert.deepEqual(store.waiting('cv_trip'), []);
  assert.equal(store.drafts().get('cv_trip'), '');
  assert.deepEqual(
    toasts.value.map((t) => t.text),
    ['You are no longer in Trip. The 2 messages that waited to go there are gone.'],
  );
  close();
});

test('the overview follows chats, and a subscription refused with not_member is being out', async () => {
  const stop = store.holdOverview();
  await tick();
  socket().say({
    type: 'state',
    topic: 'chats',
    data: {
      epoch: E,
      conversations: [
        { id: 'cv_trip', epoch: E, kind: 'group', name: 'Trip', last: { at: '2026-11-24T09:00:00.000Z', line: 'x' } },
        { id: 'cv_family', epoch: E, kind: 'home', name: null, last: { at: '2026-11-24T08:00:00.000Z', line: 'y' } },
      ],
    },
  });
  assert.deepEqual(
    store.ordered().map((c) => c.id),
    ['cv_family', 'cv_trip'],
  );
  // Opened again after being out: an empty copy, and the core refuses it.
  const { held, close } = store.open('cv_trip');
  await tick();
  assert.deepEqual(last(), { op: 'sub', topics: ['chat:cv_trip'] });
  socket().say({ type: 'error', topic: 'chat:cv_trip', error: { code: 'not_member', message: 'not_member' } });
  assert.equal(held.copy.out, true);
  assert.deepEqual(
    toasts.value.map((t) => t.text),
    ['You are no longer in Trip.'],
  );
  close();
  socket().say({ type: 'changed', topic: 'chats', data: { id: 'cv_trip', removed: true } });
  assert.deepEqual(
    store.ordered().map((c) => c.id),
    ['cv_family'],
  );
  stop();
});

test('a chat alert is shown as a notification, not inside the phone app; chat_clear takes it down', async () => {
  const alert = { home: 'p_home', conversation: 'cv_trip', name: 'Trip', kind: 'group', message: 'm_8', place: 8, epoch: E, author: { kind: 'person', id: 'u_bob' }, author_name: 'Bob', text: 'Where are you?', picture: false, why: 'all', at: '2026-11-24T09:00:00.000Z' };
  socket().say({ type: 'chat_alert', data: alert });
  await settle(50);
  assert.deepEqual(
    toasts.value.map((t) => [t.text, t.detail]),
    [['Bob in Trip', 'Where are you?']],
  );
  socket().say({ type: 'chat_clear', data: { home: 'p_home', conversation: 'cv_trip', epoch: E, up_to: 7 } });
  await settle(10);
  assert.equal(toasts.value.length, 1, 'settled only up to 7');
  socket().say({ type: 'chat_clear', data: { home: 'p_home', conversation: 'cv_trip', epoch: E, up_to: 8 } });
  await settle(10);
  assert.equal(toasts.value.length, 0);
  navigator.userAgent = 'Mozilla/5.0 (Linux; Android 15) homesm-android/1.4.0';
  socket().say({ type: 'chat_alert', data: alert });
  await settle(50);
  assert.equal(toasts.value.length, 0);
  navigator.userAgent = 'Node';
  // Nor on a page in panel mode, known to the hub or not, should one come.
  const panel = await load('/src/state/panel.ts');
  for (const p of [{ page: '', id: 'pn_kitchen' }, { page: '' }]) {
    panel.panel.value = p;
    socket().open();
    socket().say({ type: 'chat_alert', data: { ...alert, message: 'm_9', place: 9 } });
    await settle(50);
    assert.equal(toasts.value.length, 0, JSON.stringify(p));
  }
  panel.panel.value = null;
  socket().open();
  socket().say({ type: 'chat_alert', data: alert });
  await settle(50);
  assert.equal(toasts.value.length, 1, 'off panel mode again');
  socket().say({ type: 'chat_clear', data: { home: 'p_home', conversation: 'cv_trip', epoch: E, up_to: 8 } });
  await settle(10);
  assert.equal(toasts.value.length, 0);
});

test('a Chat card does not count as its conversation open: it moves no read mark, so its alerts come as usual; the conversation\'s own page does', async () => {
  const alert = { home: 'p_home', conversation: 'cv_card', name: 'Trip', kind: 'group', message: 'm_9', place: 9, epoch: E, author: { kind: 'person', id: 'u_bob' }, author_name: 'Bob', text: 'Hello', picture: false, why: 'all', at: '2026-11-24T09:00:00.000Z' };
  toasts.value = [];
  const card = store.open('cv_card', false);
  await tick();
  assert.equal(store.isOpen('cv_card'), false);
  socket().say({ type: 'chat_alert', data: alert });
  await settle(50);
  assert.deepEqual(toasts.value.map((t) => t.text), ['Bob in Trip']);
  toasts.value = [];
  // Its page open beside the card: no alert, the person reads it there.
  const page = store.open('cv_card');
  assert.equal(store.isOpen('cv_card'), true);
  socket().say({ type: 'chat_alert', data: { ...alert, message: 'm_10', place: 10 } });
  await settle(50);
  assert.deepEqual(toasts.value, []);
  page.close();
  assert.equal(store.isOpen('cv_card'), false, 'the card alone again');
  card.close();
});

test('after another epoch the read mark counts from the new file’s numbers', async () => {
  const { close } = store.open('cv_epoch');
  await tick();
  answers(() => undefined);
  const E2 = 'n7x4q2m9t3k8';
  socket().say({ type: 'state', topic: 'chat:cv_epoch', data: { epoch: E, conversation: header(50, { id: 'cv_epoch' }), messages: [msg(50)], more: true, expired_before: 0 } });
  store.seen('cv_epoch', 50, 300_000);
  assert.deepEqual(requests.at(-1).body, { seq: 50, epoch: E });
  // The chat file was restored: a change of another epoch, the topic loaded again, and its numbers start low.
  socket().say({ type: 'changed', topic: 'chat:cv_epoch', data: { epoch: E2, seq: 4 } });
  assert.deepEqual(last(), { op: 'sub', topics: ['chat:cv_epoch'] });
  socket().say({ type: 'state', topic: 'chat:cv_epoch', data: { epoch: E2, conversation: header(4, { id: 'cv_epoch', epoch: E2 }), messages: [msg(3), msg(4)], more: false, expired_before: 0 } });
  store.seen('cv_epoch', 4, 310_000);
  assert.deepEqual(requests.at(-1).body, { seq: 4, epoch: E2 });
  close();
});

test('a chat file restored with a new epoch: the home\'s chat topics load again, and the open conversation starts anew though the core still held it', async () => {
  const E2 = 'r5t8w2y6u4p9';
  const stopOverview = store.holdOverview();
  await tick();
  const summary = (id, epoch) => ({ id, epoch, kind: 'group', name: id, last: { at: '2026-11-24T09:00:00.000Z', line: 'x' } });
  socket().say({ type: 'state', topic: 'chats', data: { conversations: [summary('cv_rest', E), summary('cv_other', E)] } });
  // A copy kept but not open, of the old file.
  const other = store.open('cv_other');
  await tick();
  socket().say({ type: 'state', topic: 'chat:cv_other', data: { epoch: E, conversation: header(3, { id: 'cv_other' }), messages: [msg(3)], more: false, expired_before: 0 } });
  other.close();
  const { held, close } = store.open('cv_rest');
  await tick();
  const lost = 'ab'.repeat(16);
  socket().say({ type: 'state', topic: 'chat:cv_rest', data: { epoch: E, conversation: header(20, { id: 'cv_rest' }), messages: [msg(19), msg(20, { author: { kind: 'person', id: 'u_amy' }, client_id: lost })], more: false, expired_before: 0 } });
  toasts.value = [];
  // The core opened the restored file: every topic of chat on the connection loads again, each by itself.
  let from = socket().got.length;
  socket().say({ type: 'reload', topic: 'chat:cv_rest' });
  socket().say({ type: 'reload', topic: 'chats' });
  socket().say({ type: 'reload', topic: 'chat_count' });
  assert.deepEqual(socket().got.slice(from), [
    { op: 'sub', topics: ['chat:cv_rest'], since: { 'chat:cv_rest': 20 } },
    { op: 'sub', topics: ['chats'] },
    { op: 'sub', topics: ['chat_count'] },
  ]);
  // The restored file goes beyond 20: the core answers what changed after it, in the new epoch. The copy
  // is of another file: dropped, and the topic, which the core now holds, is left and loaded again in full.
  from = socket().got.length;
  socket().say({ type: 'state', topic: 'chat:cv_rest', data: { epoch: E2, conversation: header(25, { id: 'cv_rest', epoch: E2 }), messages: [msg(25)], more: false, upto: 25, expired_before: 0 } });
  assert.deepEqual(socket().got.slice(from), [
    { op: 'unsub', topics: ['chat:cv_rest'] },
    { op: 'sub', topics: ['chat:cv_rest'] },
  ]);
  socket().say({ type: 'state', topic: 'chat:cv_rest', data: { epoch: E2, conversation: header(25, { id: 'cv_rest', epoch: E2 }), messages: [msg(24), msg(25)], more: false, expired_before: 0 } });
  assert.equal(held.copy.epoch, E2);
  assert.deepEqual(
    held.copy.list().map((m) => m.place),
    [24, 25],
  );
  assert.deepEqual(
    toasts.value.map((t) => t.text),
    ['This conversation was loaded again from the hub. One message you wrote is no longer there: it shows as not sent.'],
  );
  assert.deepEqual(
    store.waiting('cv_rest').map((w) => [w.key, w.state]),
    [[lost, 'not_sent']],
  );
  // The overview of the new file: the copy kept of the old one is let go, to be read anew when opened.
  socket().say({ type: 'state', topic: 'chats', data: { conversations: [summary('cv_rest', E2), summary('cv_other', E2)] } });
  assert.equal(store.heldOf('cv_other').copy.epoch, undefined);
  socket().say({ type: 'state', topic: 'chat_count', data: { unread: 1, mentions: 0 } });
  assert.deepEqual(badge.chatCount.value, { unread: 1, mentions: 0 });
  // Read marks count in the new file's numbers.
  answers(() => undefined);
  requests.length = 0;
  store.seen('cv_rest', 25, 400_000);
  assert.deepEqual(requests.at(-1)?.body, { seq: 25, epoch: E2 });
  store.queue().discard(lost);
  close();
  stopOverview();
});

test("the home's chat erased with chat on: an open conversation that is no more is left, and Family starts anew in the new file, what was written before not shown as unsent", async () => {
  const E3 = 'e9r8a7s6e5d4';
  const trip = store.open('cv_erased');
  const fam = store.open('cv_home2');
  await tick();
  socket().say({ type: 'state', topic: 'chat:cv_erased', data: { epoch: E, conversation: header(4, { id: 'cv_erased', name: 'Ski' }), messages: [msg(4)], more: false, expired_before: 0 } });
  const mine = 'cd'.repeat(16);
  socket().say({
    type: 'state',
    topic: 'chat:cv_home2',
    data: { epoch: E, conversation: header(9, { id: 'cv_home2', kind: 'home', name: null }), messages: [msg(9, { author: { kind: 'person', id: 'u_amy' }, client_id: mine })], more: false, expired_before: 0 },
  });
  toasts.value = [];
  // Every topic of chat on the home's connections is told to load again, each with since.
  const from = socket().got.length;
  socket().say({ type: 'reload', topic: 'chat:cv_erased' });
  socket().say({ type: 'reload', topic: 'chat:cv_home2' });
  assert.deepEqual(socket().got.slice(from), [
    { op: 'sub', topics: ['chat:cv_erased'], since: { 'chat:cv_erased': 4 } },
    { op: 'sub', topics: ['chat:cv_home2'], since: { 'chat:cv_home2': 9 } },
  ]);
  // A conversation that is no more answers not_member: being out.
  socket().say({ type: 'error', topic: 'chat:cv_erased', error: { code: 'not_member', message: 'not_member' } });
  assert.equal(trip.held.copy.out, true);
  assert.deepEqual(
    toasts.value.map((t) => t.text),
    ['You are no longer in Ski.'],
  );
  toasts.value = [];
  // Family is new: another epoch, its first line written at the erase. What the person wrote before it is erased, not unsent.
  socket().say({
    type: 'state',
    topic: 'chat:cv_home2',
    data: {
      epoch: E3,
      conversation: header(1, { id: 'cv_home2', kind: 'home', name: null, epoch: E3 }),
      messages: [{ ...msg(1, { author: { kind: 'home' }, at: '2026-12-01T10:00:00.000Z' }), kind: 'system', parts: undefined, system: { event: 'welcome' } }],
      more: false,
      reset: true,
      expired_before: 0,
    },
  });
  assert.equal(fam.held.copy.epoch, E3);
  assert.deepEqual(
    fam.held.copy.list().map((m) => m.place),
    [1],
  );
  assert.deepEqual(
    toasts.value.map((t) => t.text),
    ['This conversation was loaded again from the hub.'],
  );
  assert.deepEqual(store.waiting('cv_home2'), []);
  trip.close();
  fam.close();
});

test('more conversations open at once than copies are kept: none that is open is let go', async () => {
  const names = Array.from({ length: store.COPIES_MAX + 1 }, (_, i) => `cv_many${i}`);
  const opened = names.map((cv) => store.open(cv));
  await tick();
  const lastOne = opened.at(-1);
  assert.equal(store.heldOf(names.at(-1)), lastOne.held, 'the one opened last is the one held');
  socket().say({ type: 'state', topic: `chat:${names.at(-1)}`, data: { epoch: E, conversation: header(2, { id: names.at(-1) }), messages: [msg(1), msg(2)], more: false, expired_before: 0 } });
  assert.equal(lastOne.held.copy.last, 2, 'its topic still reaches it');
  for (const o of opened) o.close();
});

test('what waits stays waiting through an ended sign-in and goes after the next one; another person signing in here never sends it', async () => {
  const amy = system.session.peek();
  const posts = () => requests.filter((r) => r.method === 'POST' && r.path === '/chat/conversations/cv_held/messages');
  answers((method, path) => (method === 'POST' && path.endsWith('/messages') ? refused(401, 'unauthorized') : undefined));
  const w = store.write('cv_held', [{ kind: 'text', text: 'are you home?' }]);
  await settle(50);
  assert.equal(posts().length, 1);
  assert.deepEqual(store.waiting('cv_held').map((x) => x.state), ['waiting'], 'no refusal: it waits');
  // Held: no timer tries again while nobody is signed in.
  await settle(2300);
  assert.equal(posts().length, 1);
  // Someone else signs in on this browser: their own queue, which holds nothing of Amy's.
  live.stopEvents();
  system.session.value = { person: { id: 'u_bob', name: 'Bob' }, rights: { home: 'control' }, chat: true };
  let n = 40;
  answers((method, path, body) => (method === 'POST' && path.endsWith('/messages') ? { epoch: E, message: { ...msg(n++), client_id: body.client_id, parts: body.parts } } : undefined));
  live.startEvents();
  socket().open();
  await settle(50);
  assert.equal(posts().length, 1, "Amy's message is not sent on Bob's sign-in");
  assert.deepEqual(store.waiting('cv_held'), []);
  // Amy signs in again: it goes, with its key.
  live.stopEvents();
  system.session.value = amy;
  live.startEvents();
  socket().open();
  await settle(50);
  assert.equal(posts().length, 2);
  assert.equal(posts()[1].body.client_id, w.key);
  assert.deepEqual(store.waiting('cv_held'), []);
});

test('another person signing in on this browser starts with no copy, overview, alert or count of the one before; what the device keeps for each stays theirs', async () => {
  const amy = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'control' }, chat: true };
  const bob = { person: { id: 'u_bob', name: 'Bob' }, rights: { home: 'control' }, chat: true };
  const as = (s) => {
    live.stopEvents();
    system.session.value = null;
    system.session.value = s;
    live.startEvents();
    socket().open();
  };
  as(amy);
  toasts.value = [];
  const o = store.open('cv_g');
  await tick();
  const range = (from, to) => Array.from({ length: to - from + 1 }, (_, i) => msg(from + i));
  socket().say({ type: 'state', topic: 'chat:cv_g', data: { epoch: E, conversation: header(500, { id: 'cv_g', start: 0 }), messages: range(470, 500), more: false, expired_before: 0 } });
  socket().say({ type: 'state', topic: 'chats', data: { epoch: E, conversations: [{ id: 'cv_g', epoch: E, kind: 'group', name: 'Trip', unread: 3 }] } });
  socket().say({ type: 'state', topic: 'chat_count', data: { unread: 1, mentions: 1 } });
  socket().say({ type: 'chat_alert', data: { home: 'p_home', conversation: 'cv_amy', name: 'Carl', kind: 'direct', message: 'm_3', place: 3, epoch: E, author: { kind: 'person', id: 'u_carl' }, author_name: 'Carl', text: 'Just us', picture: false, why: 'all', at: '2026-11-24T09:00:00.000Z' } });
  await settle(50);
  assert.deepEqual(toasts.value.map((t) => t.detail), ['Just us']);
  store.drafts().set('cv_g', "Amy's half a thought");
  const actions = await load('/src/chat/Actions.tsx');
  actions.addable.value = [{ id: 'd_amy_list', name: "Amy's list" }];
  o.close();
  assert.equal(store.heldOf('cv_g').copy.list().length, 31);
  // Bob signs in on the same tab.
  as(bob);
  assert.equal(store.overview.value, undefined, 'no overview of Amy');
  assert.equal(badge.chatCount.value, undefined, 'no count of Amy');
  assert.deepEqual(toasts.value, [], "Amy's alert is taken down");
  assert.equal(actions.addable.value, undefined, 'the lists judged by her rights are read anew');
  const from = socket().got.length;
  const b = store.open('cv_g');
  await tick();
  assert.equal(b.held.copy.header, undefined, "no header of Amy's copy");
  assert.equal(b.held.copy.list().length, 0, "no message of Amy's copy");
  assert.deepEqual(socket().got.slice(from), [{ op: 'sub', topics: ['chat:cv_g'] }], 'asked in full, with no since of Amy');
  assert.equal(store.drafts().get('cv_g'), '', "Amy's draft is not Bob's");
  b.close();
  // Signed out: nothing of Bob's either; Amy back finds what her device kept for her.
  live.stopEvents();
  system.session.value = null;
  assert.equal(store.heldOf('cv_g').copy.header, undefined);
  as(amy);
  assert.equal(store.drafts().get('cv_g'), "Amy's half a thought");
  store.drafts().delete('cv_g');
});

test('a message refused with not_member drops what waited there and its unsent text, and says the person is out, as being out does; a state of chats that leaves a conversation out does the same', async () => {
  toasts.value = [];
  const summary = (id, name) => ({ id, epoch: E, kind: 'group', name, last: { at: '2026-11-24T09:00:00.000Z', line: 'x' } });
  socket().say({ type: 'state', topic: 'chats', data: { epoch: E, conversations: [summary('cv_ski', 'Ski trip'), summary('cv_gone', 'Garden')] } });
  answers((method, path) => {
    if (method !== 'POST') return undefined;
    if (path === '/chat/conversations/cv_ski/messages') return refused(404, 'not_member');
    return refused(401, 'unauthorized');
  });
  store.drafts().set('cv_ski', 'and also');
  store.write('cv_ski', [{ kind: 'text', text: 'see you there' }]);
  await settle(50);
  assert.deepEqual(store.waiting('cv_ski'), []);
  assert.equal(store.drafts().get('cv_ski'), '');
  assert.deepEqual(
    toasts.value.map((t) => t.text),
    ['You are no longer in Ski trip. The message that waited to go there is gone.'],
  );
  // Open on the screen: the page shows being out.
  toasts.value = [];
  const o = store.open('cv_ski');
  await tick();
  socket().say({ type: 'state', topic: 'chat:cv_ski', data: { epoch: E, conversation: header(3, { id: 'cv_ski', name: 'Ski trip' }), messages: [msg(3)], more: false, expired_before: 0 } });
  store.write('cv_ski', [{ kind: 'text', text: 'and now?' }]);
  await settle(50);
  assert.equal(o.held.copy.out, true);
  assert.equal(o.held.copy.messages.size, 0);
  assert.deepEqual(store.waiting('cv_ski'), []);
  assert.deepEqual(
    toasts.value.map((t) => t.text),
    ['You are no longer in Ski trip. The message that waited to go there is gone.'],
  );
  o.close();
  // Taken out of Garden while the connection was lost: its new state leaves it out.
  toasts.value = [];
  store.drafts().set('cv_gone', 'half');
  store.write('cv_gone', [{ kind: 'text', text: 'waits for a sign-in' }]);
  await settle(50);
  assert.equal(store.waiting('cv_gone').length, 1);
  live.stopEvents();
  live.startEvents();
  socket().open();
  await settle(50);
  socket().say({ type: 'state', topic: 'chats', data: { epoch: E, conversations: [summary('cv_ski', 'Ski trip')] } });
  assert.deepEqual(store.waiting('cv_gone'), []);
  assert.equal(store.drafts().get('cv_gone'), '');
  assert.deepEqual(
    toasts.value.map((t) => t.text),
    ['You are no longer in Garden. The message that waited to go there is gone.'],
  );
  answers(() => undefined);
});

test("what waits of a person whose sending was under way when another signed in is not sent with the new person's sign-in", async () => {
  const amy = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'control' }, chat: true };
  const posts = () => requests.filter((r) => r.method === 'POST' && r.path === '/chat/conversations/cv_race/messages').map((r) => r.body.parts[0].text);
  let release;
  const slow = new Promise((r) => (release = r));
  let n = 60;
  answers(async (method, path, body) => {
    if (method !== 'POST' || !path.endsWith('/messages')) return undefined;
    if (body.parts[0].text === 'first') await slow;
    return { epoch: E, message: { ...msg(n++), author: { kind: 'person', id: 'u_amy' }, client_id: body.client_id, parts: body.parts } };
  });
  requests.length = 0;
  store.write('cv_race', [{ kind: 'text', text: 'first' }]);
  store.write('cv_race', [{ kind: 'text', text: 'second' }]);
  await settle(20);
  assert.deepEqual(posts(), ['first']);
  // Amy signs out and Bob signs in while her first message is under way.
  live.stopEvents();
  system.session.value = null;
  system.session.value = { person: { id: 'u_bob', name: 'Bob' }, rights: { home: 'control' }, chat: true };
  release();
  await settle(50);
  assert.deepEqual(posts(), ['first'], "Amy's second is not sent as Bob");
  // Amy again: it goes, as hers.
  system.session.value = amy;
  live.startEvents();
  socket().open();
  await settle(50);
  assert.deepEqual(posts(), ['first', 'second']);
  assert.deepEqual(store.waiting('cv_race'), []);
  answers(() => undefined);
});

test('the lists read for one person whose answer comes after another signed in are not offered to the new one', async () => {
  const actions = await load('/src/chat/Actions.tsx');
  const amy = system.session.value;
  let arrive;
  const late = new Promise((r) => (arrive = r));
  answers(async (m, path) => (path === '/lists' ? (await late, [{ id: 'd_amy_list', name: "Amy's list", kind: 'todo', default: false, open: 0, due: 0 }]) : undefined));
  const reading = actions.readLists(true);
  system.session.value = null;
  system.session.value = { person: { id: 'u_bob', name: 'Bob' }, rights: { home: 'control' }, chat: true };
  arrive();
  await reading;
  await settle(20);
  assert.equal(actions.addable.value, undefined, "Amy's lists are not Bob's");
  system.session.value = amy;
  answers(() => undefined);
});

test("the answer to a sending made before another person signed in is dropped: it is never applied to the new person's copy, draft or toasts", async () => {
  const amy = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'control' }, chat: true };
  const bob = { person: { id: 'u_bob', name: 'Bob' }, rights: { home: 'control' }, chat: true };
  const as = (s) => {
    live.stopEvents();
    system.session.value = null;
    system.session.value = s;
    live.startEvents();
    socket().open();
  };
  for (const answer of ['stored', 'not_member', 'forbidden']) {
    as(amy);
    let release;
    const slow = new Promise((r) => (release = r));
    answers(async (method, path, body) => {
      if (method !== 'POST' || !path.endsWith('/messages')) return undefined;
      await slow;
      if (answer === 'not_member') return refused(404, 'not_member');
      if (answer === 'forbidden') return refused(403, 'forbidden');
      return { epoch: E, message: { ...msg(70), author: { kind: 'person', id: 'u_amy' }, client_id: body.client_id, parts: body.parts } };
    });
    store.write('cv_late', [{ kind: 'text', text: `on the way (${answer})` }]);
    await settle(20);
    // Bob signs in while Amy's message is under way, and opens the same conversation.
    as(bob);
    toasts.value = [];
    const o = store.open('cv_late');
    await tick();
    socket().say({ type: 'state', topic: 'chat:cv_late', data: { epoch: E, conversation: header(3, { id: 'cv_late', name: 'Late' }), messages: [msg(3)], more: false, expired_before: 0 } });
    store.drafts().set('cv_late', "Bob's half");
    release();
    await settle(50);
    assert.notEqual(o.held.copy.out, true, `${answer}: Bob is not out`);
    assert.deepEqual([...o.held.copy.messages.values()].map((m) => m.place), [3], `${answer}: Amy's answer is not in Bob's copy`);
    assert.equal(store.drafts().get('cv_late'), "Bob's half", answer);
    assert.deepEqual(toasts.value, [], `${answer}: nothing is said to Bob`);
    o.close();
    store.drafts().delete('cv_late');
  }
  // Amy's own queue kept what it had to: the one refused is hers, not sent.
  as(amy);
  assert.deepEqual(store.waiting('cv_late').map((w) => [w.parts[0].text, w.state]), [['on the way (forbidden)', 'not_sent']]);
  store.discard(store.waiting('cv_late')[0].key);
  answers(() => undefined);
});

test('discarding a message that was not sent sends the reply held for it at once, as a message of its own', async () => {
  const posts = () => requests.filter((r) => r.method === 'POST' && r.path === '/chat/conversations/cv_reply/messages');
  let n = 80;
  answers((method, path, body) => {
    if (method !== 'POST' || !path.endsWith('/messages')) return undefined;
    if (body.parts[0].text === 'refused') return refused(403, 'forbidden');
    return { epoch: E, message: { ...msg(n++), author: { kind: 'person', id: 'u_amy' }, client_id: body.client_id, parts: body.parts } };
  });
  requests.length = 0;
  const first = store.write('cv_reply', [{ kind: 'text', text: 'refused' }]);
  store.write('cv_reply', [{ kind: 'text', text: 'and this' }], { key: first.key });
  await settle(50);
  assert.deepEqual(store.waiting('cv_reply').map((w) => [w.parts[0].text, w.why]), [['refused', 'forbidden'], ['and this', 'reply']]);
  assert.equal(posts().length, 1);
  store.discard(first.key);
  await settle(50);
  assert.equal(posts().length, 2);
  assert.equal(posts()[1].body.parts[0].text, 'and this');
  assert.equal(posts()[1].body.reply_to_key, undefined, 'as a message of its own');
  assert.deepEqual(store.waiting('cv_reply'), []);
  answers(() => undefined);
});
