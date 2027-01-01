// A run's story says its condition in the editor's words: each test, whether it held and what it read,
// from the values the trace keeps as literals (rules.md, "Traces").
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { done, draw, load } from './harness.mjs';

after(done);

let Story;
before(async () => {
  const live = await load('/src/state/live.ts');
  live.devices.value = [{ id: 'd_car', name: 'Family car', module: 'sim', parts: [{ id: 'main', kind: 'car', capabilities: [{ capability: 'onoff' }, { capability: 'battery' }] }] }];
  ({ Story } = await load('/src/editor/Runs.tsx'));
});

/** The lines under "The condition held" of a run with this condition and these values. */
async function lines(cond, values, result = true) {
  const trace = { run: 'op_1', started: '2026-12-30T06:45:00Z', ended: '2026-12-30T06:45:01Z', result: 'finished', condition: { result, values }, steps: [] };
  const page = await draw(h(Story, { trace, doc: { type: 'rule', id: 'r', when: [], if: cond, then: [] } }));
  assert.doesNotMatch(page.textContent, /\[object|undefined/);
  return page.all((n) => n.is('story-values')).flatMap((ul) => ul.all((n) => n.localName === 'li').map((n) => n.textContent));
}
const time = (s) => ({ time_of_day: s });
const value = (capability, name) => ({ value: { device: 'd_car', part: 'main', capability, value: name } });

test('a time between two is one line, its two times are not said again', async () => {
  const cond = { fn: 'in_time_range', args: [time('05:00'), time('11:00')] };
  const [line, ...more] = await lines(cond, { '': { bool: true }, '/args/0': time('05:00'), '/args/1': time('11:00') });
  assert.match(line, /5:00.*11:00.*: yes$/);
  assert.deepEqual(more, []);
});

test('each test of a group is said, with what it read where yes or no does not say it', async () => {
  const cond = {
    op: 'and',
    args: [
      { op: 'eq', args: [{ fn: 'home_mode' }, { option: 'away' }] },
      { op: 'lt', args: [value('battery', 'level'), { number: 80, unit: 'percent' }] },
      { op: 'eq', args: [value('onoff', 'on'), { bool: true }] },
      { fn: 'in_time_range', args: [time('22:00'), time('06:00')] },
    ],
  };
  const said = await lines(
    cond,
    {
      '': { bool: false },
      '/args/0': { bool: false },
      '/args/0/args/0': { option: 'night' },
      '/args/0/args/1': { option: 'away' },
      '/args/1': { bool: true },
      '/args/1/args/0': { number: 72, unit: 'percent' },
      '/args/1/args/1': { number: 80, unit: 'percent' },
      '/args/2': { bool: true },
      '/args/2/args/0': { bool: true },
      '/args/2/args/1': { bool: true },
    },
    false,
  );
  // The last was not looked at: nothing is said of it.
  assert.equal(said.length, 3);
  assert.match(said[0], /Away.*: no \(Night\)$/);
  assert.match(said[1], /Family car.*80%: yes \(72%\)$/);
  assert.match(said[2], /Family car.*: yes$/);
});

test('a value there was no reading for, and a person’s words, are said as such', async () => {
  const below = { op: 'lt', args: [value('battery', 'level'), { number: 80, unit: 'percent' }] };
  assert.match((await lines(below, { '': { missing: 'unavailable' }, '/args/0': { missing: 'unavailable' } }, null))[0], /no value$/);
  const said = { op: 'contains', args: [{ trigger: 'text' }, { text: 'milk' }] };
  assert.match((await lines(said, { '/args/0': { words: '‹message, 10 characters›' } }))[0], /‹message, 10 characters›$/);
});

test('a device that is not there is never said by its id: removed to an administrator, not shown to anyone else', async () => {
  const { session } = await load('/src/state/system.ts');
  const { refName, targetName } = await load('/src/editor/home.ts');
  const ref = { device: 'd_er593snsah', part: 'main', capability: 'temperature_measurement', value: 'temperature' };
  const said = () => [refName(ref), targetName(ref)];
  session.value = { person: { id: 'u_eva', name: 'Eva' }, rights: { home: 'administer' } };
  assert.ok(said().every((x) => /a removed device/.test(x)), said().join(' | '));
  session.value = { person: { id: 'u_vera', name: 'Vera' }, rights: { home: 'none' } };
  assert.ok(said().every((x) => /a device you can't see/.test(x)), said().join(' | '));
  session.value = null;
});
