// What the page offers by a person's rights, as the core works them out (`right_for_place` and `right_for_device`,
// crates/homesm-core/src/model.rs; docs/development/ui.md, "Signing in and a person's rights"): the widest of the home's
// right, of the place's and every place's around it up to the home, and of the device's own.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, settle } from './harness.mjs';

const RIGHTS = ['none', 'see', 'control', 'configure', 'administer'];
const PLACES = [
  { id: 'p_home', type: 'home', name: 'Home' },
  { id: 'p_ground', type: 'floor', name: 'Ground floor', parent: 'p_home', order: 0 },
  { id: 'p_attic', type: 'floor', name: 'Attic', parent: 'p_home', order: 1 },
  { id: 'p_kitchen', type: 'room', name: 'Kitchen', parent: 'p_ground', order: 0 },
  { id: 'p_study', type: 'room', name: 'Study', parent: 'p_attic', order: 0 },
];
const device = (id, place, more = {}) => ({ id, name: id, kind: 'light', module: 'zigbee', availability: 'online', parts: [], ...(place ? { place } : {}), ...more });
const DEVICES = [
  device('d_lamp', 'p_kitchen'),
  device('d_desk', 'p_study'),
  device('d_loose'),
  device('d_backup', 'p_kitchen', { kind: 'other', module: 'commands' }),
  device('d_gate', undefined, { shared: { home: 'p_yard', name: 'Yard', right: 'control' } }),
];
let live;
let system;
let mayRun;

const is = (rights) => (system.session.value = { person: { id: 'u_mia', name: 'Mia' }, rights });
/** The right the page finds: the widest it says yes to. */
const right = (where) => RIGHTS.findLast((r) => system.may(r, where));

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  ({ mayRun } = await load('/src/state/run-right.ts'));
});
beforeEach(() => {
  live.places.value = PLACES;
  live.devices.value = DEVICES;
});
after(done);

test('a right on the home’s place is one for every floor, room and device in it, and none for the home itself', () => {
  is({ home: 'none', places: { p_home: 'control' } });
  for (const place of ['p_home', 'p_ground', 'p_kitchen']) assert.equal(right({ place }), 'control', place);
  assert.equal(right({ device: 'd_lamp' }), 'control');
  // The core asks for the home's own right for what is the whole home's (its mode, its automations).
  assert.equal(right(), 'none');
  // A device in no place is in no chain of places.
  assert.equal(right({ device: 'd_loose' }), 'none');
});

test('a right on a floor is one for its rooms and their devices, and for no other floor’s', () => {
  is({ home: 'see', places: { p_ground: 'configure' } });
  assert.equal(right({ place: 'p_kitchen' }), 'configure');
  assert.equal(right({ device: 'd_lamp' }), 'configure');
  assert.equal(right({ place: 'p_study' }), 'see');
  assert.equal(right({ device: 'd_desk' }), 'see');
  assert.equal(right({ place: 'p_home' }), 'see');
});

test('the widest of the chain counts: a narrower right nearer by takes nothing away', () => {
  is({ home: 'see', places: { p_home: 'control', p_kitchen: 'see' }, devices: { d_lamp: 'none' } });
  assert.equal(right({ place: 'p_kitchen' }), 'control');
  assert.equal(right({ device: 'd_lamp' }), 'control');
});

test('a right on a device is that device’s alone', () => {
  is({ home: 'none', devices: { d_lamp: 'control' } });
  assert.equal(right({ device: 'd_lamp' }), 'control');
  assert.equal(right({ device: 'd_desk' }), 'none');
  assert.equal(right({ place: 'p_kitchen' }), 'none');
});

test('no right anywhere, and nobody signed in, may nothing', () => {
  is({ home: 'none' });
  assert.equal(right({ place: 'p_kitchen' }), 'none');
  assert.equal(right({ device: 'd_lamp' }), 'none');
  assert.equal(mayRun(), false);
  system.session.value = null;
  assert.equal(system.may('none'), false);
  assert.equal(mayRun(), false);
});

test('a room moved to another floor takes that floor’s right, and its devices with it', () => {
  is({ home: 'none', places: { p_attic: 'control' } });
  assert.equal(right({ device: 'd_lamp' }), 'none');
  live.places.value = PLACES.map((p) => (p.id === 'p_kitchen' ? { ...p, parent: 'p_attic' } : p));
  assert.equal(right({ place: 'p_kitchen' }), 'control');
  assert.equal(right({ device: 'd_lamp' }), 'control');
});

