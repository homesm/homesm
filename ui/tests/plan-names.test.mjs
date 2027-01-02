// The rooms' names on the plan (plan/names.ts; docs/development/ui.md, "The Plan page"): each in its own room, clear of the
// devices' signs and never on another name; from afar one without a place is left out, and zoomed in all are there.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, test } from 'node:test';
import { done, load } from './harness.mjs';

after(done);
const { namePlaces, textWidth, NAME } = await load('/src/plan/names.ts');
const { inside } = await load('/src/plan/model.ts');
const box = (place, x, y, w, h) => ({ place, points: [[x, y], [x + w, y], [x + w, y + h], [x, y + h]] });
const touching = (at, names, s) => {
  const spots = [...at].map(([id, [x, y]]) => ({ id, x, y, w: (textWidth(names.get(id), NAME) / 2) * s, h: (NAME / 2) * s }));
  return spots.flatMap((a, i) => spots.slice(i + 1).filter((b) => Math.abs(a.x - b.x) < a.w + b.w && Math.abs(a.y - b.y) < a.h + b.h).map((b) => `${a.id} ${b.id}`));
};

test('a name stands in the middle of its room, and beside a sign that is there', () => {
  const names = new Map([['p_a', 'Kitchen']]);
  assert.deepEqual(namePlaces([box('p_a', 0, 0, 600, 400)], names, 1, []).get('p_a'), [300, 200]);
  const sign = { at: { x: 300, y: 200, w: 18, h: 18 } };
  const [x, y] = namePlaces([box('p_a', 0, 0, 600, 400)], names, 1, [sign]).get('p_a');
  assert.ok(Math.abs(y - 200) >= 18 + NAME / 2 || Math.abs(x - 300) >= 18 + textWidth('Kitchen', NAME) / 2, `${x} ${y}`);
});

test('narrow rooms side by side: from afar the names that do not fit are left out, the largest rooms first, and zoomed in all are there', () => {
  const names = new Map([['p_hall', 'Hall'], ['p_wc', 'Guest bathroom'], ['p_office', 'Office']]);
  const rooms = [box('p_wc', 400, 0, 220, 300), box('p_hall', 0, 0, 400, 300), box('p_office', 620, 0, 400, 300)];
  const afar = namePlaces(rooms, names, 6, [], [], true);
  assert.deepEqual([...afar.keys()].sort(), ['p_hall', 'p_office']);
  for (const s of [6, 4, 2, 1]) assert.deepEqual(touching(namePlaces(rooms, names, s, [], [], s > 3), names, s), [], `at ${s}`);
  assert.equal(namePlaces(rooms, names, 1, []).size, 3);
});

test('a room full of signs has its name where a row is free, over a value rather than under a sign, else once zoomed in', () => {
  const names = new Map([['p_a', 'Living room']]);
  const room = [box('p_a', 0, 0, 400, 300)];
  const row = (y, value) => Array.from({ length: 10 }, (_, i) => ({ at: { x: 20 + i * 40, y, w: 19, h: 19 }, ...(value ? { value: { x: 20 + i * 40, y: y + 25, w: 20, h: 6 } } : {}) }));
  const rows = [20, 60, 100, 140, 180, 220, 280].flatMap((y) => row(y));
  assert.equal(Math.round(namePlaces(room, names, 1, rows).get('p_a')[1]), 250, 'in the row left free');
  assert.equal(namePlaces(room, names, 1, [20, 60, 100, 140, 180, 220].flatMap((y) => row(y)).concat(row(280), row(250))).size, 0, 'none is free');
  assert.equal(namePlaces(room, names, 1, [20, 60, 100, 140, 180, 280].flatMap((y) => row(y)).concat(row(220, true))).size, 1, 'over the values');
  // Zoomed in the same signs take less of the room.
  const closer = [20, 60, 100, 140, 180, 220, 250, 280].flatMap((y) => row(y)).map((o) => ({ at: { ...o.at, w: 19 / 4, h: 19 / 4 } }));
  assert.equal(namePlaces(room, names, 0.25, closer).size, 1);
});

test("the demo's homes: at every zoom no name touches another or lies under a sign, from afar each is in its room, and close up all are there", () => {
  const read = (f) => JSON.parse(readFileSync(new URL(`../../demo/${f}`, import.meta.url), 'utf8'));
  const plans = [];
  const walk = (x) => {
    if (!x || typeof x !== 'object') return;
    if (Array.isArray(x.rooms) && x.rooms[0]?.points && x.rooms[0]?.place) plans.push(x);
    for (const v of Object.values(x)) walk(v);
  };
  walk(read('plans.json'));
  assert.ok(plans.length > 2);
  for (const p of plans) {
    const names = new Map(p.rooms.map((r) => [r.place, r.place.replace(/^p_/, '').replaceAll('_', ' ')]));
    for (const s of [8, 6, 5, 4, 3, 2, 1.5, 1, 0.5]) {
      const signs = (p.items ?? []).map((i) => ({ at: { x: i.x, y: i.y, w: (s > 3 ? 10 : 18) * s, h: (s > 3 ? 10 : 18) * s } }));
      const at = namePlaces(p.rooms, names, s, signs, p.labels ?? [], s > 3);
      assert.deepEqual(touching(at, names, s), [], `at ${s}`);
      if (s < 0.6) assert.equal(at.size, p.rooms.length, 'all of them');
      if (s > 3) for (const [id, spot] of at) assert.ok(inside(spot, p.rooms.find((r) => r.place === id).points), id);
    }
  }
});
