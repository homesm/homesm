// Apps from the Marketplace and Share in the app (docs/development/ui.md,
// "The marketplace", "Share"; docs/contracts/apps.md): an app in the list
// and its question, one added from its link, an update,
// what is said of an app that is blocked, withdrawn, stopped or has a new
// owner, its label on the Modules page and in "Add a device", and the one
// button of Share.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, module_, refused, requests, settle } from './harness.mjs';

const REPOSITORY = 'https://github.com/octo-cat/desk-plug';
const SHA = 'a'.repeat(64);
const COMMUNITY = 'Community · by octo-cat · not made or tested by HomeSM';
const UNLISTED = 'Not listed · from github.com/octo-cat/desk-plug · checked by nobody';

/** An app of the list, as the core answers one. */
const app = (x) => ({
  id: 'octo-cat.desk_plug',
  kind: 'module',
  name: 'Desk plug',
  summary: 'Plugs of the desk.',
  label: 'community',
  author: { name: 'octo-cat', url: 'https://github.com/octo-cat' },
  repository: 'octo-cat/desk-plug',
  licence: 'Apache-2.0',
  source: `${REPOSITORY}/`,
  support: `${REPOSITORY}/issues`,
  versions: [{ version: '1.1.0', homesm: '>=0.1.0', size: 40960, fits: true }],
  offered: '1.1.0',
  installable: true,
  memory_mib: 16,
  ...x,
});
const installed = (x) => ({ version: '1.0.0', label: 'community', author: 'octo-cat', at: '2026-11-10T18:30:00.000Z', files: [], module: 'app_0123456789', ...x });
/** The same app, installed from its link: in no list. */
const fromLink = (x) => app({ label: 'unlisted', author: undefined, versions: [], offered: undefined, installable: false, not_installable: 'unlisted', installed: installed({ label: 'unlisted', author: undefined }), ...x });
const market = (items, x) => ({ state: 'ready', official_source: true, signed: true, apps: true, share_app_address: 'https://github.com/homesm/homesm-marketplace/issues/new?template=app.yml', items, ...x });
const preview = (x) => ({ version: '1.1.0', sha256: SHA, descriptions: [], reach_changed: false, ...x });

let page, toasts, live, system, went;
before(async () => {
  page = await load('/src/pages/settings/Marketplace.tsx');
  toasts = (await load('/src/state/toasts.ts')).toasts;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
});
after(done);
beforeEach(() => {
  requests.length = 0;
  toasts.value = [];
  live.devices.value = [];
  live.modules.value = [];
  went = [];
  history.pushState = (_state, _title, to) => went.push(String(to));
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'] });
});

const button = (at, name) => at.all((n) => n.localName === 'button' && n.textContent === name)[0];
const off = (b) => b.disabled === true || b.getAttribute('disabled') !== null;
const itemPage = (item, x) => {
  answers((_method, path) => (path === '/cards' ? [] : path === '/marketplace' ? market([item], x) : {}));
  return draw(h(page.MarketItemPage, { params: { publisher: 'octo-cat', name: 'desk_plug' } }));
};
const question = (item, props) => draw(h(page.InstallDialog, { item, version: '1.1.0', market: null, onClose() {}, onDone() {}, onStale() {}, ...props }));

test('an app stands in the list as the rest does: its label first, then its name and that it is an app', async () => {
  answers((_m, path) => (path === '/cards' ? [] : market([app(), app({ id: 'octo-cat.big', name: 'Big', installable: false, not_installable: 'machine' })])));
  const list = await draw(h(page.MarketplaceSection, {}));
  const [row, other] = list.all((n) => n.is('market-row'));
  assert.equal(row.attributes.href, '/settings/marketplace/octo-cat/desk_plug');
  assert.ok(row.textContent.startsWith(`${COMMUNITY}Desk plugApp · Plugs of the desk.`), row.textContent);
  assert.match(other.textContent, /Not on this machine/);
  const share = list.all((n) => n.localName === 'a' && n.textContent === 'Share your app')[0];
  assert.equal(share.attributes.href, 'https://github.com/homesm/homesm-marketplace/issues/new?template=app.yml');
  assert.ok(button(list, 'Add from link'));
  // A machine that runs no apps, and a demo, add none from a link.
  for (const m of [market([], { apps: false }), { state: 'demo', items: [] }]) {
    answers((_m, path) => (path === '/cards' ? [] : m));
    assert.equal(button(await draw(h(page.MarketplaceSection, {})), 'Add from link'), undefined);
  }
});

