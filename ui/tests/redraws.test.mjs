// What a change draws again (docs/development/ui.md, "One signal per value"):
// a reading, a command or a device that changed redraws what shows it, not
// the home screen with every card on it. Preact's own hook counts the
// components drawn, in a home of four rooms with six devices each.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { h, options } from 'preact';
import { after, before, test } from 'node:test';
import { answers, done, draw, load, settle, sockets } from './harness.mjs';

after(done);
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= clearTimeout;
globalThis.dispatchEvent ??= () => true;

/** The components drawn since `counting` began, each with how often. */
const drawn = new Map();
let counting = false;
const before_ = options.__r;
options.__r = (v) => {
  if (counting && typeof v.type === 'function') drawn.set(v.type.name, (drawn.get(v.type.name) ?? 0) + 1);
  before_?.(v);
};
const during = async (f) => {
  drawn.clear();
  counting = true;
  await f();
  await settle(60);
  counting = false;
  return [...drawn.values()].reduce((a, b) => a + b, 0);
};
const said = () => JSON.stringify([...drawn].sort((a, b) => b[1] - a[1]));

const ROOMS = 4;
const places = [{ id: 'p_home', type: 'home', name: 'Home' }, ...Array.from({ length: ROOMS }, (_, i) => ({ id: `p_${i}`, type: 'room', name: `Room ${i}`, parent: 'p_home', order: i }))];
const KINDS = {
  light: [['onoff', 'on', true]],
  plug: [['onoff', 'on', true], ['power_measurement', 'power', 100]],
  climate_sensor: [['temperature_measurement', 'temperature', 21], ['humidity_measurement', 'humidity', 45]],
};
const devices = [];
for (let room = 0; room < ROOMS; room++)
  for (const kind of ['light', 'light', 'plug', 'plug', 'climate_sensor', 'climate_sensor']) {
    const id = `d_${devices.length}`;
    devices.push({ id, module: 'sim', name: `${kind} ${id}`, kind, place: `p_${room}`, availability: 'online', parts: [{ id: 'main', kind, capabilities: [...new Set(KINDS[kind].map((x) => x[0]))].map((capability) => ({ capability })) }] });
  }
let clock = Date.now();
const value = (device, capability, name, data) => ({ device, part: 'main', capability, value: name, data, quality: 'fresh', at: new Date((clock += 1000)).toISOString() });
const says = (...values) => sockets.at(-1).say({ type: 'changed', topic: 'values:all', data: values });

let page;
let screen;
let commands;
before(async () => {
  const live = await load('/src/state/live.ts');
  const system = await load('/src/state/system.ts');
  screen = await load('/src/home/screen.ts');
  commands = await load('/src/state/commands.ts');
  const { Home } = await load('/src/home/Home.tsx');
  answers((_method, path) =>
    path.includes('/screen') ? { screen: { format: 1 }, own: false, layers: [{ screen: { format: 1, often_used: false } }] } : path.includes('/command') ? { id: 'o_1', state: 'sending', kind: 'command' } : path === '/presence' ? { people: [] } : [],
  );
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  live.startEvents();
  sockets.at(-1).open();
  page = await draw(h(Home, {}));
  const socket = sockets.at(-1);
  socket.say({ type: 'state', topic: 'places', data: places });
  socket.say({ type: 'state', topic: 'devices', data: devices });
  socket.say({ type: 'state', topic: 'values:all', data: devices.flatMap((d) => KINDS[d.kind].map(([c, v, x]) => value(d.id, c, v, x))) });
  await settle(400);
});

test('a temperature redraws its tile and the status lines that count it, no other card', async () => {
  assert.equal(page.all((n) => n.is('cell')).length, devices.length);
  const n = await during(() => says(value('d_4', 'temperature_measurement', 'temperature', 24)));
  assert.ok(n > 0 && n <= 12, `${n}: ${said()}`);
  assert.equal(drawn.get('StatusLine'), 2, said());
  for (const x of ['Home', 'RoomSection', 'CardCell']) assert.ok(!drawn.has(x), `${x} in ${said()}`);
  assert.match(page.textContent, /21\.4/, "the home's average follows");
  assert.ok(!drawn.has('AlertsStrip'), `a reading that is no alert passes the alerts by: ${said()}`);
});

