// What the map shows, for its page and the card on a home screen
// (docs/maps.md, "People and places on the map"): the home and its zones, the
// things and over them the people as the asker sees them, a place older than
// 15 minutes marked old, where each is in words; and who stands beside whom
// on a map that does not zoom.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { done, load } from './harness.mjs';

let onmap, places, presence, system, live, format, beside;
before(async () => {
  onmap = await load('/src/people/onmap.ts');
  places = await load('/src/people/whereabouts.ts');
  presence = await load('/src/state/presence.ts');
  system = await load('/src/state/system.ts');
  live = await load('/src/state/live.ts');
  format = await load('/src/text/format.ts');
  beside = await load('/src/map/beside.ts');
});
after(done);

test('the home, its zones, the things and the people, an old place marked', () => {
  system.setSystem({ name: 'Our house', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'] });
  format.unitTable.value = { metre: { symbol: 'm', quantity: 'length', factor: 1, offset: 0 }, kilometre: { symbol: 'km', quantity: 'length', factor: 1000, offset: 0 } };
  assert.deepEqual(onmap.circles(), [], 'nothing is known yet, or not for a visitor');
  assert.deepEqual(onmap.marks(null), []);

  places.zones.value = { home: { id: 'z_home', latitude: 51.5, longitude: -0.1 }, home_radius: 120, zones: [{ id: 'z_work', name: 'Work', icon: 'work', latitude: 51.52, longitude: -0.13, radius: 150 }] };
  presence.household.value = { people: [{ id: 'u_amy', name: 'Amy', colour: 'teal', role: 'resident' }, { id: 'u_gus', name: 'Gus', role: 'visitor' }] };
  live.devices.value = [{ id: 'd_car', name: 'The car', module: 'x', kind: 'car', parts: [{ id: 'main', capabilities: [{ capability: 'vehicle' }] }] }];
  assert.deepEqual(
    onmap.circles().map((c) => [c.name, c.radius, c.icon, !!c.home]),
    [
      ['Our house', 120, 'home', true],
      ['Work', 150, 'work', false],
    ],
  );
  const at = (ago) => new Date(Date.now() - ago * 60_000).toISOString();
  const now = {
    people: [
      { id: 'u_amy', latitude: 51.52, longitude: -0.13, accuracy: 10, at: at(1), zone: 'z_work' },
      { id: 'u_gus', latitude: 51.5, longitude: -0.1, accuracy: 10, at: at(16), zone: 'z_home' },
    ],
    devices: [{ device: 'd_car', part: 'main', latitude: 51.6, longitude: -0.1, at: at(2) }],
  };
  assert.deepEqual(
    onmap.marks(now).map((m) => [m.name, m.old, m.person?.colour, m.person?.visitor]),
    [
      ['The car', false, undefined, undefined],
      ['Amy', false, 'teal', false],
      ['Gus', true, undefined, true],
    ],
  );
  assert.equal(onmap.whereText(now.people[0]), 'At Work');
  assert.equal(onmap.whereText(now.people[1]), 'At home');
  assert.match(onmap.whereText(now.devices[0]), /from home$/);
});

test('those at one place stand in a row around it, one alone does not move', () => {
  assert.deepEqual(beside.sideBySide([], 380), []);
  assert.deepEqual(beside.sideBySide([{ x: 10, y: 10 }, { x: 200, y: 10 }], 380), [0, 0]);
  const four = [{ x: 50, y: 50 }, { x: 52, y: 51 }, { x: 300, y: 0 }, { x: 48, y: 50 }, { x: 50, y: 49 }];
  const moved = beside.sideBySide(four.map((p) => ({ ...p, x: p.x + 60 })), 380);
  assert.equal(moved[2], 0);
  const at = [0, 1, 3, 4].map((i) => four[i].x + moved[i]).sort((a, b) => a - b);
  for (let i = 1; i < at.length; i++) assert.equal(at[i] - at[i - 1], 32);
  assert.equal((at[0] + at[3]) / 2, 50, 'around where they are');
  // At the map's edge the row stays inside it.
  const edge = [{ x: 370, y: 9 }, { x: 372, y: 9 }, { x: 371, y: 9 }];
  const row = beside.sideBySide(edge, 380).map((d, i) => edge[i].x + d);
  assert.deepEqual(row, [292, 324, 356]);
  assert.deepEqual(beside.sideBySide([{ x: 2, y: 9 }, { x: 2, y: 9 }], 380), [22, 54]);
});
