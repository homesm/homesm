// What runs beside HomeSM on its machine (docs/contracts/api.md, "Behind a
// web server" and "The machine's own page"): the two last cards of Settings ›
// Connection, for administrators of the installation alone, and the button to
// the machine's own page in the menu, in a tab of its own; not where only
// HomeSM answers.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, refused, requests, settle } from './harness.mjs';

let system, menu, app, Beside;
const home = (extra = {}) => ({ name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'], ...extra });
const admin = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' }, installation: 'administer' };
const PAGE = { name: 'My NAS', address: '5000' };

before(async () => {
  location.hostname = 'hub.local';
  system = await load('/src/state/system.ts');
  menu = await load('/src/state/menu.ts');
  app = await load('/src/app.tsx');
  Beside = (await load('/src/pages/settings/Beside.tsx')).BesideSection;
  menu.menu.value = { hidden: [], folded: false, presets: [], not_shown: { menu: [], settings: [], home_screen: [] } };
});
after(done);

const links = (at) => at.all((n) => n.localName === 'a' && n.getAttribute('target') === '_blank');
const titles = (at) => at.all((n) => n.is('card-title')).map((n) => n.textContent);
const button = (at, text) => at.all((n) => n.localName === 'button' && n.is('btn') && n.textContent === text)[0];
const sent = () => requests.filter((r) => r.method === 'PATCH' && r.path.endsWith('/system')).map((r) => r.body);

test('nobody but an administrator of the installation sees the cards', async () => {
  system.session.value = admin;
  system.setSystem(home());
  assert.deepEqual(titles(await draw(h(Beside, {}))), []);
  system.setSystem(home({ behind_web_server: false }));
  const at = await draw(h(Beside, {}));
  assert.deepEqual(titles(at), ['This machine’s own page']);
  assert.deepEqual(at.all((n) => n.is('switch-row-label')).map((n) => n.textContent), ['Behind another web server']);
});

test('the switch turns the web server on, and a refusal leaves it as it was', async () => {
  system.session.value = admin;
  system.setSystem(home({ behind_web_server: false }));
  requests.length = 0;
  answers((method) => (method === 'PATCH' ? home({ behind_web_server: true }) : {}));
  const at = await draw(h(Beside, {}));
  const turn = () => at.all((n) => n.getAttribute('role') === 'switch')[0];
  assert.equal(turn().getAttribute('aria-checked'), 'false');
  turn().click();
  await settle();
  assert.deepEqual(sent(), [{ behind_web_server: true }]);
  assert.equal(turn().getAttribute('aria-checked'), 'true');
  answers(() => refused(409, 'conflict'));
  turn().click();
  await settle();
  assert.equal(turn().getAttribute('aria-checked'), 'true');
});

test('a page that is set is opened and removed, and one given at the start is not changed here', async () => {
  system.session.value = admin;
  system.setSystem(home({ behind_web_server: false, own_page: PAGE }));
  requests.length = 0;
  answers((method) => (method === 'PATCH' ? home({ behind_web_server: false }) : {}));
  const at = await draw(h(Beside, {}));
  const [open] = links(at);
  assert.equal(open.textContent, 'Open My NAS');
  assert.equal(open.getAttribute('href'), 'http://hub.local:5000/');
  assert.equal(open.getAttribute('rel'), 'noopener noreferrer');
  button(at, 'Remove').click();
  await settle();
  assert.deepEqual(sent(), [{ own_page: null }]);
  assert.equal(links(at).length, 0);
  assert.equal(button(at, 'Remove'), undefined);

  system.setSystem(home({ behind_web_server: true, own_page: PAGE, given_at_start: ['behind_web_server', 'own_page'] }));
  const fixed = await draw(h(Beside, {}));
  assert.ok(fixed.all((n) => n.getAttribute('role') === 'switch')[0].attributes.disabled !== undefined);
  assert.equal(fixed.all((n) => n.localName === 'input').length, 0);
  assert.equal(fixed.all((n) => n.localName === 'p' && n.textContent === 'Set where HomeSM is started, and changed there.').length, 2);
  assert.equal(links(fixed).length, 1);
});

test('the menu has the button at home only, in the sidebar and under More', async () => {
  const shown = async (session, page = PAGE) => {
    system.session.value = session;
    system.setSystem(home({ behind_web_server: false, ...(page ? { own_page: page } : {}) }));
    const side = await draw(h(app.Nav, {}));
    const phone = await draw(h(app.BottomNav, { items: app.navShown(), path: '/' }));
    phone.all((n) => n.localName === 'button' && n.textContent === 'More')[0].click();
    await settle();
    return [side, phone].map((at) => links(at).map((a) => [a.textContent, a.getAttribute('href')]));
  };
  const at = [['My NAS', 'http://hub.local:5000/']];
  assert.deepEqual(await shown(admin), [at, at]);
  assert.deepEqual(await shown(admin, { name: 'Router', address: 'https://router.lan/' }), [[['Router', 'https://router.lan/']], [['Router', 'https://router.lan/']]]);
  assert.deepEqual(await shown(admin, null), [[], []]);
  assert.deepEqual(await shown({ ...admin, from_away: true }), [[], []]);
  assert.deepEqual(await shown({ ...admin, linked: { id: 'l_1' } }), [[], []]);
});