test('the question before an app is installed says who made it and what it may do, and comes alone', async () => {
  answers((_m, path) => (path.endsWith('/preview') ? preview() : app({ installed: installed({ version: '1.1.0' }) })));
  let got;
  const at = await question(app(), { onDone: (i) => (got = i) });
  assert.match(at.textContent, /Install this app\?/);
  const text = at.all((n) => n.is('dlg-body'))[0].textContent;
  assert.ok(text.startsWith(`${COMMUNITY}Desk plug Version 1.1.0`), text);
  assert.match(text, /This is a program from someone else\. HomeSM did not make or test it\. It can do on this machine whatever HomeSM itself can: install it only if you trust who made it\./);
  assert.equal(at.all((n) => n.is('notice')).length, 1, 'one warning');
  // Nothing of a description's or a recipe's question.
  assert.doesNotMatch(text, /This item contacts|A recipe|Before you install/);
  button(at, 'Install').click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'POST', path: '/marketplace/items/octo-cat.desk_plug/install', body: { version: '1.1.0', sha256: SHA } });
  assert.equal(got.installed.version, '1.1.0');
  // One HomeSM made carries no warning.
  const official = await question(app({ label: 'official', author: undefined }));
  assert.equal(official.all((n) => n.is('notice')).length, 0);
});

test('an update of an app is one question', async () => {
  const item = app({ installed: installed({ update: '1.1.0' }) });
  answers((_m, path) => (path.endsWith('/preview') ? preview({ installed: '1.0.0' }) : item));
  const at = await question(item);
  assert.match(at.textContent, /It takes the place of version 1\.0\.0/);
  button(at, 'Install 1.1.0').click();
  await settle();
  assert.deepEqual(requests.at(-1).body, { version: '1.1.0', sha256: SHA });
});

test('an app is added from its link: the address, the question with one warning, installed', async () => {
  const look = { listed: false, item: fromLink({ installed: undefined, installable: true, not_installable: undefined }), preview: preview() };
  answers((_m, path) => (path === '/cards' ? [] : path === '/marketplace' ? market([]) : path === '/marketplace/link' ? look : fromLink()));
  const at = await draw(h(page.MarketplaceSection, {}));
  button(at, 'Add from link').click();
  await settle();
  const show = button(at, 'Show the app');
  assert.ok(off(show), 'nothing is looked at without an address');
  at.all((n) => n.localName === 'input' && n.attributes.placeholder)[0].fire('input', { target: { value: ` ${REPOSITORY} ` } });
  await settle();
  at.all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'POST', path: '/marketplace/link', body: { address: REPOSITORY } });
  const text = at.all((n) => n.is('dlg-body'))[0].textContent;
  assert.ok(text.startsWith(`${UNLISTED}Desk plug Version 1.1.0`), text);
  assert.match(text, /a program from someone else, and nobody checked it\. It can do on this machine whatever HomeSM itself can: install it only if you trust who made it\./);
  assert.equal(at.all((n) => n.is('notice')).length, 1, 'one warning');
  button(at, 'Install').click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'POST', path: '/marketplace/link/install', body: { address: REPOSITORY, version: '1.1.0', sha256: SHA } });
  assert.deepEqual(went, ['/settings/marketplace/octo-cat/desk_plug']);
  assert.deepEqual(toasts.value.map((x) => x.text), ['Desk plug is installed']);
});

