// A program of the administrator's own (Module.developer) in the app
// (docs/development/ui.md, "A program of the administrator's own"): no page
// but its own switch turns it on, its label stands wherever it or its words
// stand, HomeSM's own sentences name it by HomeSM's words and its id, the
// mark appears on the pages outside the shell, also for a person who signs
// in there.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, module_, requests, settle } from './harness.mjs';

const LABEL = 'Your own program, checked by nobody';
let live, system, connect, search;

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  connect = await load('/src/pages/add/connect.ts');
  search = await load('/src/pages/add/search.ts');
});
after(done);

/** An administrator of a household is signed in. */
function signedIn(developerMode = true) {
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'], ...(developerMode ? { developer_mode: true } : {}) });
}

/** The person's program: it took the name of one of HomeSM's own, and a maker's as the name people look for. */
const nimbus = (m) => module_({ id: 'nimbus', name: 'Zigbee', developer: true, brands: ['Shelly'], ...m });
const off = { enabled: false, state: 'stopped' };

beforeEach(() => {
  requests.length = 0;
  live.devices.value = [];
  signedIn();
  // The core turns a module on and off as asked, and a search finds nothing.
  answers((method, path, body) => {
    const id = path.split('/')[2];
    const m = (live.modules.peek() ?? []).find((x) => x.id === id);
    if (method === 'GET' && path === '/modules') return live.modules.peek() ?? [];
    if (method === 'PATCH') return { ...m, enabled: body.enabled, state: body.enabled ? 'running' : 'stopped' };
    if (path.endsWith('/setup')) return { flow_id: `f_${id}`, step: { kind: 'choice', title: 'Found', choices: [{ id: 'address', title: 'Enter an address' }] } };
    return {};
  });
});

const named = (id) => requests.filter((r) => r.path.split('/')[2] === id);

test('the search of the home network leaves a program that is off alone', async () => {
  const flow = [{ id: 'add', title: 'Add a jar', purpose: 'add' }];
  live.modules.value = [nimbus({ ...off, connects: ['lan'], setup_flows: flow }), module_({ id: 'wled', name: 'WLED', ...off, connects: ['lan'], brands: ['WLED'], setup_flows: flow })];
  const found = await search.searchLan(true);
  // HomeSM's own module was turned on, asked, and turned off again when it found nothing.
  assert.deepEqual(
    named('wled').map((r) => [r.method, r.path, r.body?.enabled]),
    [
      ['PATCH', '/modules/wled', true],
      ['POST', '/modules/wled/setup', undefined],
      ['PATCH', '/modules/wled', false],
    ],
  );
  assert.deepEqual(found.map((r) => r.m.id), ['wled']);
  // The person's program: no request turned it on, none asked it to search.
  assert.deepEqual(named('nimbus'), []);
  assert.equal(live.modules.value.find((m) => m.id === 'nimbus').enabled, false);
});

test('the page of the home network, opened, asks nothing of a program that is off', async () => {
  const flow = [{ id: 'add', title: 'Add a jar', purpose: 'add' }];
  live.modules.value = [nimbus({ ...off, connects: ['lan'], setup_flows: flow })];
  const { AddHowPage } = await load('/src/pages/add/AddDevice.tsx');
  const page = await draw(h(AddHowPage, { params: { how: 'lan' } }));
  await settle(300);
  assert.deepEqual(
    requests.filter((r) => r.method !== 'GET'),
    [],
    'opening the page sent a request that changes something',
  );
  // Its name people look for stands under its label, and pressing it turns nothing on.
  const row = page.all((n) => n.is('row-link')).find((n) => n.textContent.includes('Shelly'));
  assert.ok(row, page.textContent);
  assert.ok(row.textContent.startsWith(LABEL), row.textContent);
  row.click();
  await settle();
  assert.deepEqual(requests.filter((r) => r.method !== 'GET'), []);
});

