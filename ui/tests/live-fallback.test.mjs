// The live store (state/live.ts) when the event connection goes away, and
// with many operations: a home that is shown waits 4 s for the connection
// before it is read over HTTP, and is not read once the page signed out; the
// devices shown are read first; once the connection has brought a topic's
// state nothing more is read, and an answer on its way changes nothing.
// Operations that come together are kept at once, each told to the listeners
// in its turn, and at most 500 that ended are kept.
import assert from 'node:assert/strict';
import { after, before, mock, test } from 'node:test';
import { answers, done, load, sockets } from './harness.mjs';

let live;
const socket = () => sockets.at(-1);
const tick = async () => {
  for (let i = 0; i < 5; i++) await new Promise((r) => setImmediate(r));
};
const on = (device, data, at) => ({ device, part: 'main', capability: 'onoff', value: 'on', data, at, quality: 'fresh' });
const shown = (device) => live.reading(device, 'main', 'onoff', 'on').value?.data;
const homes = Array.from({ length: 12 }, (_, i) => ({ id: `d_${i}`, name: `Lamp ${i}`, place: i === 9 ? 'p_hall' : 'p_attic' }));

let asked = [];
/** What a device's values are answered with, when the test lets them. */
const waiting = new Map();
before(async () => {
  live = await load('/src/state/live.ts');
  answers((_method, path) => {
    asked.push(path);
    const device = /^\/devices\/([^/]+)\/values$/.exec(path)?.[1];
    if (device) return new Promise((r) => waiting.set(device, r));
    return path === '/devices' ? homes : [];
  });
  live.acquire('devices');
  live.acquire('operations');
  live.acquire('values:p_hall');
  mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  live.startEvents();
  socket().open();
  await tick();
  socket().say({ type: 'state', topic: 'devices', data: homes });
});
after(async () => {
  mock.timers.reset();
  live.stopEvents();
  await done();
});

test('a connection that is back within 4 s reads nothing over HTTP', async () => {
  asked = [];
  socket().close();
  mock.timers.tick(3_900);
  socket().open();
  mock.timers.tick(10_000);
  await tick();
  assert.deepEqual(asked, []);
});

test('a page that signs out meanwhile reads nothing', async () => {
  asked = [];
  socket().close();
  mock.timers.tick(1_000);
  live.stopEvents();
  mock.timers.tick(10_000);
  await tick();
  assert.deepEqual(asked, []);
  live.startEvents();
  socket().open();
  mock.timers.tick(10_000);
  await tick();
  assert.deepEqual(asked, []);
});

test('one that stays away is read over HTTP, what is shown first, until the connection brings it', async () => {
  asked = [];
  const before = sockets.length;
  socket().close();
  mock.timers.tick(4_000);
  await tick();
  assert.deepEqual(asked.slice(0, 3).sort(), ['/devices', '/modules', '/places']);
  const values = () => asked.filter((p) => p.endsWith('/values'));
  assert.equal(values().length, 4, 'four at a time');
  assert.equal(values()[0], '/devices/d_9/values', 'the hall is on the screen');
  waiting.get('d_9')([on('d_9', false, '2026-12-01T08:00:00.000Z')]);
  await tick();
  assert.equal(shown('d_9'), false);
  assert.equal(values().length, 5);
  // The connection is back. That it is open brings nothing yet.
  assert.ok(sockets.length > before);
  socket().open();
  waiting.get('d_0')([on('d_0', true, '2026-12-01T08:00:00.000Z')]);
  await tick();
  assert.equal(shown('d_0'), true);
  assert.equal(values().length, 6);
  // Its first state does: the answers on their way are left, and no more is asked.
  socket().say({ type: 'state', topic: 'values:p_hall', data: [on('d_9', true, '2026-12-01T08:01:00.000Z')] });
  for (const [device, answer] of waiting) answer([{ ...on(device, false, '2026-12-01T07:00:00.000Z'), quality: 'stale' }]);
  await tick();
  assert.equal(values().length, 6);
  assert.equal(shown('d_9'), true);
  assert.equal(shown('d_1'), undefined);
});

test('operations that come together are kept at once and told one by one, and those that ended long ago go', () => {
  const at = (i) => new Date(Date.UTC(2026, 11, 1) + i * 1000).toISOString();
  const op = (i, state = 'confirmed') => ({ id: `op_${i}`, kind: 'command', state, started: at(i), ...(state === 'running' ? {} : { ended: at(i) }) });
  const heard = [];
  let published = 0;
  const off = live.onOperation((o) => heard.push([o.id, o.state]));
  const stop = live.operations.subscribe(() => published++);
  published = 0;
  socket().say({ type: 'changed', topic: 'operations', data: [op(0, 'running'), op(1), op(0), op(0, 'running')] });
  assert.equal(published, 1);
  assert.deepEqual(heard, [['op_0', 'running'], ['op_1', 'confirmed'], ['op_0', 'confirmed'], ['op_0', 'confirmed']]);
  // The whole state, in no order: the 500 that ended last stay, and all that goes on.
  const all = Array.from({ length: 1200 }, (_, i) => op(i + 10));
  all.push(op(2, 'running'));
  all.sort((a, b) => (a.id < b.id ? -1 : 1));
  socket().say({ type: 'state', topic: 'operations', data: all });
  const kept = live.operations.value;
  assert.equal(kept.size, 501);
  assert.ok(kept.has('op_2') && kept.has('op_1209') && kept.has('op_710') && !kept.has('op_709'));
  // One more that ends takes the place of the one that ended first.
  live.upsertOperation({ ...op(2), ended: at(5000) });
  assert.equal(live.operations.value.size, 500);
  assert.ok(live.operations.value.has('op_2') && !live.operations.value.has('op_710'));
  off();
  stop();
});
