// The door in the first load to what waits on the device (state/chat.ts):
// after a reload, with messages waiting in the
// browser's local storage and chat's pages never opened, the event
// connection opening loads chat's part, which sends them. Only this home's
// and this person's queue opens the door, and only for a message that waits
// (one "not sent" waits for the person).
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { answers, done, load, requests, settle, sockets } from './harness.mjs';

const kept = new Map();
globalThis.localStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, String(v)), removeItem: (k) => kept.delete(k) };

const E = 'k3m9q2rt7a4x';
const socket = () => sockets.at(-1);
const waiting = (key, state = 'waiting', extra = {}) => ({ key, cv: 'cv_trip', parts: [{ kind: 'text', text: `words ${key.slice(0, 2)}` }], written: Date.now() - 60_000, state, ...extra });
const posts = () => requests.filter((r) => r.method === 'POST' && r.path === '/chat/conversations/cv_trip/messages');
let live, system;

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'control' }, chat: true };
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', chat: true });
  // The first load's part of chat, as app.tsx imports it; chat's part (src/chat/) is never loaded by the test.
  await load('/src/state/chat.ts');
  answers((method, path, body) => (method === 'POST' && path.endsWith('/messages') ? { epoch: E, message: { id: 'm_9', place: 9, rev: 9, at: new Date().toISOString(), kind: 'text', author: { kind: 'person', id: 'u_amy' }, parts: body.parts, client_id: body.client_id } } : undefined));
});
after(done);

test('only what waits for this home and person opens the door: another person\'s, another home\'s and one not sent do not', async () => {
  kept.set('homesm.chat.waiting.p_home.u_bob', JSON.stringify([waiting('b'.repeat(32))]));
  kept.set('homesm.chat.waiting.p_flat.u_amy', JSON.stringify([waiting('c'.repeat(32))]));
  kept.set('homesm.chat.waiting.p_home.u_amy', JSON.stringify([waiting('d'.repeat(32), 'not_sent', { why: 'invalid' })]));
  live.startEvents();
  socket().open();
  await settle(200);
  assert.equal(posts().length, 0);
  live.stopEvents();
});

test('in panel mode the door stays shut: a wall panel loads chat\'s part only for a Chat card it shows', async () => {
  const panel = await load('/src/state/panel.ts');
  kept.set('homesm.chat.waiting.p_home.u_amy', JSON.stringify([waiting('e'.repeat(32))]));
  panel.panel.value = { page: '', id: 'pn_kitchen' };
  live.startEvents();
  assert.match(socket().url, /\/ws\/v1\/events\?panel=pn_kitchen$/, 'the connection names the panel');
  socket().open();
  await settle(200);
  assert.equal(posts().length, 0);
  live.stopEvents();
  panel.panel.value = null;
  kept.delete('homesm.chat.waiting.p_home.u_amy');
});

test('after a reload with messages waiting and chat never opened, they go in order once the home answers', async () => {
  const one = 'a1'.padEnd(32, '0');
  const two = 'a2'.padEnd(32, '0');
  kept.set('homesm.chat.waiting.p_home.u_amy', JSON.stringify([waiting(one), waiting(two)]));
  live.startEvents();
  await settle(50);
  assert.equal(posts().length, 0, 'nothing before the home answers');
  socket().open();
  // Chat's part is loaded now, for the first time.
  for (let i = 0; i < 50 && posts().length < 2; i++) await settle(100);
  assert.deepEqual(
    posts().map((r) => r.body.client_id),
    [one, two],
  );
  assert.match(posts()[0].body.waited, /^PT\d+S$/);
  assert.deepEqual(JSON.parse(kept.get('homesm.chat.waiting.p_home.u_amy')), [], 'the home has them: nothing waits any more');
  // Bob's stay his.
  assert.equal(JSON.parse(kept.get('homesm.chat.waiting.p_home.u_bob')).length, 1);
});