test('no way of connecting turns a program that is off on', async () => {
  for (const how of ['home', 'zigbee', 'service', 'bluetooth', 'infrared', 'matter', 'lan']) {
    const mine = nimbus({ ...off, connects: [how] });
    const ours = module_({ id: 'commands', name: 'Commands', ...off, connects: [how] });
    assert.equal(connect.mayTurnOn(mine), false);
    assert.deepEqual(connect.toTurnOn(how, [mine]), [], how);
    assert.deepEqual(connect.toTurnOn(how, [mine, ours]).map((m) => m.id), ['commands'], how);
    // Asked by name, as a brand's row or "Use it" would: still nothing.
    live.modules.value = [mine, ours];
    requests.length = 0;
    assert.deepEqual(await connect.turnOn([mine]), []);
    assert.deepEqual(requests, [], how);
  }
  // Setting up the first network of a kind turns on HomeSM's own module, not the person's program.
  assert.equal(connect.firstNetwork('zigbee', [nimbus({ ...off, connects: ['zigbee'] })]), undefined);
  const first = connect.firstNetwork('zigbee', [nimbus({ ...off, connects: ['zigbee'] }), module_({ id: 'zigbee', name: 'Zigbee', ...off, connects: ['zigbee'] })]);
  assert.deepEqual(first.off.map((m) => m.id), ['zigbee']);
});

test('a way opened by an administrator sends nothing for a program that is off, and says where its switch is', async () => {
  live.modules.value = [nimbus({ ...off, connects: ['home', 'zigbee'] })];
  const { AddHowPage } = await load('/src/pages/add/AddDevice.tsx');
  for (const how of ['zigbee', 'home']) {
    requests.length = 0;
    const page = await draw(h(AddHowPage, { params: { how } }));
    await settle(300);
    assert.deepEqual(requests.filter((r) => r.method !== 'GET'), [], how);
    const notice = page.all((n) => n.is('notice'))[0];
    assert.ok(notice, `${how}: ${page.textContent}`);
    assert.ok(notice.textContent.startsWith(LABEL), notice.textContent);
    assert.match(notice.textContent, /is turned off\. It is turned on only at its own switch under Modules\./);
    assert.equal(notice.all((n) => n.localName === 'a')[0].attributes.href, '/modules');
  }
});

test('a program that says it connects Zigbee is drawn under its label, with its own title and not HomeSM’s sentence', async () => {
  const flows = [{ id: 'net', title: 'Hand me your network', purpose: 'network' }];
  live.modules.value = [nimbus({ connects: ['zigbee'], setup_flows: flows })];
  const { AddHowPage } = await load('/src/pages/add/AddDevice.tsx');
  const page = await draw(h(AddHowPage, { params: { how: 'zigbee' } }));
  const cards = page.all((n) => n.is('flow-card'));
  assert.equal(cards.length, 1, page.textContent);
  assert.ok(cards[0].textContent.startsWith(`${LABEL}Hand me your network`), cards[0].textContent);
  // HomeSM's own button and sentence for its own Zigbee module are not lent to it.
  assert.ok(!page.textContent.includes('Start the Zigbee network'), page.textContent);
  assert.equal(page.all((n) => n.localName === 'button' && n.is('btn-primary')).length, 0);

  // Beside HomeSM's own module, each keeps its own: the button, and the labelled card.
  live.modules.value = [nimbus({ connects: ['zigbee'], setup_flows: flows }), module_({ id: 'zigbee', name: 'Zigbee', connects: ['zigbee'], setup_flows: [{ id: 'form', title: 'Set up', purpose: 'network' }] })];
  const both = await draw(h(AddHowPage, { params: { how: 'zigbee' } }));
  assert.equal(both.all((n) => n.is('flow-card')).length, 1);
  assert.ok(both.all((n) => n.is('flow-card'))[0].textContent.startsWith(LABEL));

  // Its networks, once it reports them, are listed under its label too.
  const net = (id, title) => ({ id, title, type: 'zigbee', state: 'running', pairing: true });
  live.modules.value = [nimbus({ connects: ['zigbee'], setup_flows: flows, networks: [net('a', 'First'), net('b', 'Second')] })];
  const which = await draw(h(AddHowPage, { params: { how: 'zigbee' } }));
  const rows = which.all((n) => n.is('row-link'));
  assert.equal(rows.length, 2, which.textContent);
  for (const r of rows) assert.ok(r.textContent.startsWith(LABEL), r.textContent);
});

