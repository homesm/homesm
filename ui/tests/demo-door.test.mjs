// A demo's door (docs/development/ui.md, "A demo"): an open page whose pass has ended loads itself again, once
// however many of its requests meet the closed door, and does not go round where the door stays closed.
import assert from 'node:assert/strict';
import { after, beforeEach, test } from 'node:test';
import { answers, done, load, refused, settle } from './harness.mjs';

after(done);
let loaded = 0;
location.reload = () => loaded++;
// The harness's keeps nothing.
const kept = new Map();
globalThis.sessionStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => void kept.set(k, v), removeItem: (k) => void kept.delete(k) };
let api;
beforeEach(async () => {
  loaded = 0;
  kept.clear();
  ({ api } = await load('/src/api/client.ts'));
});
const closed = () => refused(403, 'demo_door');
const ask = () => api.session().then(() => 'answered', (e) => e.code);

test('a closed door loads the page again, once for all its requests', async () => {
  answers(closed);
  assert.deepEqual(await Promise.all([ask(), ask(), ask()]), ['demo_door', 'demo_door', 'demo_door']);
  await settle();
  assert.equal(loaded, 1);
});

test('one that is closed again right after stays an error, and is tried again later', async () => {
  answers(closed);
  await ask();
  await ask();
  assert.equal(loaded, 1);
  sessionStorage.setItem('homesm.door', String(Date.now() - 11_000));
  await ask();
  assert.equal(loaded, 2);
});

test('no other refusal loads the page again', async () => {
  for (const [status, code] of [[403, 'not_in_demo'], [403, 'forbidden'], [401, 'unauthorized'], [503, 'service_unavailable'], [404, 'not_found']]) {
    answers(() => refused(status, code));
    assert.equal(await ask(), code);
  }
  assert.equal(loaded, 0);
});
