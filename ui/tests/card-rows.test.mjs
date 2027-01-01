// A card's rows (home/cards/rows.tsx): at least as many as its size shows, more in the room the grid leaves it, "n more" for the rest.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { done, draw, load } from './harness.mjs';

after(done);
let Rows;
let rowsIn;
before(async () => ({ Rows, rowsIn } = await load('/src/home/cards/rows.tsx')));

test('the rows that fit leave the line "n more" its place, and take it when they are the last', () => {
  const rows = [36, 36, 36];
  assert.equal(rowsIn(20, rows, 2, 20, false), 0);
  assert.equal(rowsIn(58, rows, 2, 20, false), 1);
  assert.equal(rowsIn(95, rows, 2, 20, false), 1);
  assert.equal(rowsIn(96, rows, 2, 20, false), 2);
  // All three need no line after them; with more left over they do.
  assert.equal(rowsIn(112, rows, 2, 20, false), 3);
  assert.equal(rowsIn(112, rows, 2, 20, true), 2);
  // Rows of their own heights: a long one that does not fit ends the list there.
  assert.equal(rowsIn(120, [36, 90, 20], 2, 20, true), 1);
  assert.equal(rowsIn(0, [], 2, 20, false), 0);
});

const items = Array.from({ length: 9 }, (_, i) => `item ${i + 1}`);
const card = (props) => draw(h(Rows, { items, base: 3, draw: (x) => h('li', { key: x }, x), more: (n) => `${n} more`, ...props }));
const said = (page) => page.all((n) => n.localName === 'li' && !n.attributes.hidden).map((n) => n.textContent).filter(Boolean);

test('without room it shows the rows of its size and how many more there are; a small card its rows alone', async () => {
  assert.deepEqual(said(await card()), ['item 1', 'item 2', 'item 3', '6 more']);
  assert.deepEqual(said(await card({ only: true, base: 1 })), ['item 1']);
  assert.deepEqual(said(await card({ base: 9 })), items);
});

test('the further rows add nothing to the card’s height: their box takes the room left, and only the line keeps its place', async () => {
  const css = await readFile(new URL('../src/home/cards/cards.css', import.meta.url), 'utf8');
  const box = css.match(/\n\.card-further \{[^}]*\}/)[0];
  assert.match(box, /flex: 1 1 0;/);
  assert.match(box, /contain: size;/);
  assert.match(css, /\.card-more ~ li \{\s*visibility: hidden;/);
});