test('a link that leads to an app of the list, or to the version installed, opens its page; one that leads nowhere says why', async () => {
  let answer;
  const from = async (a) => {
    answer = a;
    went = [];
    toasts.value = [];
    answers((_m, path) => (path === '/cards' ? [] : path === '/marketplace' ? market([]) : answer));
    const at = await draw(h(page.MarketplaceSection, {}));
    button(at, 'Add from link').click();
    await settle();
    at.all((n) => n.localName === 'input' && n.attributes.placeholder)[0].fire('input', { target: { value: 'github.com/octo-cat/desk-plug' } });
    await settle();
    at.all((n) => n.localName === 'form')[0].fire('submit');
    await settle();
    return at;
  };
  await from({ listed: true, item: app() });
  assert.deepEqual([went, toasts.value.map((x) => x.text)], [['/settings/marketplace/octo-cat/desk_plug'], ['Desk plug is in the marketplace’s list: install it from there.']]);
  await from({ listed: false, item: fromLink(), preview: preview({ installed: '1.1.0' }) });
  assert.deepEqual([went, toasts.value.map((x) => x.text)], [['/settings/marketplace/octo-cat/desk_plug'], ['You have the newest version.']]);
  for (const [status, code, says] of [
    [422, 'invalid', 'This is not an app’s address. It looks like https://github.com/name/app.'],
    [404, 'not_found', 'There is no app at this address, or its author has not released it yet.'],
    [503, 'service_unavailable', 'GitHub could not be reached, or was asked too often. Try again later.'],
    [409, 'withdrawn', 'The marketplace blocks this app or withdrew this version.'],
    [422, 'not_installable', 'This app cannot be installed here: it is not made for this machine or for this version of HomeSM.'],
    [422, 'item_refused', 'The app’s file is not right, so nothing was installed. Its author can correct it.'],
    [409, 'owner_changed', 'The app’s repository on GitHub has a new owner, so nothing was taken from it.'],
  ]) {
    const at = await from(refused(status, code));
    assert.equal(at.all((n) => n.is('field-error'))[0]?.textContent, says, code);
    assert.deepEqual(went, []);
  }
});

test('an app from a link is asked for a new version on its page, and only there', async () => {
  let at = await itemPage(fromLink());
  assert.match(at.textContent, /It is not in the marketplace’s list: HomeSM looks for a new version only when you ask\./);
  assert.ok(at.textContent.includes(UNLISTED));
  assert.equal(at.all((n) => n.is('market-label') && n.textContent === UNLISTED).length, 2, 'above its name, and Made by');
  assert.doesNotMatch(at.textContent, /did not come under the label/);
  let look = { listed: false, item: fromLink(), preview: preview({ version: '1.0.0', installed: '1.0.0' }) };
  answers((_m, path) => (path === '/cards' ? [] : path === '/marketplace' ? market([fromLink()]) : look));
  button(at, 'Check for a new version').click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'POST', path: '/marketplace/link', body: { address: REPOSITORY } });
  assert.deepEqual(toasts.value.map((x) => x.text), ['You have the newest version.']);
  // A newer one: the question, and the install from the link.
  look = { listed: false, item: fromLink(), preview: preview({ installed: '1.0.0' }) };
  button(at, 'Check for a new version').click();
  await settle();
  assert.match(at.textContent, /Install version 1\.1\.0\?/);
  button(at, 'Install 1.1.0').click();
  await settle();
  assert.equal(requests.at(-1).path, '/marketplace/link/install');
  // With a new owner nothing is asked for any more, and the page says why.
  at = await itemPage(fromLink({ installed: installed({ label: 'unlisted', author: undefined, new_owner: true }) }));
  assert.equal(button(at, 'Check for a new version'), undefined);
  assert.match(at.textContent, /The app’s repository on GitHub has a new owner, so your home takes no new version from it\. The version you have goes on running\./);
  // One of the list is updated from the list.
  at = await itemPage(app({ installed: installed({ update: '1.1.0' }) }));
  assert.equal(button(at, 'Check for a new version'), undefined);
  assert.ok(button(at, 'Update to 1.1.0'));
});