test('the alerts say what is wrong, and follow the readings of a device that does not answer', async () => {
  const strip = () => page.all((n) => n.is('alert-item')).map((n) => n.textContent);
  const send = (...changed) => sockets.at(-1).say({ type: 'changed', topic: 'devices', data: { changed } });
  const [, , plug, , climate, sensor] = devices;
  const leak = { ...climate, parts: [{ ...climate.parts[0], capabilities: [...climate.parts[0].capabilities, { capability: 'water_leak' }, { capability: 'battery' }] }] };
  // A plug heard just now that no longer answers, and later one that was never heard.
  const never = { ...sensor, id: 'd_never', name: 'Never heard' };
  send(leak, { ...plug, availability: 'offline' }, never);
  says(value('d_4', 'water_leak', 'leak', true), value('d_4', 'battery', 'level', 9), value('d_4', 'battery', 'low', true));
  for (let i = 0; i < 50 && strip().length < 2; i++) await settle(100);
  assert.equal(strip().length, 2, strip().join(' | '));
  assert.match(strip()[0], /climate_sensor d_4/);
  assert.match(strip()[1], /1 battery|climate_sensor d_4/);
  send({ ...never, availability: 'offline' });
  await settle(60);
  assert.match(strip().find((x) => /Never heard/.test(x)), /does not answer(?!.*since)/, 'said at once, with no time of day');
  const { alerts } = await load('/src/home/Status.tsx');
  assert.deepEqual(alerts.value.offline.map((x) => x.device.id), ['d_never']);
  assert.deepEqual([...alerts.value.heard.keys()], ['d_2']);
  assert.ok(alerts.value.next > Date.now(), 'the plug is said ten minutes after it was last heard');
  let n = await during(() => says(value('d_0', 'onoff', 'on', true)));
  assert.ok(!drawn.has('AlertsStrip'), `another device's reading: ${said()}`);
  n = alerts.value.next;
  says(value('d_2', 'power_measurement', 'power', 99));
  assert.ok(alerts.value.next > n, 'heard again, its time is later');
  says(value('d_4', 'water_leak', 'leak', false), value('d_4', 'battery', 'level', 90), value('d_4', 'battery', 'low', false));
  send({ id: 'd_never', removed: true }, plug, climate);
  await settle(60);
  assert.equal(strip().length, 0, strip().join(' | '));
});

test('a device that changed redraws its own card and no other', async () => {
  const send = (d) => sockets.at(-1).say({ type: 'changed', topic: 'devices', data: { changed: [d] } });
  await during(() => send({ ...devices[1], name: 'Reading lamp' }));
  assert.equal(drawn.get('CardCell'), 1, said());
  assert.equal(drawn.get('SwitchTile'), 1, said());
  assert.ok(!drawn.has('SensorTile'), said());
  assert.equal(page.all((n) => n.is('tile-name') && n.textContent === 'Reading lamp').length, 1);
  // Its card's own settings, with the device as it was.
  await during(() => screen.changeMine((l) => ({ ...l, places: { p_0: { change: { d_1: { type: 'device', device: 'd_1', name: 'By the sofa' } } } } })));
  assert.equal(page.all((n) => n.is('tile-name') && n.textContent === 'By the sofa').length, 1, said());
  screen.changeMine(({ places: _, ...l }) => l);
  send(devices[1]);
  await settle(400);
  assert.equal(page.all((n) => n.is('tile-name') && /light d_1$/.test(n.textContent)).length, 1);
});

