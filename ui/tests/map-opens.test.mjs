// Where the map of people and places opens (docs/maps.md, "In the browser"): on what it has to show, before it asks for
// a tile, so none is fetched for a view nobody sees; on the time zone's own area only with nothing to show. Leaflet runs
// here as in a browser, in the tests' page with what it needs besides: sizes, classes, drawings.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h, render } from 'preact';
import { answers, done, draw, load, requests, settle } from './harness.mjs';

const drawing = new Proxy({}, { get: () => () => ({ width: 8 }), set: () => true });
const dressed = (make) =>
  (...of) => {
    const el = make(...of);
    return Object.assign(el, { children: el.childNodes, className: '', clientWidth: 380, clientHeight: 300, classList: { add() {}, remove() {}, toggle() {}, contains: () => false }, createSVGRect() {}, getContext: () => drawing });
  };

let PeopleMap;
before(async () => {
  document.createElement = dressed(document.createElement);
  document.createElementNS = dressed(document.createElementNS);
  document.createDocumentFragment = () => document.createElement('div');
  Object.assign(navigator, { platform: 'Node' });
  Object.assign(globalThis, { screen: {}, Element: class {}, getComputedStyle: () => ({ getPropertyValue: () => '' }) });
  ({ PeopleMap } = await load('/src/map/PeopleMap.tsx'));
});
after(done);

const home = { id: 'z_home', name: 'Our house', icon: 'home', latitude: 51.5, longitude: -0.1, radius: 100, home: true };
const amy = { key: 'u_amy', name: 'Amy', icon: 'user', latitude: 51.505, longitude: -0.11, person: { id: 'u_amy', colour: 'teal' } };

/** The zooms of the tiles asked for so far. */
const asked = () => [...new Set(requests.flatMap((r) => r.path.match(/^\/maps\/tiles\/openfreemap\/(\d+)\//)?.[1] ?? []))].map(Number);

/** The zooms of the tiles a map asks for from its first moment on. */
async function zooms(props) {
  requests.length = 0;
  await draw(h(PeopleMap, { source: 'openfreemap', zone: 'Europe/London', zones: [], marks: [], label: 'Map', ...props }));
  return asked();
}

test('a card and the page open on the people and the home, and ask for no tile of another view', async () => {
  assert.deepEqual(await zooms({ still: true, zones: [home], marks: [amy] }), [14]);
  assert.deepEqual(await zooms({ zones: [home], marks: [amy] }), [14]);
});

test('a zone being changed opens the map on its circle', async () => {
  assert.deepEqual(await zooms({ zones: [home], editing: { latitude: 51.52, longitude: -0.13, radius: 5000 } }), [11]);
});

test('with nothing to show it opens on the time zone’s own area', async () => {
  const { ZONE_PLACES } = await load('/src/map/zones.ts');
  assert.deepEqual(await zooms({}), [ZONE_PLACES['Europe/London'][2]]);
});

test('the card waits for everyone’s place, and opens with someone far away in view', async () => {
  const { setSystem } = await load('/src/state/system.ts');
  const { household } = await load('/src/state/presence.ts');
  const { mapNow } = await load('/src/people/whereabouts.ts');
  const { MapCard } = await load('/src/home/cards/map.tsx');
  setSystem({ name: 'Our house', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'] });
  household.value = { people: [{ id: 'u_amy', name: 'Amy', colour: 'teal', role: 'resident' }] };
  answers((_method, path) => (path === '/zones' ? { home: { id: 'z_home', latitude: 51.5, longitude: -0.1 }, home_radius: 100, zones: [] } : path === '/presence' ? household.value : path === '/people' ? [] : {}));
  requests.length = 0;
  const card = await draw(h(MapCard, { card: { type: 'map' } }));
  assert.ok(requests.some((r) => r.path === '/zones'));
  assert.deepEqual(asked(), [], 'the home alone is known');
  assert.match(card.textContent, /Loading/);
  // 40 km west of home: the map steps back to have both on it.
  mapNow.value = { people: [{ id: 'u_amy', latitude: 51.5, longitude: -0.68, accuracy: 10, at: new Date().toISOString() }], devices: [] };
  await settle();
  assert.deepEqual(asked(), [9]);
  // Off the page, it no longer waits for that place to turn old.
  render(null, card);
});

test('without the event connection no place comes, and the card opens on the home after two seconds', async () => {
  const { mapNow } = await load('/src/people/whereabouts.ts');
  const { MapCard } = await load('/src/home/cards/map.tsx');
  mapNow.value = null;
  requests.length = 0;
  const card = await draw(h(MapCard, { card: { type: 'map' } }));
  assert.deepEqual(asked(), []);
  assert.match(card.textContent, /Loading/);
  await settle(2200);
  assert.deepEqual(asked(), [14]);
  assert.doesNotMatch(card.textContent, /Loading/);
  render(null, card);
});
