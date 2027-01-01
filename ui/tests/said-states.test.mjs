// Words for what the core names by an id: how a step of a run ended (docs/contracts/rules.md, "A step's
// result") and a device's part without a name of its own. None is shown as the id it is.
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { done, load } from './harness.mjs';

after(done);

test('how a step ended, each in words', async () => {
  const { stepResult } = await load('/src/editor/say.tsx');
  const ends =
    'confirmed sent stored unknown failed no_parts held timed_out triggered answered no_answer nobody replied no_message chat_off not_member limit_reached branch_1 branch_2 else no_branch started ignored finished finished_with_problems done unchanged archived not_found stopped none_running dry error skipped';
  for (const end of ends.split(' ')) assert.match(stepResult(end), /^[A-Z][^_{}]+$/, end);
  assert.equal(stepResult('branch_1'), 'The condition held');
  assert.equal(stepResult('branch_3'), 'Condition 3 held');
  assert.equal(stepResult('else'), 'Otherwise');
  assert.equal(stepResult('timed_out'), 'Waited too long');
  assert.equal(stepResult(undefined), '');
});

test('a part without a name of its own is called by its id, made readable', async () => {
  const { partId, partName } = await load('/src/text/names.ts');
  assert.deepEqual(['now', 'tomorrow', 'load_2', 'upper_door', 'data'].map(partId), ['Now', 'Tomorrow', 'Load 2', 'Upper door', 'Data']);
  const device = { id: 'd_1', name: 'Weather', parts: [{ id: 'now', capabilities: [] }, { id: 'day_2', capabilities: [] }] };
  assert.equal(partName(device, device.parts[1]), 'Weather · Day 2');
});
