// A device's page: a part without controls (a sensor) leaves no gap where they would be.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { h } from 'preact';
import { after, test } from 'node:test';
import { answers, done, draw, load } from './harness.mjs';

after(done);

test('the controls of a sensor are an empty box, and an empty box takes no room', async () => {
  answers(() => []);
  const { session } = await load('/src/state/system.ts');
  session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  const { PartControls } = await load('/src/controls/more.tsx');
  const part = (kind, ...caps) => ({ id: 'main', kind, capabilities: caps.map((capability) => ({ capability })) });
  const device = (p) => ({ id: 'd_1', module: 'sim', name: 'One', kind: p.kind, availability: 'online', parts: [p] });
  const box = async (p) => (await draw(h(PartControls, { device: device(p), part: p, control: true }))).all((n) => n.is('stack'))[0];
  assert.equal((await box(part('climate_sensor', 'temperature_measurement', 'humidity_measurement'))).childNodes.length, 0);
  assert.ok((await box(part('lock', 'lock'))).childNodes.length > 0);
  assert.match(readFileSync(new URL('../src/styles/kit.css', import.meta.url), 'utf8'), /\.stack:empty \{\s*display: none;/);
});
