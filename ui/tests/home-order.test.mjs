// The home screen from top to bottom (docs/development/ui.md, "Hunches"): what needs attention, the favourites, then what
// HomeSM suggests, then the floors; and while it is arranged every card is one button named after the card
// (home/edit/cells.tsx), with "Add a card" last in each list.
import assert from 'node:assert/strict';
import { h } from 'preact';
import { after, before, test } from 'node:test';
import { answers, done, draw, load, settle, sockets } from './harness.mjs';

after(done);
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= clearTimeout;
globalThis.dispatchEvent ??= () => true;

const places = [
  { id: 'p_home', type: 'home', name: 'Home' },
  { id: 'p_hall', type: 'room', name: 'Hall', parent: 'p_home', order: 0 },
  { id: 'p_bath', type: 'room', name: 'Bath', parent: 'p_home', order: 1 },
];
const lamp = (id, name, place, more = []) => ({ id, module: 'sim', name, kind: 'light', place, availability: 'online', parts: [{ id: 'main', kind: 'light', capabilities: [{ capability: 'onoff' }, ...more] }] });
const devices = [lamp('d_hall', 'Hall lamp', 'p_hall'), lamp('d_leak', 'Washer', 'p_bath', [{ capability: 'water_leak' }])];
const HUNCH = { id: 'h_0123456789abcdef', kind: 'left_on', device: 'd_hall', part: 'main', capability: 'onoff', command: 'off', at: '23:10', check_at: '23:20', seen: 9, of: 10, rule: {} };
const SCREEN = { format: 2, often_used: false, favourites: [{ id: 'c_1', type: 'device', device: 'd_hall' }, { id: 'c_2', type: 'agenda' }] };

let page;
before(async () => {
  const live = await load('/src/state/live.ts');
  const system = await load('/src/state/system.ts');
  const { Home } = await load('/src/home/Home.tsx');
  answers((_method, path) =>
    path.includes('/screen') ? { screen: SCREEN, own: true, layers: [{ owner: 'home', screen: SCREEN }] } : path === '/presence' ? { people: [] } : [],
  );
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  live.startEvents();
  sockets.at(-1).open();
  page = await draw(h(Home, {}));
  const socket = sockets.at(-1);
  socket.say({ type: 'state', topic: 'places', data: places });
  socket.say({ type: 'state', topic: 'devices', data: devices });
  socket.say({ type: 'state', topic: 'values:all', data: [{ device: 'd_leak', part: 'main', capability: 'water_leak', value: 'leak', data: true, quality: 'fresh', at: new Date().toISOString() }] });
  socket.say({ type: 'state', topic: 'hunches', data: { on: true, hunches: [HUNCH] } });
  await settle(400);
});

test('what needs attention stands on top, a hunch after the favourites and before the rooms', async () => {
  const order = page.all((n) => ['alerts', 'alert-item', 'hunch', 'room'].some((c) => n.is(c))).map((n) => (n.is('hunch') ? 'hunch' : n.is('room') ? n.attributes['aria-labelledby'] : 'alert'));
  assert.deepEqual([...new Set(order)], ['alert', 'favourites', 'hunch', 'room-p_hall', 'room-p_bath']);
});

test('"Put in rooms" counts the things kept in the whole home, not what is the home’s own or moves about', async () => {
  const model = await load('/src/home/model.ts');
  const live = await load('/src/state/live.ts');
  const before = live.devices.value;
  const own = (module, kind) => ({ ...lamp(`d_${module}_${kind}`, kind, 'p_home'), module, kind });
  live.devices.value = [...before, own('helpers', 'helper'), own('lists', 'list'), own('calendars', 'calendar'), own('energy', 'home_energy'), own('ble', 'tag'), own('phones', 'tracker'), { ...own('online', 'weather'), service: true }];
  assert.deepEqual(model.toSort.value, []);
  live.devices.value = [...live.devices.value, lamp('d_new', 'Lamp of no room', 'p_home')];
  assert.deepEqual(model.toSort.value.map((d) => d.id), ['d_new']);
  live.devices.value = before;
});

test('while it is arranged every card is a button named after it, and nothing is suggested', async () => {
  const { startEditing, gallery, sheet } = await load('/src/home/editing.ts');
  assert.equal(page.all((n) => n.is('cell-edit')).length, 0);
  await startEditing();
  await settle(200);
  const over = page.all((n) => n.is('cell-edit'));
  assert.deepEqual(over.slice(0, 2).map((n) => n.attributes['aria-label']), ['Change Hall lamp', 'Change Next up']);
  assert.equal(page.all((n) => n.is('hunch')).length, 0);
  over[1].click();
  assert.deepEqual(sheet.value, { where: { favourites: true }, key: 'c_2' });
  sheet.value = null;
  page.all((n) => n.is('cell-add'))[0].click();
  assert.deepEqual(gallery.value, { favourites: true });
  gallery.value = null;
});
