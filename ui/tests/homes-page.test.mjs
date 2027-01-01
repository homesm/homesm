// The Homes page while no home of another hub is added: with one home here it is the only one so far; with more homes on
// this hub it says that they are all here.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, settle } from './harness.mjs';

const home = (id, name, more = {}) => ({ id, name, here: false, local: true, home: id, state: 'online', summary: { name, devices: 3, not_answering: 0, networks: [], attention: [], people_home: 1 }, ...more });
const HERE = home('here', 'Our house', { here: true });
let HomesPage;

before(async () => {
  const system = await load('/src/state/system.ts');
  system.setSystem({ name: 'Our house', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_eva', name: 'Eva' }, rights: { home: 'administer' } };
  document.addEventListener ??= () => {};
  document.removeEventListener ??= () => {};
  ({ HomesPage } = await load('/src/pages/Homes.tsx'));
});
after(done);

const said = async (homes) => {
  answers((_method, path) => (path === '/homes' ? { homes, limit: 20 } : {}));
  const page = await draw(h(HomesPage, {}));
  await settle();
  return ['Only this home so far', 'All these homes are on this hub'].filter((x) => page.textContent.includes(x));
};

test('one home alone is the only one so far', async () => {
  assert.deepEqual(await said([HERE]), ['Only this home so far']);
});

test('several homes on this hub are all here, and a home of another hub ends the note', async () => {
  const flat = home('p_flat', 'Grandma’s flat');
  assert.deepEqual(await said([HERE, flat]), ['All these homes are on this hub']);
  assert.deepEqual(await said([HERE, flat, home('h_far', 'Workshop', { local: false })]), []);
});
