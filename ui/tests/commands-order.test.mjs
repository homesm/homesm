// The order a command's messages come in (state/commands.ts, state/live.ts):
// its end may come before the answer that names it, or only with the state
// after a reconnect, and an earlier command that ends touches nothing that a
// later one to the same part shows.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { answers, done, load, openNewest, settle, sockets } from './harness.mjs';

let commands, live, ws;
before(async () => {
  commands = await load('/src/state/commands.ts');
  live = await load('/src/state/live.ts');
  live.acquire('operations');
  live.startEvents();
  openNewest();
  ws = sockets.at(-1);
});
after(async () => {
  live.stopEvents();
  await done();
});

const now = () => new Date().toISOString();
const op = (id, state) => ({ id, kind: 'command', state, started: now(), ...(state === 'running' ? {} : { ended: now() }) });
const say = (id, state) => ws.say({ topic: 'operations', type: 'changed', data: op(id, state) });
const tap = (id, on) => commands.command({ id, name: 'Desk' }, 'main', 'onoff', on ? 'turn_on' : 'turn_off', undefined, [{ part: 'main', capability: 'onoff', value: 'on', data: on }]);
const shown = (id) => {
  const { data, pending } = commands.shown(id, 'main', 'onoff', 'on');
  return { data, pending };
};
const mark = (id) => commands.partOutcome(id, 'main')?.state;
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

test('an operation that ended stays ended when the answer that names it comes after', async () => {
  let answer;
  answers(() => new Promise((r) => (answer = r)));
  const sent = tap('d_late', true);
  await settle();
  assert.equal(mark('d_late'), 'sending');
  say('op_late', 'confirmed');
  answer(op('op_late', 'running'));
  await sent;
  assert.equal(live.operations.value.get('op_late').state, 'confirmed');
  assert.equal(mark('d_late'), 'confirmed', 'the part says so at once');
  // Nor does a late event take it back.
  say('op_late', 'running');
  assert.equal(live.operations.value.get('op_late').state, 'confirmed');
});

test('an end that only the state after a reconnect brings ends the command', async () => {
  answers(() => op('op_away', 'running'));
  await tap('d_away', true);
  assert.equal(mark('d_away'), 'sending');
  ws.say({ topic: 'operations', type: 'state', data: [op('op_away', 'failed')] });
  assert.equal(mark('d_away'), 'failed');
  assert.equal(shown('d_away').pending, false, 'what was shown ahead is taken back');
});

test('an earlier command that ends leaves what a later one shows', async () => {
  answers(() => op('op_on', 'running'));
  await tap('d_twice', true);
  say('op_on', 'confirmed');
  answers(() => op('op_off', 'running'));
  await tap('d_twice', false);
  // Past the 1.2 s after which the first one's value goes.
  await wait(1400);
  assert.deepEqual(shown('d_twice'), { data: false, pending: true });
  assert.equal(mark('d_twice'), 'sending');
  say('op_off', 'confirmed');
  assert.equal(mark('d_twice'), 'confirmed');
  await wait(1400);
  assert.equal(shown('d_twice').pending, false);
});

test('nor does it when it fails, given to a room, once one of its devices was given another', async () => {
  answers(() => op('op_room', 'running'));
  const targets = ['d_a', 'd_b'].map((device) => ({ device, part: 'main' }));
  await commands.groupCommand({ id: 'p_room', name: 'Office' }, 'light', 'onoff', 'turn_on', targets, { value: 'on', data: true });
  answers(() => op('op_one', 'running'));
  await tap('d_a', false);
  say('op_room', 'failed');
  assert.deepEqual(shown('d_a'), { data: false, pending: true });
  assert.equal(mark('d_a'), 'sending');
  assert.equal(shown('d_b').pending, false);
  assert.equal(mark('d_b'), 'failed');
  say('op_one', 'confirmed');
  assert.equal(mark('d_a'), 'confirmed');
});
