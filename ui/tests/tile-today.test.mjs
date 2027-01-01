// A sensor's tile that shows what a total counted today (docs/development/ui.md, "Tiles"): the number is of the history,
// so it stays on the tile of a device with no reading now; its tone and an air level are of a reading alone.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, requests, settle } from './harness.mjs';

const part = { id: 'main', capabilities: [{ capability: 'energy_meter' }, { capability: 'air_quality' }] };
const meter = { id: 'd_meter', name: 'Meter', kind: 'power_meter', module: 'zigbee', availability: 'online', parts: [part] };
const look = { show: [{ capability: 'energy_meter', value: 'imported', total: 'today' }, { capability: 'air_quality', value: 'level' }] };
let live;
let tile;

before(async () => {
  live = await load('/src/state/live.ts');
  const system = await load('/src/state/system.ts');
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_mia', name: 'Mia' }, rights: { home: 'view' } };
  system.catalogue.value = { capabilities: [{ id: 'energy_meter', values: [{ id: 'imported', type: 'number', unit: 'kilowatt_hour', statistics: 'total' }] }], units: [], kinds: [] };
  live.devices.value = [meter];
  answers((_method, path) => (path.startsWith('/history/samples') ? { resolution: '1h', points: [[Date.now(), 0.7], [Date.now(), 0.8]] } : path.startsWith('/calendar/items') ? { items: [] } : {}));
  const { Tile } = await load('/src/home/Tile.tsx');
  tile = await draw(h(Tile, { spec: { device: meter, part, kind: 'sensor' }, look }));
  await settle();
});
after(done);

test('the total of today shows with no reading of the device, and nothing is said of a value there is none of', () => {
  assert.ok(requests.some((r) => r.path.startsWith('/history/samples')));
  assert.match(tile.textContent, /Energy today1\.5 /);
  assert.equal(tile.all((n) => n.is('tile-level')).length, 0);
});

test('once a reading arrives, the air’s level is said too', async () => {
  live.reading('d_meter', 'main', 'air_quality', 'level').value = { device: 'd_meter', part: 'main', capability: 'air_quality', value: 'level', data: 'poor', quality: 'fresh', at: new Date().toISOString() };
  await settle();
  assert.match(tile.all((n) => n.is('tile-level'))[0].textContent, /poor/i);
  assert.match(tile.textContent, /Energy today1\.5 /);
});

test('what counts, charges or works has a tile that says its state, never only a word to open it', async () => {
  const { tilesOf } = await load('/src/home/model.ts');
  const { placeWords } = await load('/src/pages/placeWords.ts');
  const { defaultShow } = await load('/src/home/shows.ts');
  const device = (capability, more = {}) => ({ id: `d_${capability}`, name: capability, kind: 'other', module: 'sim', parts: [{ id: 'main', capabilities: [{ capability }] }], ...more });
  for (const c of ['operational_state', 'ev_charger', 'vehicle', 'energy_storage', 'water_meter', 'gas_meter', 'heat_meter', 'state_time', 'home_energy', 'surplus', 'grid_mix', 'workday', 'storage']) assert.equal(tilesOf(device(c))[0].kind, 'sensor', c);
  // A meter of one's own (this month's water) shows its own count; a meter shows today's part of its total.
  const system = await load('/src/state/system.ts');
  system.catalogue.value = { capabilities: [{ id: 'water_meter', values: [{ id: 'volume', type: 'number', unit: 'litre', statistics: 'total' }] }], units: [], kinds: [] };
  const total = (d) => defaultShow(d, d.parts[0], 'sensor')[0].total;
  assert.equal(total(device('water_meter')), 'today');
  assert.equal(total(device('water_meter', { module: 'helpers', helper: { type: 'meter', period: 'month' } })), undefined);
  live.places.value = [{ id: 'p_home', type: 'home', name: 'Our house' }, { id: 'p_up', type: 'floor', name: 'Upstairs', parent: 'p_home' }, { id: 'p_bath', type: 'room', name: 'Bathroom', parent: 'p_up' }];
  assert.deepEqual(['p_home', 'p_bath', undefined].map(placeWords), ['The whole home', 'Upstairs › Bathroom', '']);
});

test('a calendar with nothing on says "Nothing", not that it is not known; it is not asked what power it draws, a lamp is', async () => {
  const calendar = { id: 'd_family', name: 'Family', kind: 'calendar', module: 'calendars', availability: 'online', parts: [{ id: 'main', capabilities: [{ capability: 'calendar', values: ['event', 'next_event', 'next_starts', 'today'] }] }] };
  const { Tile } = await load('/src/home/Tile.tsx');
  const at = await draw(h(Tile, { spec: { device: calendar, part: calendar.parts[0], kind: 'sensor' }, look: { show: [{ capability: 'calendar', value: 'event' }, { capability: 'calendar', value: 'next_event' }] } }));
  live.reading('d_family', 'main', 'calendar', 'next_event').value = { device: 'd_family', part: 'main', capability: 'calendar', value: 'next_event', data: 'Family dinner', quality: 'fresh', at: new Date().toISOString() };
  await settle();
  assert.match(at.textContent, /Nothing/);
  assert.match(at.textContent, /Family dinner/);
  assert.doesNotMatch(at.textContent, /Not known yet/);
  const { constantOffer } = await load('/src/pages/energyParts.ts');
  assert.equal(constantOffer(calendar), undefined);
  assert.equal(constantOffer({ id: 'd_box', name: 'Box', kind: 'router', module: 'fritz', parts: [{ id: 'main', capabilities: [] }] })?.id, 'main');
});

test('a player says what plays, and never the address of a sound it was given', async () => {
  const { mediaText } = await load('/src/controls/more.tsx');
  const speaker = { id: 'd_speaker', name: 'Speaker', kind: 'speaker', module: 'cast', availability: 'online', parts: [{ id: 'main', capabilities: [{ capability: 'media_playback' }] }] };
  const says = (value, data) => (live.reading('d_speaker', 'main', 'media_playback', value).value = { device: 'd_speaker', part: 'main', capability: 'media_playback', value, data, quality: 'fresh', at: new Date().toISOString() });
  const text = () => mediaText({ device: speaker, part: speaker.parts[0] });
  says('state', 'playing');
  says('title', 'Morning News');
  assert.equal(text(), 'Playing · Morning News');
  says('title', 'http://192.168.1.10:8080/clips/a1.mp3');
  assert.equal(text(), 'Playing');
});