test('what a program found on the network stands apart under its label, not among a maker’s devices', async () => {
  const flow = [{ id: 'add', title: 'Add', purpose: 'add' }];
  live.modules.value = [nimbus({ connects: ['lan'], setup_flows: flow }), module_({ id: 'shelly', name: 'Shelly', connects: ['lan'], brands: ['Shelly'], setup_flows: flow })];
  answers((method, path) => {
    const id = path.split('/')[2];
    if (method === 'GET') return live.modules.peek();
    // Both entries carry the heading HomeSM's module gives its own: the program's still stands apart.
    return { flow_id: `f_${id}`, step: { kind: 'choice', title: 'Found', choices: [{ id: 'address', title: 'Enter an address' }, { id: `plug_of_${id}`, title: `Plug found by ${id}`, group: 'Shelly' }] } };
  });
  const { AddHowPage } = await load('/src/pages/add/AddDevice.tsx');
  const page = await draw(h(AddHowPage, { params: { how: 'lan' } }));
  await settle(300);
  const groups = page.all((n) => n.localName === 'section' && n.is('stack-sm'));
  assert.equal(groups.length, 2, page.textContent);
  const mine = groups.find((g) => g.textContent.includes('Plug found by nimbus'));
  const theirs = groups.find((g) => g.textContent.includes('Plug found by shelly'));
  assert.ok(mine && theirs && mine !== theirs, page.textContent);
  assert.ok(mine.textContent.startsWith(`${LABEL}Shelly`), mine.textContent);
  assert.ok(!theirs.textContent.includes(LABEL), theirs.textContent);
  assert.ok(theirs.textContent.startsWith('Shelly'), theirs.textContent);
  // One heading, then by module: the same order every time.
  assert.deepEqual(groups, [mine, theirs]);
});

test('a program that is waited for is said on the page of the home network, beside a module that runs', async () => {
  const flow = [{ id: 'add', title: 'Add', purpose: 'add' }];
  const waiting = { state: 'waiting', waiting: { reason: 'no_socket', path: '/run/nimbus.sock', again_s: 30 }, detail: 'your program is not running: no socket at /run/nimbus.sock; looking again in 30 s' };
  live.modules.value = [nimbus({ connects: ['lan'], setup_flows: flow, ...waiting }), module_({ id: 'wled', name: 'WLED', connects: ['lan'], brands: ['WLED'], setup_flows: flow })];
  const { AddHowPage } = await load('/src/pages/add/AddDevice.tsx');
  const page = await draw(h(AddHowPage, { params: { how: 'lan' } }));
  await settle(300);
  const notice = page.all((n) => n.is('notice'))[0];
  assert.ok(notice, page.textContent);
  assert.ok(notice.textContent.startsWith(LABEL), notice.textContent);
  assert.match(notice.textContent, /Your program is not running: there is no socket at \/run\/nimbus\.sock\./);
  assert.ok(!notice.textContent.includes('looking again'), 'HomeSM’s words, not the core’s English detail');
  // Its brand opens nothing: the row says why and cannot be pressed.
  const row = page.all((n) => n.localName === 'button' && n.is('row-link') && n.textContent.includes('Shelly'))[0];
  assert.ok(row && row.getAttribute('disabled') !== null, page.textContent);
  assert.match(row.textContent, /Waiting for your program/);
  assert.deepEqual(named('nimbus').filter((r) => r.method !== 'GET'), [], 'nothing asked the program');
});

test('HomeSM’s own sentences name a program by HomeSM’s words and its id', async () => {
  const names = await load('/src/text/names.ts');
  const mine = nimbus({ state: 'failing' });
  assert.equal(names.moduleName(mine), 'Your own program (nimbus)');
  assert.equal(names.moduleName(module_({ id: 'zigbee', name: 'Zigbee' })), 'Zigbee');
  // The Home screen's alert for a module that stopped.
  live.modules.value = [mine];
  const { Alerts } = await load('/src/home/Alerts.tsx');
  const strip = await draw(h(Alerts, {}));
  assert.match(strip.textContent, /Your own program \(nimbus\) stopped/);
  assert.ok(!strip.textContent.includes('Zigbee'), strip.textContent);
  // The activity log's "by …".
  const { causeText } = await load('/src/pages/causes.ts');
  assert.equal(causeText({ by: 'module', id: 'nimbus' }).text, 'by Your own program (nimbus)');
});

test('a set-up conversation of a program carries its label above every word of it', async () => {
  live.modules.value = [nimbus({ setup_flows: [{ id: 'add', title: 'Add a jar', purpose: 'add' }] })];
  answers(() => ({ flow_id: 'f1', step: { kind: 'form', title: 'Your Wi-Fi password', form: { type: 'object', properties: { password: { type: 'string', title: 'Password', format: 'password' } } } } }));
  const { SetupFlow } = await load('/src/pages/SetupFlow.tsx');
  const dialog = await draw(h(SetupFlow, { module: 'nimbus', flow: 'add', title: 'Add a jar', onClose() {} }));
  assert.ok(dialog.textContent.startsWith(`${LABEL}Your Wi-Fi password`), dialog.textContent);
  // A conversation of one of HomeSM's own modules has no such label.
  live.modules.value = [module_({ id: 'wled', name: 'WLED' })];
  const ours = await draw(h(SetupFlow, { module: 'wled', flow: 'add', title: 'Add', onClose() {} }));
  assert.ok(!ours.textContent.includes(LABEL), ours.textContent);
});

