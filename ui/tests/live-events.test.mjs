// The events client (state/live.ts) on a socket the test plays the core on:
// the topics it had before chat behave as they did (one `sub` without
// `since`, `state` and `changed`, a `reload` of every topic, a topic let go
// 10 s after its last user, a hidden tab letting go of all but a few after a
// minute, a refused topic), and what chat adds: `since` for a
// topic that catches up, client ops, a `reload` of one topic, listeners for a
// kind of message, and chat's overview and count kept in a hidden tab.
import assert from 'node:assert/strict';
import { after, before, mock, test } from 'node:test';
import { done, hide, load, sockets } from './harness.mjs';

let live;
/** Lets the page's queued work run (a `sub` goes out from a microtask). */
const tick = () => new Promise((r) => setImmediate(r));
const socket = () => sockets.at(-1);
const last = () => socket().got.at(-1);

before(async () => {
  live = await load('/src/state/live.ts');
  live.startEvents();
  socket().open();
});
after(done);

test('the topics before chat are subscribed, applied, loaded again and refused as they were', async () => {
  const s = socket();
  const stops = [live.acquire('devices'), live.acquire('values:d_lamp')];
  await tick();
  assert.deepEqual(last(), { op: 'sub', topics: ['devices', 'values:d_lamp'] });
  // A second user of a topic sends nothing.
  const again = live.acquire('devices');
  await tick();
  assert.equal(s.got.length, 1);
  s.say({ type: 'state', topic: 'devices', data: [{ id: 'd_lamp', name: 'Lamp' }] });
  s.say({ type: 'changed', topic: 'devices', data: [{ id: 'd_fan', name: 'Fan' }] });
  assert.deepEqual(
    live.devices.value.map((d) => d.id),
    ['d_lamp', 'd_fan'],
  );
  s.say({ type: 'changed', topic: 'devices', data: [{ id: 'd_fan', removed: true }] });
  assert.deepEqual(
    live.devices.value.map((d) => d.id),
    ['d_lamp'],
  );
  s.say({ type: 'state', topic: 'values:d_lamp', data: [{ device: 'd_lamp', part: 'main', capability: 'light', value: 'on', data: true, at: '2026-11-24T08:00:00.000Z', quality: 'good' }] });
  assert.equal(live.reading('d_lamp', 'main', 'light', 'on').value?.data, true);
  // A reload without a topic subscribes every topic again, as one `sub` without `since`.
  s.say({ type: 'reload' });
  assert.deepEqual(last(), { op: 'sub', topics: ['devices', 'values:d_lamp'] });
  // A refused topic is marked, and the connection stays.
  const stopAll = live.acquire('values:all');
  await tick();
  s.say({ type: 'error', topic: 'values:all', error: { code: 'forbidden', message: 'forbidden' } });
  assert.ok(live.refused.value.has('values:all'));
  stopAll();
  again();
  // A topic is let go 10 s after its last user, not before.
  mock.timers.enable({ apis: ['setTimeout'] });
  try {
    stops[1]();
    const before = s.got.length;
    mock.timers.tick(9_999);
    assert.equal(s.got.length, before);
    mock.timers.tick(1);
    assert.deepEqual(last(), { op: 'unsub', topics: ['values:d_lamp'] });
  } finally {
    mock.timers.reset();
  }
  stops[0]();
});

test('a topic that catches up is subscribed with the number it names, one that names none in full', async () => {
  let n = 41;
  live.acquire('chat:cv_trip', () => n);
  live.acquire('chat:cv_new', () => undefined);
  await tick();
  assert.deepEqual(last(), { op: 'sub', topics: ['chat:cv_trip', 'chat:cv_new'], since: { 'chat:cv_trip': 41 } });
  // The core tells one topic alone to load again: only it is subscribed again, with the number it names now.
  n = 57;
  const count = socket().got.length;
  socket().say({ type: 'reload', topic: 'chat:cv_trip' });
  assert.equal(socket().got.length, count + 1);
  assert.deepEqual(last(), { op: 'sub', topics: ['chat:cv_trip'], since: { 'chat:cv_trip': 57 } });
  // The page asks for one topic again itself.
  live.reloadTopic('chat:cv_new');
  assert.deepEqual(last(), { op: 'sub', topics: ['chat:cv_new'] });
  // Nothing for a topic nobody holds.
  live.reloadTopic('chat:cv_nobody');
  assert.deepEqual(last(), { op: 'sub', topics: ['chat:cv_new'] });
});

test('client ops go on the one connection, and messages of a kind reach their listeners', async () => {
  assert.equal(live.sendOp({ op: 'resync', topic: 'chat:cv_trip', since: 57 }), true);
  assert.deepEqual(last(), { op: 'resync', topic: 'chat:cv_trip', since: 57 });
  live.sendOp({ op: 'typing', conversation: 'cv_trip' });
  assert.deepEqual(last(), { op: 'typing', conversation: 'cv_trip' });

  const heard = [];
  const stop = live.onKind('typing', (m) => heard.push(m.data));
  live.onKind('chat_alert', (m) => heard.push(m.type));
  let notified;
  live.onNotification((n) => (notified = n.id));
  socket().say({ type: 'typing', data: { conversation: 'cv_trip', by: 'u_bob', ttl_ms: 6000 } });
  socket().say({ type: 'chat_alert', data: { conversation: 'cv_trip' } });
  socket().say({ type: 'notification', data: { id: 'n_1' } });
  stop();
  socket().say({ type: 'typing', data: { conversation: 'cv_trip', by: 'u_bob', ttl_ms: 6000 } });
  assert.deepEqual(heard, [{ conversation: 'cv_trip', by: 'u_bob', ttl_ms: 6000 }, 'chat_alert']);
  // What the store did with a notification is as before.
  assert.equal(notified, 'n_1');
  // A topic's state still reaches the topic's listeners, and a listener of its kind too.
  const states = [];
  live.onTopic('chat:cv_trip', (m) => states.push(m.type));
  live.onKind('state', (m) => states.push(`kind ${m.topic}`));
  socket().say({ type: 'state', topic: 'chat:cv_trip', data: {} });
  assert.deepEqual(states, ['kind chat:cv_trip', 'state']);
});