test('an app that is blocked, withdrawn or cannot be installed says why in one sentence', async () => {
  const reason = 'It sent what it read to a stranger.';
  const warning = async (item) => {
    const at = await itemPage(item);
    return { at, says: at.all((n) => n.is('notice')).map((n) => n.textContent) };
  };
  let r = await warning(app({ blocked: { reason }, installable: false, not_installable: 'blocked', offered: undefined }));
  assert.deepEqual(r.says, [`The marketplace blocks this item. It cannot be installed.The reason given: ${reason}`]);
  assert.equal(button(r.at, 'Install'), undefined);
  r = await warning(app({ blocked: { reason }, installable: false, not_installable: 'blocked', offered: undefined, installed: installed({ stopped: true }) }));
  assert.deepEqual(r.says, [`The marketplace blocks this app, so your home stopped it. Its devices and settings stay.The reason given: ${reason}`]);
  assert.match(r.at.textContent, /Stopped/);
  r = await warning(app({ installed: installed({ stopped: true, withdrawn: { reason }, update: '1.1.0' }) }));
  assert.deepEqual(r.says, [`The marketplace withdrew version 1.0.0, so your home stopped this app. Its devices and settings stay.The reason given: ${reason}Update to version 1.1.0.`]);
  assert.ok(button(r.at, 'Update to 1.1.0'));
  // A blocked recipe is data: nothing runs, so nothing was stopped.
  r = await warning(app({ kind: 'recipe', blocked: { reason }, installable: false, not_installable: 'blocked', installed: installed() }));
  assert.deepEqual(r.says, [`The marketplace blocks this item. Consider removing it.The reason given: ${reason}`]);
  for (const [why, says] of [
    ['machine', 'This app has no program for this machine.'],
    ['version', 'No version of this item works with this version of HomeSM.'],
    ['unlisted', 'The marketplace no longer lists this item. It stays installed until you remove it.'],
  ]) {
    const at = await itemPage(app({ installable: false, not_installable: why }));
    assert.ok(at.textContent.includes(says), `${why}: ${at.textContent}`);
    assert.equal(button(at, 'Install'), undefined);
  }
});

test('an app’s page links to its author, its repository and where a problem is reported, each once', async () => {
  const at = await itemPage(app());
  const outside = at.all((n) => n.localName === 'a' && /^https?:/.test(n.attributes.href ?? ''));
  // Its source is the repository itself: said once.
  assert.deepEqual(outside.map((a) => a.attributes.href), ['https://github.com/octo-cat', REPOSITORY, `${REPOSITORY}/issues`]);
  for (const a of outside) assert.equal(a.attributes.rel, 'noopener noreferrer');
});

test('the Modules page shows an app under its label, says why it is stopped and leads to its page', async () => {
  const { ModulesList } = await load('/src/pages/Modules.tsx');
  const mine = module_({ id: 'app_0123456789', name: 'Desk plug', state: 'stopped', enabled: false, app: { item: 'octo-cat.desk_plug', label: 'community', author: 'octo-cat', stopped: { reason: 'It sent what it read to a stranger.' } } });
  live.modules.value = [module_({ id: 'wled', name: 'WLED' }), mine];
  const at = await draw(h(ModulesList, {}));
  const row = at.all((n) => n.is('module-row'))[0];
  assert.ok(row.textContent.startsWith(`${COMMUNITY}Desk plugYour home stopped this app: the marketplace withdrew this version or blocks the app.`), row.textContent);
  assert.ok(off(row.all((n) => n.attributes.role === 'switch')[0]), 'it cannot be turned on');
  row.all((n) => n.is('module-row-main'))[0].click();
  await settle();
  assert.match(row.textContent, /The reason given: It sent what it read to a stranger\./);
  assert.equal(row.all((n) => n.localName === 'a' && n.textContent === 'Open in the marketplace')[0].attributes.href, '/settings/marketplace/octo-cat/desk_plug');
  // The Home screen says so, and leads to the page with the reason.
  const { Alerts } = await load('/src/home/Alerts.tsx');
  const strip = await draw(h(Alerts, {}));
  assert.match(strip.textContent, /App “Desk plug” stopped/);
  assert.equal(strip.all((n) => n.localName === 'a')[0].attributes.href, '/settings/marketplace/octo-cat/desk_plug');
  // One that runs is turned off at its switch, as every module is.
  live.modules.value = [{ ...mine, state: 'running', enabled: true, app: { item: 'octo-cat.desk_plug', label: 'unlisted', from: 'octo-cat/desk-plug' } }];
  await settle();
  const running = at.all((n) => n.is('module-row'))[0];
  assert.ok(running.textContent.startsWith(UNLISTED), running.textContent);
  assert.ok(!off(running.all((n) => n.attributes.role === 'switch')[0]));
  assert.ok(!strip.textContent.includes('stopped'), strip.textContent);
});

