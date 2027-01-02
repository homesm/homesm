// The Plan page saves each floor's own drawing (docs/development/ui.md, "The Plan page"): nothing is drawn on a floor
// before its plan has arrived, one that could not be read says so and is read again when asked, and what is heard of a
// floor left meanwhile changes nothing of the one shown.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, refused, requests, settle } from './harness.mjs';

globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};

/** A plan that is one wall, `w` centimetres long. */
const wall = (w) => ({ v: 1, rooms: [], walls: [{ id: 'w1', points: [[0, 0], [w, 0]], thick: 10 }], openings: [], items: [], furniture: [], labels: [], voids: [] });
const NONE = { ...wall(0), walls: [] };
let page;
/** The answers to `GET /places/{id}/plan` still held back, by floor; whether plans are saved. */
const held = new Map();
let saves = true;
const answer = async (floor, plan) => {
  held.get(floor)(plan);
  held.delete(floor);
  await settle();
};
const button = (label) => page.all((n) => n.localName === 'button' && (n.textContent === label || n.attributes['aria-label'] === label))[0];
const press = async (label) => {
  assert.ok(button(label), `${label} in ${page.textContent}`);
  button(label).click();
  await settle();
};
/** What was saved: each floor with the length of its wall. */
const saved = () => requests.filter((r) => r.method === 'PUT').map((r) => [r.path.split('/')[2], r.body.walls[0]?.points[1][0]]);
/** A change is saved 700 ms after it. */
const later = () => settle(900);

before(async () => {
  const live = await load('/src/state/live.ts');
  const system = await load('/src/state/system.ts');
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  live.places.value = [
    { id: 'p_home', name: 'Home', type: 'home' },
    { id: 'p_up', name: 'Upstairs', type: 'floor', parent: 'p_home', order: 1 },
    { id: 'p_down', name: 'Downstairs', type: 'floor', parent: 'p_home', order: 0 },
  ];
  live.devices.value = [];
  answers((method, path) => {
    const floor = /^\/places\/(\w+)\/plan$/.exec(path)?.[1];
    if (!floor) return {};
    if (method === 'PUT') return saves ? {} : refused(503, 'service_unavailable');
    return new Promise((r) => held.set(floor, r));
  });
  const { PlanPage } = await load('/src/plan/PlanPage.tsx');
  page = await draw(h(PlanPage, {}));
});
after(done);
beforeEach(() => {
  requests.length = 0;
  saves = true;
});

test('a change before the floor’s plan arrived is not made: another floor’s drawing is never saved over it', async () => {
  await answer('p_down', wall(3000));
  await press('Edit the plan');
  await press('Upstairs');
  await press('Turn north right');
  await later();
  assert.deepEqual(saved(), []);
  await answer('p_up', wall(5000));
  await press('Turn north right');
  await later();
  assert.deepEqual(saved(), [['p_up', 5000]]);
  // Nothing of the other floor to go back to either.
  await press('Undo');
  assert.ok(button('Undo').attributes.disabled !== undefined || button('Undo').disabled, 'one step');
  await later();
  assert.deepEqual(saved().at(-1), ['p_up', 5000]);
  await press('Done');
});

test('a plan that could not be read is not one that is empty: it says so, and is read again when asked', async () => {
  await press('Downstairs');
  assert.doesNotMatch(page.textContent, /Draw the plan|could not be read/);
  await answer('p_down', refused(503, 'service_unavailable'));
  assert.match(page.textContent, /The plan could not be read\./);
  assert.equal(button('Draw the plan'), undefined);
  assert.equal(button('Edit the plan'), undefined);
  await press('Try again');
  assert.doesNotMatch(page.textContent, /could not be read/);
  await answer('p_down', NONE);
  assert.ok(button('Draw the plan'), 'this one is empty');
});

test('a floor left before its plan could not be read marks nothing on the one shown', async () => {
  await press('Upstairs');
  const late = held.get('p_up');
  await press('Downstairs');
  await answer('p_down', wall(3000));
  late(refused(503, 'service_unavailable'));
  await settle();
  assert.doesNotMatch(page.textContent, /could not be read/);
  assert.ok(button('Edit the plan'));
});

test('a drawing that could not be saved before its floor was left is shown there again, and saved', async () => {
  await press('Edit the plan');
  saves = false;
  await press('Turn north right');
  await press('Upstairs');
  await answer('p_up', wall(5000));
  assert.match(page.textContent, /Saved on the hub/, 'of this floor');
  assert.doesNotMatch(page.textContent, /Not saved yet/);
  requests.length = 0;
  saves = true;
  await press('Turn north right');
  await later();
  assert.deepEqual(saved().sort(), [['p_down', 3000], ['p_up', 5000]]);
  // Not saved, and the floor shown again: what was drawn, at once, not what the hub still has.
  saves = false;
  await press('Turn north right');
  await press('Downstairs');
  await answer('p_down', wall(3000));
  requests.length = 0;
  saves = true;
  await press('Upstairs');
  assert.deepEqual(requests.map((r) => [r.method, r.path]), [['PUT', '/places/p_up/plan']]);
  assert.match(page.textContent, /North 30°/);
  await press('Done');
});
