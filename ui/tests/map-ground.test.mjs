// The drawn ground of a demo's map (map/ground.ts): calm hills that belong to the place in the world, so tiles meet and zooming keeps the picture.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { done, load } from './harness.mjs';

after(done);
let height;
before(async () => ({ height } = await load('/src/map/ground.ts')));

test('a place has one height, whichever tile asks for it, and the hills have no steps', () => {
  // The edge between two tiles at zoom 12, asked from both sides.
  const world = 2 ** 12;
  const edge = height(2210 / world, 1450.4 / world, 12);
  assert.equal(edge, height((2209 + 1) / world, 1450.4 / world, 12));
  let last = edge;
  let [low, high] = [1, 0];
  for (let i = 1; i <= 400; i++) {
    const h = height((2210 + i / 40) / world, 1450.4 / world, 12);
    assert.ok(h >= 0 && h <= 1);
    assert.ok(Math.abs(h - last) < 0.08, `a step of ${Math.abs(h - last)}`);
    [last, low, high] = [h, Math.min(low, h), Math.max(high, h)];
  }
  // Meadow and wood both show over ten tiles.
  assert.ok(high - low > 0.2, `${low} to ${high}`);
});