test('"Add a device" shows an app’s label before its brand and never turns it on', async () => {
  const connect = await load('/src/pages/add/connect.ts');
  const { AddHowPage } = await load('/src/pages/add/AddDevice.tsx');
  const mine = module_({ id: 'app_0123456789', name: 'Desk plug', connects: ['lan'], brands: ['Desk Co'], enabled: false, state: 'stopped', setup_flows: [{ id: 'add', title: 'Add a plug', purpose: 'add' }], app: { item: 'octo-cat.desk_plug', label: 'community', author: 'octo-cat' } });
  live.modules.value = [mine];
  assert.deepEqual(connect.toTurnOn('lan'), []);
  const at = await draw(h(AddHowPage, { params: { how: 'lan' } }));
  const brand = at.all((n) => n.localName === 'button' && n.textContent.includes('Desk Co'))[0];
  assert.ok(brand.textContent.startsWith(`${COMMUNITY}Desk Co`), brand.textContent);
  brand.click();
  await settle();
  assert.deepEqual(toasts.value.map((x) => x.text), ['This app is off. Turn it on under Modules.']);
  assert.deepEqual(requests.filter((r) => r.method === 'PATCH'), []);
  const { moduleName } = await load('/src/text/names.ts');
  assert.equal(moduleName(mine), 'App “Desk plug”');
});

test('Share is one check and one button: the address the core answered, once each marked part was looked at', async () => {
  const { ShareDialog } = await load('/src/pages/settings/Share.tsx');
  const text = 'format: 1\nid: ann.plug\nmodel: 10.0.0.7\n';
  const address = 'https://github.com/homesm/homesm-marketplace/issues/new?template=share.yml&title=Plug&file=ann.plug.device.yaml';
  const answer = (x) => ({ item: { name: 'Plug' }, file: { name: 'ann.plug.device.yaml', text, sha256: SHA, bytes: text.length }, refused: [], marked: [], more: false, open: { address: `${address}&text=x`, carries_text: true }, ...x });
  const share = async (a) => {
    requests.length = 0;
    answers(() => a);
    return draw(h(ShareDialog, { kind: 'device_description', id: 'ann.plug', onClose() {} }));
  };
  const github = (at) => at.all((n) => n.localName === 'a').map((n) => n.attributes.href);
  let at = await share(answer());
  // One request, which names nothing of the person's.
  assert.deepEqual(requests, [{ method: 'POST', path: '/marketplace/share', body: { kind: 'device_description', id: 'ann.plug' } }]);
  assert.deepEqual(github(at), [`${address}&text=x`]);
  assert.equal(at.all((n) => n.localName === 'input').length, 0, 'nothing to fill in');
  assert.match(at.textContent, /On GitHub, sign in \(an account is free\), tick one box and send the form\. A robot checks it there and publishes it by itself\./);
  assert.doesNotMatch(at.textContent, /too long/);
  // A marked part is looked at first.
  at = await share(answer({ marked: [{ code: 'private_address', line: 3, column: 8, length: 8, at: '/model' }] }));
  assert.deepEqual(github(at), []);
  assert.ok(off(button(at, 'Open GitHub')) && off(button(at, 'Copy the file’s text')));
  at.all((n) => n.localName === 'input')[0].fire('change', { target: { checked: true } });
  await settle();
  assert.deepEqual(github(at), [`${address}&text=x`]);
  // A text that did not fit is pasted by the person.
  at = await share(answer({ open: { address, carries_text: false } }));
  assert.deepEqual(github(at), [address]);
  assert.match(at.textContent, /Copy its text first, then paste it into the form on GitHub\./);
  // Refused: why, and no way to GitHub.
  at = await share(answer({ refused: [{ code: 'topic_wildcard', line: 1, column: 1, length: 6 }], open: undefined }));
  assert.deepEqual(github(at), []);
  assert.equal(button(at, 'Open GitHub'), undefined);
  assert.match(at.textContent, /The marketplace would refuse it for 1 reason/);
});
