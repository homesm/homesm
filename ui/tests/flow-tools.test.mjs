// The tools over the Flow view's canvas (docs/development/ui.md, "The Flow
// view"): all of them on a wide canvas; on a phone's "Ready" and "Try it now",
// what is on, and the others with their words behind "More", which stays open
// for what is pressed several times.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { done, draw, load, settle } from './harness.mjs';
import { layout } from './layout.mjs';

const page = layout();
// The canvas is as wide as the row of its tools.
Object.defineProperties(Object.getPrototypeOf(document.body), { clientWidth: { configurable: true, get: () => page.room }, clientHeight: { configurable: true, get: () => 600 } });

let flow, state;
before(async () => {
  const system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  flow = await load('/src/editor/flow.tsx');
  state = await load('/src/editor/state.ts');
});
after(done);
beforeEach(() => {
  page.room = 1200;
  state.start({ format: 1, type: 'rule', id: 'hall', name: 'Hall', when: [{ id: 'a', kind: 'time', at: '19:00' }], then: [{ id: 's1', do: 'delay', for: { duration: 'PT5M' } }] });
});

const open = async (room) => {
  const tries = [];
  const at = await draw(h(flow.FlowView, { onTry: (o) => tries.push(o), runs: async () => [] }));
  await page.resize(room);
  await settle();
  const row = () => at.all((n) => n.is('fl-tools'))[0].all((n) => n.is('fit'))[0];
  return {
    tries,
    /** What shows, a group of icons by its first one's name. */
    shown: () => row().all((n) => n.is('fit-part') && !n.is('is-out')).map((n) => n.textContent.replace(/^\d+%$/, '').trim() || n.all((x) => x.localName === 'button')[0].getAttribute('aria-label')),
    tool: (name) => row().all((n) => n.localName === 'button' && n.textContent.trim() === name)[0],
    more: () => row().all((n) => n.is('fit-more') && !n.is('is-out'))[0],
    lines: () => row().all((n) => (n.attributes.role ?? '').startsWith('menuitem')),
  };
};
const line = (at, name) => at.lines().find((n) => n.textContent.trim() === name);

test('a wide canvas shows every tool, a phone the two most used and "More" with the words of the others', async () => {
  const at = await open(1200);
  assert.deepEqual(at.shown(), ['Ready', 'Try it now', 'Variables', 'Pretend values', 'Past runs', 'Undo', 'Select', 'Zoom out']);
  assert.equal(at.more(), undefined);
  await page.resize(330);
  assert.deepEqual(at.shown(), ['Ready', 'Try it now']);
  at.more().click();
  await settle(50);
  assert.deepEqual(at.lines().map((n) => n.textContent.trim()), ['Variables', 'Pretend values', 'Past runs', 'Undo', 'Redo', 'Select', 'Zoom out', 'Zoom in', 'Fit to the screen']);
  at.tool('Try it now').click();
  assert.deepEqual(at.tries, [undefined]);
});

test('"Ready" gives way where the words are long, what is to fix never does', async () => {
  const at = await open(240);
  assert.deepEqual(at.shown(), ['Try it now']);
  state.edit(['when'], []);
  state.problems.value = [{ at: '/when', code: 'no_trigger' }];
  await settle();
  assert.deepEqual(at.shown(), ['1 to fix', 'Try it now']);
  assert.ok(at.more());
  state.problems.value = [];
});

test('Undo and the zoom leave the menu open, a tool that is on shows in the row and is turned off there', async () => {
  const at = await open(330);
  state.edit(['name'], 'Hall light');
  state.edit(['name'], 'Hall lights');
  await settle();
  at.more().click();
  await settle(50);
  line(at, 'Undo').click();
  await settle();
  line(at, 'Undo').click();
  await settle();
  assert.equal(state.doc.value.name, 'Hall');
  assert.equal(line(at, 'Undo').getAttribute('aria-disabled'), 'true', 'nothing left to undo');
  line(at, 'Undo').click();
  assert.equal(state.doc.value.name, 'Hall');
  line(at, 'Select').click();
  await settle();
  assert.deepEqual([at.shown(), at.lines().length], [['Try it now', 'Select'], 0]);
  assert.equal(at.tool('Select').getAttribute('aria-pressed'), 'true');
  at.tool('Select').click();
  await settle();
  assert.deepEqual(at.shown(), ['Ready', 'Try it now']);
});
