// Sign out over the app's link (docs/development/ui.md, "Phones"): a session
// that came over the link (`Session.linked`) is the paired phone's, so Sign
// out is not offered and one line says where the phone is removed.
import assert from 'node:assert/strict';
import { h } from 'preact';
import { after, test } from 'node:test';
import { answers, done, draw, load, settle, sockets } from './harness.mjs';

after(done);

const person = { id: 'u_amy', name: 'Amy', user: 'amy' };

test('a browser is offered Sign out', async () => {
  const { SignOut } = await load('/src/pages/Settings.tsx');
  const { session } = await load('/src/state/system.ts');
  session.value = { person, rights: { home: 'administer' }, linked: false };
  const page = await draw(h(SignOut, {}));
  assert.ok(page.all((n) => n.localName === 'button' && n.textContent.trim() === 'Sign out').length === 1, page.textContent);
  assert.ok(!page.textContent.includes('is paired'), page.textContent);
});

test('a paired phone is told where it is removed, and offered no Sign out', async () => {
  const { SignOut } = await load('/src/pages/Settings.tsx');
  const { session } = await load('/src/state/system.ts');
  session.value = { person, rights: { home: 'administer' }, linked: true };
  const page = await draw(h(SignOut, {}));
  assert.equal(page.all((n) => n.localName === 'button').length, 0, page.textContent);
  assert.match(page.textContent, /This phone is paired with the home\. It is removed in Settings › Phones\./);
});

// Whose the page is (app.tsx, `anotherPerson`): the screen, the menu and the lists it read stay in its memory.
const core = (who) => (method, path, body) => {
  if (method === 'PUT') return body;
  if (path === '/session/sign-in' || path === '/session') return { person: { id: who, name: who }, rights: { home: 'administer' }, region: {} };
  if (path === `/people/${who}/screen`) return { screen: { format: 1, favourites: [`d_${who}`] }, own: true, layers: [{ screen: { format: 1 } }] };
  if (path === '/catalogue') return { capabilities: [], kinds: [], units: { units: [] } };
  if (path === '/menu') return { hidden: [], order: [], screens: {}, left_out: [], not_shown: { menu: [], settings: [], home_screen: [] } };
  return path === '/system' ? { name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' } : [];
};

test('another person who signs in on the same page gets a page that is theirs; the same person goes on with this one', async () => {
  const { enter, signOut } = await load('/src/app.tsx');
  const { session } = await load('/src/state/system.ts');
  const { ensureScreen, favourites } = await load('/src/home/screen.ts');
  const { api } = await load('/src/api/client.ts');
  let loads = 0;
  location.reload = () => loads++;
  const signIn = async (who) => {
    answers(core(who));
    session.value = await api.signIn({ user: who, password: 'x' });
    await enter();
    ensureScreen();
    await settle();
  };
  await signIn('u_amy');
  assert.deepEqual(favourites.value, ['d_u_amy']);
  await signOut();
  await signIn('u_amy');
  assert.equal(loads, 0, 'the same person: nothing to load again');
  await signOut();
  const opened = sockets.length;
  await signIn('u_paula');
  assert.equal(loads, 1, 'another person: the page is loaded again, with nothing of the one before');
  assert.equal(sockets.length, opened, 'and nothing is begun for them on the page of the one before');
});
