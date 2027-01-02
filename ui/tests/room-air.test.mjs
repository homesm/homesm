// A place's average temperature and humidity (docs/contracts/api.md, "The air of a place"): of what measures its air, by
// the part's kind, else its device's; the same on its status line and on its card, and none where nothing is left.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, settle, sockets } from './harness.mjs';

const at = new Date().toISOString();
/** A device of the kitchen, or of `place`, that measures a temperature and, where given, a humidity; `part` is its part's own kind. */
const device = (id, kind, temperature, humidity, { place = 'p_kitchen', part } = {}) => ({
  device: {
    id,
    name: id,
    module: 'zigbee',
    kind,
    place,
    availability: 'online',
    parts: [{ id: 'main', ...(part ? { kind: part } : {}), capabilities: [{ capability: 'temperature_measurement' }, ...(humidity === undefined ? [] : [{ capability: 'humidity_measurement' }])] }],
  },
  values: [
    { device: id, part: 'main', capability: 'temperature_measurement', value: 'temperature', data: temperature, at, quality: 'fresh' },
    ...(humidity === undefined ? [] : [{ device: id, part: 'main', capability: 'humidity_measurement', value: 'humidity', data: humidity, at, quality: 'fresh' }]),
  ],
});
const all = [
  device('d_climate', 'climate_sensor', 21, 40),
  device('d_valve', 'radiator_valve', 22),
  device('d_unknown', undefined, 23),
  // None of these is the kitchen's air.
  device('d_fridge', 'fridge', 4),
  device('d_oven', 'oven', 180),
  device('d_dishwasher', 'dishwasher', 60),
  device('d_nas', 'nas', 45),
  device('d_meter', 'heat_meter', 55),
  device('d_boiler', 'water_heater', 60, 90),
  // A room sensor built into a machine counts, by its part's own kind.
  device('d_hub', 'computer', 22, 44, { part: 'climate_sensor' }),
  device('d_server', 'nas', 38, undefined, { place: 'p_office' }),
];
const places = [
  { id: 'p_home', name: 'Home', type: 'home' },
  { id: 'p_kitchen', name: 'Kitchen', type: 'room', parent: 'p_home' },
  { id: 'p_office', name: 'Office', type: 'room', parent: 'p_home' },
];
let live;

before(async () => {
  live = await load('/src/state/live.ts');
  const system = await load('/src/state/system.ts');
  answers(() => ({}));
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  live.startEvents();
  const socket = sockets.at(-1);
  socket.open();
  socket.say({ type: 'state', topic: 'places', data: places });
  socket.say({ type: 'state', topic: 'devices', data: all.map((x) => x.device) });
  socket.say({ type: 'state', topic: 'values:all', data: all.flatMap((x) => x.values) });
  await settle();
});
after(done);

const inPlace = (place) => live.devices.value.filter((d) => d.place === place);

test('the status line counts what measures the air, and the sheet lists the same devices', async () => {
  const { statusOf } = await load('/src/home/Status.tsx');
  const items = Object.fromEntries(statusOf(inPlace('p_kitchen')).map((x) => [x.key, x]));
  assert.match(items.temperature.text, /^22(\.0)?\s?°C$/);
  assert.deepEqual(items.temperature.counted.map((c) => c.device.id), ['d_climate', 'd_valve', 'd_unknown', 'd_hub']);
  assert.match(items.humidity.text, /^42\s?%$/);
  assert.deepEqual(items.humidity.counted.map((c) => c.device.id), ['d_climate', 'd_hub']);
});

test('a room with nothing left to count says no temperature', async () => {
  const { statusOf } = await load('/src/home/Status.tsx');
  assert.deepEqual(statusOf(inPlace('p_office')), []);
});

test('the room’s card says the same, and nothing of a server', async () => {
  const { RoomCard } = await load('/src/home/cards/more.tsx');
  const kitchen = await draw(h(RoomCard, { card: { id: 'c_1', type: 'room', place: 'p_kitchen' }, size: 'wide', where: 'p_kitchen' }));
  assert.match(kitchen.textContent, /22(\.0)?\s?°C · 42\s?%/);
  const office = await draw(h(RoomCard, { card: { id: 'c_2', type: 'room', place: 'p_office' }, size: 'wide', where: 'p_office' }));
  assert.doesNotMatch(office.textContent, /°C/);
});

test('the room’s card shows the room’s own icon, and the usual one for a name the page does not have', async () => {
  const { RoomCard } = await load('/src/home/cards/more.tsx');
  const { Icon } = await load('/src/kit/icons.tsx');
  const path = async (vnode) => (await draw(vnode)).all((n) => n.localName === 'path')[0].attributes.d;
  const before = live.places.value;
  for (const [icon, shown] of [['sofa', 'sofa'], ['of_another_version', 'room'], [undefined, 'room']]) {
    live.places.value = before.map((p) => (p.id === 'p_kitchen' ? { ...p, icon } : p));
    assert.equal(await path(h(RoomCard, { card: { id: 'c_3', type: 'room', place: 'p_kitchen' }, size: 'wide', where: 'p_kitchen' })), await path(h('div', {}, h(Icon, { name: shown }))), String(icon));
  }
  live.places.value = before;
});

test('every kind the contract names is one there is, and is not counted', async () => {
  const { measuresAir } = await load('/src/home/model.ts');
  const read = (path) => readFileSync(new URL(`../../${path}`, import.meta.url), 'utf8');
  const said = /\*\*The air of a place\*\*([\s\S]*?)\n- \*\*/.exec(read('docs/contracts/api.md'))[1];
  const named = [...said.matchAll(/`(\w+)`/g)].map((m) => m[1]);
  const kinds = [...read('contracts/kinds.yaml').matchAll(/^ {2}- id: (\w+)$/gm)].map((m) => m[1]);
  assert.ok(named.length > 20 && kinds.length > 60, `${named.length} of ${kinds.length}`);
  for (const kind of kinds) assert.equal(measuresAir({ kind }, {}), !named.includes(kind), kind);
  assert.deepEqual(named.filter((k) => !kinds.includes(k)), []);
});