/** What the core answers of itself: to a stranger nothing of a program, to a person who is signed in that one is attached. */
const SYSTEM = { name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'] };
const AMY = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };

test('the mark appears for a person who signs in on the page that asks about an AI assistant', async () => {
  // The page was read by a stranger: the core did not say that a program is attached.
  system.session.value = null;
  system.setSystem(SYSTEM);
  let inside = false;
  answers((method, path) => {
    if (path === '/session/sign-in' && method === 'POST') return (inside = true), AMY;
    if (path === '/system') return inside ? { ...SYSTEM, developer_mode: true } : SYSTEM;
    return {};
  });
  const { AssistantConsent } = await load('/src/pages/AssistantConsent.tsx');
  const page = await draw(h(AssistantConsent, {}));
  assert.ok(!page.textContent.includes('Developer mode'), page.textContent);
  // The person signs in there. Nothing but this page reads System again.
  const form = page.all((n) => n.localName === 'form')[0];
  form.fire('submit');
  await settle(300);
  assert.ok(requests.some((r) => r.method === 'GET' && r.path === '/system'), JSON.stringify(requests));
  assert.match(page.textContent, /Developer mode: a program of your own is set up as a module\./);
});

test('the page right after the first run carries the mark', async () => {
  system.session.value = AMY;
  system.setSystem({ ...SYSTEM, developer_mode: true });
  const { WhatNext } = await load('/src/shell/WhatNext.tsx');
  const next = await draw(h(WhatNext, { onDone() {} }));
  const mark = next.all((n) => n.is('banner-developer'))[0];
  assert.equal(mark?.textContent, 'Developer mode: a program of your own is set up as a module.');
  // It leads nowhere from there: the page is not the shell's.
  assert.deepEqual(mark.all((n) => n.localName === 'a'), []);
  system.setSystem(SYSTEM);
  await settle();
  assert.deepEqual(next.all((n) => n.is('banner-developer')), []);
});

test('a program that is away is waited for: its row says so, and the Home screen raises no alert', async () => {
  live.modules.value = [nimbus({ state: 'waiting', waiting: { reason: 'no_socket', path: '/run/developer/nimbus.sock', again_s: 60 }, detail: 'your program is not running: no socket at /run/developer/nimbus.sock; looking again in 60 s' })];
  const { ModulesList } = await load('/src/pages/Modules.tsx');
  const page = await draw(h(ModulesList, {}));
  assert.match(page.textContent, /Waiting for your program/);
  assert.ok(page.textContent.includes(`${LABEL}Zigbee`), page.textContent);
  // Why, in the app's words from `waiting`, never the core's English `detail`.
  assert.ok(page.textContent.includes('Your program is not running: there is no socket at /run/developer/nimbus.sock. HomeSM looks again every minute.'), page.textContent);
  assert.ok(!page.textContent.includes('looking again'), page.textContent);
  live.modules.value = [nimbus({ state: 'waiting', waiting: { reason: 'no_answer', path: '/run/developer/nimbus.sock', again_s: 5 }, detail: 'your program is not running: nothing answers at /run/developer/nimbus.sock; looking again in 5 s' })];
  const refused = await draw(h(ModulesList, {}));
  assert.ok(refused.textContent.includes('Your program is not running: nothing answers at /run/developer/nimbus.sock. HomeSM looks again in 5 s.'), refused.textContent);
  live.modules.value = [nimbus({ state: 'waiting', waiting: { reason: 'closed', again_s: 30 }, detail: 'your program closed the connection; looking again in 30 s' })];
  const closed = await draw(h(ModulesList, {}));
  assert.ok(closed.textContent.includes('Your program closed the connection. HomeSM looks again in 30 s.'), closed.textContent);
  const { Alerts } = await load('/src/home/Alerts.tsx');
  const toModules = (page) => page.all((n) => n.localName === 'a' && n.attributes.href === '/modules');
  const strip = await draw(h(Alerts, {}));
  assert.deepEqual(toModules(strip), [], strip.textContent);
  // The same program left stopped after its failures is an alert, which leads to the modules.
  live.modules.value = [nimbus({ state: 'stopped_after_failures', detail: 'the program says it is the module zigbee' })];
  const stopped = await draw(h(Alerts, {}));
  assert.equal(toModules(stopped).length, 1, stopped.textContent);
});