test('a device is judged by the place it is in, whichever place is named beside it', () => {
  is({ home: 'none', places: { p_attic: 'control' } });
  assert.equal(right({ device: 'd_lamp', place: 'p_study' }), 'none');
  // One the page does not know, by the place named.
  assert.equal(right({ device: 'd_new', place: 'p_study' }), 'control');
});

test('a program on this machine is given by its device alone, except to an administrator', () => {
  is({ home: 'configure', places: { p_kitchen: 'configure' } });
  assert.equal(right({ device: 'd_backup' }), 'none');
  is({ home: 'none', devices: { d_backup: 'control' } });
  assert.equal(right({ device: 'd_backup' }), 'control');
  is({ home: 'administer' });
  assert.equal(right({ device: 'd_backup' }), 'administer');
});

test('what a building shares has at most the grant’s right (`shared_right`, building.rs)', () => {
  is({ home: 'configure' });
  assert.equal(right({ device: 'd_gate' }), 'control');
  is({ home: 'configure', shared: 'see' });
  assert.equal(right({ device: 'd_gate' }), 'see');
  is({ home: 'administer' });
  assert.equal(right({ device: 'd_gate' }), 'control');
});

test('places in a ring end the walk', () => {
  live.places.value = PLACES.map((p) => (p.id === 'p_home' ? { ...p, parent: 'p_kitchen' } : p));
  is({ home: 'see' });
  assert.equal(right({ place: 'p_kitchen' }), 'see');
});

test('running a rule, routine or scene by hand takes the right to control anything at all (`widest`)', () => {
  for (const rights of [{ home: 'control' }, { home: 'none', places: { p_study: 'control' } }, { home: 'see', devices: { d_lamp: 'configure' } }]) {
    is(rights);
    assert.equal(mayRun(), true, JSON.stringify(rights));
  }
  is({ home: 'see', places: { p_study: 'see' } });
  assert.equal(mayRun(), false);
});

test('a person’s and a group’s right on a device’s page is the same rule', async () => {
  const { rightIn } = await load('/src/pages/access.ts');
  const [lamp, desk, loose, backup] = DEVICES;
  const rights = { home: 'none', places: { p_home: 'see', p_ground: 'control' }, devices: { d_backup: 'see' } };
  assert.deepEqual([lamp, desk, loose, backup].map((d) => rightIn(rights, d)), ['control', 'see', 'none', 'see']);
});

test('the Rooms page offers a floor’s rooms to whoever may configure that floor, and the home’s order to nobody else', async () => {
  answers(() => ({}));
  const { PlacesPage } = await load('/src/pages/Places.tsx');
  const labels = async (rights) => {
    is(rights);
    const page = await draw(h(PlacesPage, {}));
    await settle();
    return page.all((n) => n.localName === 'button').map((b) => b.getAttribute('aria-label') || b.textContent);
  };
  const of = (list, words) => list.filter((x) => x === words).length;
  const all = await labels({ home: 'configure' });
  const floor = await labels({ home: 'none', places: { p_ground: 'configure' } });
  const none = await labels({ home: 'see' });
  assert.deepEqual([of(all, 'Edit'), of(all, 'Add a floor'), all.filter((x) => /Ground floor|Attic/.test(x)).length], [4, 1, 2]);
  assert.deepEqual([of(floor, 'Edit'), of(floor, 'Add a floor'), floor.filter((x) => /Ground floor|Attic/.test(x)).length], [2, 0, 1]);
  assert.deepEqual(none, []);
});

test('how someone else signs in is shown to an administrator alone, and nobody else’s page asks for their presence settings', async () => {
  const { PersonPage } = await load('/src/people/PersonPage.tsx');
  const eva = { id: 'u_eva', name: 'Eva', user: 'eva' };
  system.people.value = [eva, { id: 'u_mia', name: 'Mia' }];
  const asked = [];
  answers((method, path) => {
    asked.push(path);
    return path === '/people/u_eva' ? eva : path === '/people' ? system.people.value : path.includes('/groups') ? [] : path === '/presence' ? { people: [] } : path.includes('routines') ? [] : { channels: [], commands: [], tracking: false, role: 'resident', sources: [], share: 'home', leave_delay: 'PT5M' };
  });
  const page = async (rights) => {
    is(rights);
    asked.length = 0;
    const drawn = await draw(h(PersonPage, { params: { id: 'u_eva' } }));
    await settle();
    return drawn.textContent;
  };
  assert.doesNotMatch(await page({ home: 'see' }), /Signing in|password/i);
  assert.ok(!asked.includes('/people/u_eva/presence'), asked.join(' '));
  assert.match(await page({ home: 'administer' }), /Signing in/);
  assert.ok(asked.includes('/people/u_eva/presence'), asked.join(' '));
});
