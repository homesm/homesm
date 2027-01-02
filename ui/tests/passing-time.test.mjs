// A text counted from now ("5 minutes ago") moves on by itself while it is
// drawn: nothing else redraws a tile whose value stays what it was.
import assert from 'node:assert/strict';
import { h, render } from 'preact';
import { after, test } from 'node:test';
import { done, draw, load, settle } from './harness.mjs';

after(done);

test('"5 minutes ago" is "7 minutes ago" two minutes later, with one timer that ends with the last such text', async () => {
  const timers = new Map();
  const [set, clear, now] = [globalThis.setInterval, globalThis.clearInterval, Date.now];
  globalThis.setInterval = (f, ms) => (timers.set(timers.size + 1, { f, ms }), timers.size);
  globalThis.clearInterval = (id) => timers.delete(id);
  try {
    const { relative, when } = await load('/src/text/format.ts');
    const { qualityText } = await load('/src/controls/values.tsx');
    const at = new Date(now() - 5 * 60_000).toISOString();
    const Pressed = () => h('p', {}, relative(at));
    const Quiet = () => h('p', {}, qualityText({ data: 1, quality: 'stale', at }, { availability: 'offline', name: 'Hall' }));
    const At = () => h('p', {}, when(at));
    const page = await draw(h('div', {}, h(Pressed), h(Quiet), h(At)));
    const texts = () => page.all((n) => n.localName === 'p').map((n) => n.textContent);
    assert.equal(texts()[0], '5 minutes ago');
    assert.match(texts()[1], /5 minutes ago/);
    assert.deepEqual([...timers.values()].map((x) => x.ms), [30_000], 'one timer for them all');
    Date.now = () => now() + 2 * 60_000;
    for (const x of timers.values()) x.f();
    await settle(60);
    assert.equal(texts()[0], '7 minutes ago');
    assert.match(texts()[1], /7 minutes ago/);
    render(null, page);
    await settle(60);
    assert.equal(timers.size, 0, 'nothing runs when nothing is drawn with it');
  } finally {
    Object.assign(globalThis, { setInterval: set, clearInterval: clear });
    Date.now = now;
  }
});
