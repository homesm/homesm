// Settings › Home takes a price per kWh as PATCH /system's simple form does
// (docs/contracts/api.md, "Tariffs"): from −100,000 to 100,000, as every
// price, so a negative fixed price today never blocks the form's Save.
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { done, load } from './harness.mjs';

after(done);

test('a negative price is a price, and the limits are every price\'s', async () => {
  const { priceFits } = await load('/src/pages/Settings.tsx');
  for (const n of [-0.02, 0, 0.25, -100_000, 100_000]) assert.equal(priceFits(n), true, String(n));
  for (const n of [Number.NaN, -100_000.5, 100_001]) assert.equal(priceFits(n), false, String(n));
});