test('a state pill is never wrapped: the one of a program that is away has its place under the name below 600 px', async () => {
  const { ModulesList } = await load('/src/pages/Modules.tsx');
  const pills = (page) => page.all((n) => n.is('pill') && !n.is('module-own'));
  const under = (page) => page.all((n) => n.is('row-text')).flatMap((n) => n.all((x) => x.is('module-state-under')));
  live.modules.value = [nimbus({ state: 'waiting', waiting: { reason: 'closed', again_s: 5 } })];
  const away = await draw(h(ModulesList, {}));
  // In the text column, right after the name; beside the name, the same pill, marked to give way.
  const text = away.all((n) => n.is('row-text'))[0];
  const kids = text.childNodes.filter((n) => n.nodeType === 1);
  const at = kids.findIndex((n) => n.is('row-title'));
  assert.ok(kids[at + 1]?.is('module-state-under'), text.textContent);
  assert.equal(under(away).length, 1);
  assert.ok(away.all((n) => n.is('module-state') && n.is('has-under')).length === 1);
  assert.deepEqual(pills(away).map((n) => n.textContent), ['Waiting for your program', 'Waiting for your program']);
  // Every other state keeps its one place beside the name.
  live.modules.value = [nimbus({ state: 'stopped_after_failures' }), module_({ id: 'wled', name: 'WLED', state: 'running' })];
  const others = await draw(h(ModulesList, {}));
  assert.equal(under(others).length, 0);
  assert.equal(others.all((n) => n.is('has-under')).length, 0);
  // The style: no pill of a row wraps, and below 600 px the copy under the name stands in for the one beside it.
  const { readFileSync } = await import('node:fs');
  const css = readFileSync(new URL('../src/styles/pages.css', import.meta.url), 'utf8');
  assert.ok(!/\.module-row-main \.pill \{[^}]*white-space: normal/.test(css), 'a pill of a module row never wraps');
  const narrow = css.slice(css.indexOf('@media (max-width: 600px) {\n  .module-row-mem'));
  const block = narrow.slice(0, narrow.indexOf('\n}\n'));
  assert.match(block, /\.module-state\.has-under \{ display: none; \}/);
  assert.match(block, /\.module-state-under \{ display: flex;/);
  assert.match(css, /\.module-state-under \{ display: none; \}/);
});

test('"Add a device" says a program that is away is waited for, with no alert', async () => {
  const flow = [{ id: 'add', title: 'Add a jar', purpose: 'add' }];
  live.modules.value = [nimbus({ state: 'waiting', connects: ['bluetooth'], setup_flows: flow, waiting: { reason: 'no_socket', path: '/run/developer/nimbus.sock', again_s: 30 }, detail: 'your program is not running: no socket at /run/developer/nimbus.sock; looking again in 30 s' })];
  const { AddHowPage } = await load('/src/pages/add/AddDevice.tsx');
  const page = await draw(h(AddHowPage, { params: { how: 'bluetooth' } }));
  await settle(100);
  assert.ok(page.textContent.includes(`${LABEL}Waiting for your program`), page.textContent);
  assert.ok(page.textContent.includes('Your program is not running: there is no socket at /run/developer/nimbus.sock. HomeSM looks again in 30 s.'), page.textContent);
  assert.deepEqual(page.all((n) => n.attributes?.role === 'alert'), [], page.textContent);
  assert.ok(!page.textContent.includes('not working'), page.textContent);
});

test('the guide quotes the app’s words for a program of one’s own as a module, and links to how it is attached', async () => {
  const { readFileSync } = await import('node:fs');
  const guide = readFileSync(new URL('../../docs/adding-your-own.md', import.meta.url), 'utf8');
  const at = guide.indexOf('\n## A program of your own as a module\n');
  assert.ok(at >= 0, 'the guide has the section');
  const section = guide.slice(at, guide.indexOf('\n## ', at + 1)).replace(/\s+/g, ' ');
  const { t } = await load('/src/text/t.ts');
  // The mark without its full stop, the row's label and the waiting row, as the app says them.
  for (const words of [t('banner.developer_mode').replace(/\.$/, ''), t('modules.developer_label'), t('modules.state.waiting')]) {
    assert.ok(section.includes(`"${words}"`), `the guide says "${words}"`);
  }
  assert.ok(section.includes('`developer-modules`'), 'the guide names the file developer-modules');
  assert.ok(section.includes('(running.md#a-program-of-your-own-as-a-module)'), 'the guide links to running.md’s section');
});
