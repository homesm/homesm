// Every number the app writes goes through src/text/format.ts (docs/development/ui.md, "Texts and formats"): one that
// rounds to zero has no minus, in every region's way of writing it, and one below zero keeps its own.
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { done, load } from './harness.mjs';

after(done);

test('a number that rounds to zero has no minus, in every language', async () => {
  const { bytes, money, num, percent, quantity } = await load('/src/text/format.ts');
  const minus = /[-−‒–]/;
  for (const l of ['en-GB', 'de-DE', 'fr-FR', 'pl-PL', 'sv-SE']) {
    navigator.language = l;
    const zero = [num(-0.4), num(-0), num(-0.04, 1), num(-0.004, 2, 2), percent(-0.3), quantity(-0.3, 'celsius', 0), quantity(-0.04, 'celsius'), quantity(-0.2, 'watt', 0), quantity(-0.004, 'metre', 1), money(-0.001, 'EUR'), bytes(0)];
    for (const x of zero) assert.ok(/0/.test(x) && !minus.test(x), `${l}: ${x}`);
    assert.equal(quantity(-0.3, 'celsius', 0), quantity(0, 'celsius', 0));
    for (const x of [num(-0.6), num(-0.06, 1), percent(-1), quantity(-0.6, 'celsius', 0), quantity(-3, 'celsius'), money(-0.42, 'EUR')]) assert.match(x, minus, `${l}: ${x}`);
    assert.match(num(-1234.5, 1), /1.?234.5/);
  }
  navigator.language = 'en';
});