test('a hidden tab keeps chat’s overview and count and lets go of open conversations, which come back with since', async () => {
  const stops = [live.acquire('chats'), live.acquire('chat_count'), live.acquire('devices')];
  await tick();
  mock.timers.enable({ apis: ['setTimeout'] });
  try {
    hide(true);
    mock.timers.tick(60_000);
    const unsub = last();
    assert.equal(unsub.op, 'unsub');
    assert.deepEqual(new Set(unsub.topics), new Set(['chat:cv_trip', 'chat:cv_new', 'devices']));
    hide(false);
    const sub = last();
    assert.equal(sub.op, 'sub');
    assert.deepEqual(new Set(sub.topics), new Set(['chat:cv_trip', 'chat:cv_new', 'chats', 'chat_count', 'devices']));
    assert.deepEqual(sub.since, { 'chat:cv_trip': 57 });
  } finally {
    mock.timers.reset();
  }
  for (const s of stops) s();
});

test('a new connection subscribes to each open conversation with since', async () => {
  const old = socket();
  old.close();
  // The connection is opened again after its pause.
  for (let i = 0; i < 40 && socket() === old; i++) await new Promise((r) => setTimeout(r, 50));
  assert.notEqual(socket(), old);
  socket().open();
  const sub = last();
  assert.equal(sub.op, 'sub');
  assert.ok(sub.topics.includes('chat:cv_trip'));
  assert.deepEqual(sub.since, { 'chat:cv_trip': 57 });
});

test('a reload of the overview or the count asks that topic again alone; a topic the page loads anew is left first', async () => {
  const stops = [live.acquire('chats'), live.acquire('chat_count')];
  await tick();
  for (const t of ['chats', 'chat_count']) {
    // The core no longer holds it (its queue overflowed, or the chat file was made anew): one `sub`.
    const count = socket().got.length;
    socket().say({ type: 'reload', topic: t });
    assert.deepEqual(socket().got.slice(count), [{ op: 'sub', topics: [t] }]);
  }
  // The page loads a conversation anew (another epoch) while the core still holds it, and would pass
  // over a `sub` of a topic it holds: it is left, then subscribed again with what it names now.
  const count = socket().got.length;
  live.reloadTopic('chat:cv_trip');
  assert.deepEqual(socket().got.slice(count), [
    { op: 'unsub', topics: ['chat:cv_trip'] },
    { op: 'sub', topics: ['chat:cv_trip'], since: { 'chat:cv_trip': 57 } },
  ]);
  for (const s of stops) s();
});

test('a reload of a topic let go less than 10 s before marks it not held, so taking it again subscribes it', async () => {
  for (const t of ['chat:cv_left', 'chats']) {
    const stop = live.acquire(t);
    await tick();
    mock.timers.enable({ apis: ['setTimeout'] });
    try {
      stop();
      mock.timers.tick(5_000);
      // The core no longer holds it (the chat file made anew, more changes than it holds while it reads).
      socket().say({ type: 'reload', topic: t });
      const count = socket().got.length;
      mock.timers.tick(5_000);
      assert.equal(socket().got.length, count, 'nothing is left that the core does not hold');
      const again = live.acquire(t);
      await tick();
      assert.deepEqual(socket().got.slice(count), [{ op: 'sub', topics: [t] }]);
      again();
    } finally {
      mock.timers.reset();
    }
  }
});

test('a page in panel mode opens the connection as the wall panel it is, or with no id where the hub does not know it, and anew when the mode changes', async () => {
  const panel = await load('/src/state/panel.ts');
  const path = (s) => new URL(s.url).pathname + new URL(s.url).search;
  assert.equal(path(socket()), '/ws/v1/events', 'off panel mode: no panel named');
  const stop = live.acquire('system');
  await tick();
  const was = socket();
  panel.panel.value = { page: '', id: 'pn_kitchen' };
  assert.notEqual(socket(), was, 'opened anew');
  assert.equal(was.readyState, 3, 'the one before is closed');
  assert.equal(path(socket()), '/ws/v1/events?panel=pn_kitchen');
  // Opened, it subscribes again to what the page holds.
  socket().open();
  assert.ok(last().topics.includes('system'));
  // The same mode again opens nothing.
  const same = socket();
  panel.panel.value = { page: '', id: 'pn_kitchen' };
  assert.equal(socket(), same);
  // A panel the hub does not know: `?panel=` with no id.
  panel.panel.value = { page: '' };
  assert.equal(path(socket()), '/ws/v1/events?panel=');
  socket().open();
  // Panel mode left: the plain address again.
  panel.panel.value = null;
  assert.equal(path(socket()), '/ws/v1/events');
  socket().open();
  assert.ok(last().topics.includes('system'));
  stop();
});
