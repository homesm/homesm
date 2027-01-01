// The Commands module's set-up forms (docs/modules/commands.md, "How a
// program runs"): the app says above them, in the person's language, whose
// user the programs run as; another module's form says nothing of it.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, module_ } from './harness.mjs';

const RUNS_AS = 'These programs run as HomeSM’s own user, which can read and change HomeSM’s data folder';
let live;

before(async () => {
  live = await load('/src/state/live.ts');
});
after(done);

test('the Commands module’s form says whose user its programs run as', async () => {
  live.modules.value = [module_({ id: 'commands', name: 'Commands' }), module_({ id: 'wled', name: 'WLED' })];
  answers(() => ({ flow_id: 'f1', step: { kind: 'form', title: 'A command', form: { type: 'object', properties: { name: { type: 'string', title: 'Name' } } } } }));
  const { SetupFlow } = await load('/src/pages/SetupFlow.tsx');
  const commands = await draw(h(SetupFlow, { module: 'commands', flow: 'command', title: 'Add a command', onClose() {} }));
  assert.ok(commands.textContent.includes(RUNS_AS), commands.textContent);
  const other = await draw(h(SetupFlow, { module: 'wled', flow: 'add', title: 'Add', onClose() {} }));
  assert.ok(!other.textContent.includes(RUNS_AS), other.textContent);
});