test('rooms off the screen are left undrawn, never while editing', async () => {
  const { arranging } = await load('/src/home/screen.ts');
  const rooms = () => page.all((n) => n.is('room')).map((n) => n.is('is-lazy'));
  assert.deepEqual(rooms(), Array(ROOMS).fill(true));
  arranging.value = true;
  await settle(100);
  assert.ok(rooms().length >= ROOMS && !rooms().includes(true), 'dragging measures the cards');
  arranging.value = false;
  await settle(100);
  assert.match(readFileSync(new URL('../src/styles/home.css', import.meta.url), 'utf8'), /\.room\.is-lazy \{\s*content-visibility: auto;/);
});

test('with the rooms as cards, a reading redraws the card of its room alone, and one no card shows none', async () => {
  screen.changeMine((l) => ({ ...l, room_cards: true }));
  // Their chunk is loaded with the first one shown.
  for (let i = 0; i < 50 && page.all((n) => n.is('card-room')).length < ROOMS; i++) await settle(100);
  assert.equal(page.all((n) => n.is('card-room')).length, ROOMS);
  let n = await during(() => says(value('d_4', 'temperature_measurement', 'temperature', 25)));
  assert.equal(drawn.get('RoomCard'), 1, said());
  assert.ok(n <= 12, `${n}: ${said()}`);
  n = await during(() => says(value('d_2', 'power_measurement', 'power', 101)));
  assert.ok(!drawn.has('RoomCard') && n <= 3, `${n}: ${said()}`);
  screen.changeMine((l) => ({ ...l, room_cards: false }));
  await settle(400);
});

test('a command redraws the tile it acts on and what counts it, and its end too', async () => {
  const [light, other] = devices;
  // The counts beside: the room's and the home's status lines, and the room's switch of its lights.
  const own = { SwitchTile: 1, StatusLine: 2, GroupToggle: 1 };
  const send = () => commands.command(light, 'main', 'onoff', 'turn_off', undefined, [{ part: 'main', capability: 'onoff', value: 'on', data: false }]);
  await during(send);
  assert.equal(commands.shown(light.id, 'main', 'onoff', 'on').data, false, 'shown at once');
  assert.equal(commands.shown(other.id, 'main', 'onoff', 'on').data, true);
  assert.ok(commands.partOutcome(light.id, 'main'), 'marked as sending');
  // Two steps: the value and the mark, then the operation the core made of it.
  for (const [name, most] of Object.entries(own)) assert.ok((drawn.get(name) ?? 0) <= 2 * most, `${name} in ${said()}`);
  for (const x of ['Home', 'RoomSection', 'CardCell', 'SensorTile']) assert.ok(!drawn.has(x), `${x} in ${said()}`);
  await during(() => says(value(light.id, 'onoff', 'on', false)));
  assert.equal(commands.shown(light.id, 'main', 'onoff', 'on').pending, false, 'the reading that agrees ends it');
  assert.ok((drawn.get('SwitchTile') ?? 0) <= 2, said());
});

test("a room's own page says its name once, with its status under it and its switches kept", async () => {
  const { RoomPage } = await load('/src/home/Home.tsx');
  const room = await draw(h(RoomPage, { params: { id: 'p_1' } }));
  // The moods and the lighting of a room with lights, a chunk each.
  for (let i = 0; i < 50 && !room.all((n) => n.is('moods')).length; i++) await settle(100);
  await settle(500);
  const headings = room.all((n) => /^h[1-6]$/.test(n.localName));
  assert.deepEqual(headings.map((n) => `${n.localName} ${n.textContent}`), ['h1 Room 1']);
  assert.match(headings[0].parentNode.textContent, /21.*°.*2 lights on.*45/, 'the status is under the title');
  assert.equal(room.all((n) => n.is('room'))[0].attributes['aria-label'], 'Room 1');
  assert.equal(room.all((n) => n.is('group-chip')).length, 2, 'its lights and its plugs');
  assert.equal(room.all((n) => n.is('cell')).length, 6);
});
