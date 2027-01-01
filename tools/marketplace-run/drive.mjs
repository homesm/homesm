// Drives the two homes of tools/marketplace-run through their API, as an administrator's browser
// would, and the people on GitHub through the stand-in; ends with code 1 at the first thing that
// is not as it must be.
//   node drive.mjs <author's home> <user's home> <stand-in> <the plugs' address> all|installed
import assert from 'node:assert/strict';

const [authors, users, stand, plugs, how] = process.argv.slice(2);
const PASSWORD = 'marketplace-run test only';
const APP = 'octo-cat.desk_plug';
const REPOSITORY = 'octo-cat/desk-plug';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const began = Date.now();
const ok = (what) => console.log(`${String(Math.round((Date.now() - began) / 1000)).padStart(3)} s  ok: ${what}`);

async function until(what, found, seconds = 60) {
  let last;
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(200)) {
    try {
      last = await found();
      if (last) return last;
    } catch (e) {
      last = String(e);
    }
  }
  assert.fail(`not within ${seconds} s: ${what} (${JSON.stringify(last)?.slice(0, 1500)})`);
}

/** What someone does on GitHub, or a plug's state. */
async function act(name, rest = {}) {
  const r = await fetch(stand, { method: 'POST', body: JSON.stringify({ act: name, ...rest }) });
  const text = await r.text();
  assert.equal(r.status, 200, `${name}: ${text}`);
  return JSON.parse(text);
}
const PUBLISHED = { build: 'success', publish: 'success' };

class Home {
  cookie = '';
  constructor(base) {
    this.base = `${base}/api/v1`;
  }
  /** A body is JSON; a text is a card's page. */
  async call(method, path, body) {
    const page = typeof body === 'string';
    const headers = { 'X-Requested-With': 'homesm', ...(this.cookie && { Cookie: this.cookie }), ...(body !== undefined && { 'Content-Type': page ? 'text/html' : 'application/json' }) };
    const r = await fetch(this.base + path, { method, headers, body: page || body === undefined ? body : JSON.stringify(body) });
    const set = r.headers.get('set-cookie');
    if (set) this.cookie = set.split(';')[0];
    const text = await r.text();
    let doc = text;
    try {
      doc = text ? JSON.parse(text) : null;
    } catch {}
    return { status: r.status, doc };
  }
  async ok(method, path, body) {
    const { status, doc } = await this.call(method, path, body);
    assert.ok(status >= 200 && status < 300, `${method} ${path}: ${status} ${JSON.stringify(doc)}`);
    return doc;
  }
  async refused(method, path, body) {
    const { status, doc } = await this.call(method, path, body);
    return [status, doc?.error?.code ?? doc?.code, JSON.stringify(doc)];
  }
  async open(name) {
    await until('the home answers', async () => (await fetch(`${this.base}/system/health`)).status < 500);
    await this.ok('POST', '/system/setup', { home_name: name, time_zone: 'Europe/London', person: { name: 'Amy', user: 'amy', password: PASSWORD } });
  }
  /** The marketplace, read again: at most once a minute by a person, so the run waits that minute out. */
  async list() {
    await until('the list may be read again', async () => (await this.call('POST', '/marketplace/refresh')).status < 300, 90);
    const m = await this.ok('GET', '/marketplace');
    assert.equal(m.state, 'ready', JSON.stringify(m));
    assert.equal(m.failure, undefined, JSON.stringify(m.failure));
    return m;
  }
  async module(id, on = true) {
    if (on) await this.ok('PATCH', `/modules/${id}`, { enabled: true });
    return until(`${id} runs`, async () => {
      const m = await this.ok('GET', `/modules/${id}`);
      return m.state === 'running' && m;
    });
  }
  /** A set-up conversation with its inputs in turn; the last step. */
  async converse(module, flow, inputs) {
    let { flow_id: id, step } = await this.ok('POST', `/modules/${module}/setup`, { flow });
    for (const input of inputs) {
      ({ step } = await this.ok('POST', `/setup/${id}/step`, { input: typeof input === 'function' ? input(step) : input }));
      while (step.kind === 'progress') {
        await sleep(200);
        ({ step } = await this.ok('POST', `/setup/${id}/step`, { input: {} }));
      }
    }
    return step;
  }
  async device(module) {
    return until(`a device of ${module}`, async () => (await this.ok('GET', '/devices')).find((d) => d.module === module));
  }
  async part(device) {
    return (await this.ok('GET', `/devices/${device}`)).parts[0].id;
  }
  async turn(device, on) {
    await this.ok('POST', `/devices/${device}/command`, { part: await this.part(device), capability: 'onoff', command: on ? 'turn_on' : 'turn_off' });
  }
  is(device, on, seconds) {
    return until(`${device} is ${on ? 'on' : 'off'}`, async () => (await this.ok('GET', `/devices/${device}/values`)).some((v) => v.value === 'on' && v.data === on), seconds);
  }
  /** Looks at an item as the install question does, then installs what was shown. */
  async install(id, version, how = 'install') {
    const look = await this.ok('POST', `/marketplace/items/${id}/preview`, { version });
    return { look, item: await this.ok('POST', `/marketplace/items/${id}/${how}`, { version, sha256: look.sha256 }) };
  }
}
const item = (m, id) => m.items.find((i) => i.id === id);

const DESCRIPTION = `# A plug that answers over HTTP at the address the person enters.
format: 1
id: acme.shelf_plug
maker: Acme
model: Shelf Plug
title: Acme Shelf Plug
protocol: http
kind: plug
settings:
  host: {type: string, format: hostname, title: Address of the plug}
connection:
  http: {base: "http://{host}"}
polls:
  - id: state
    every: PT5S
    http: {method: GET, path: /relay/0}
parts:
  - id: main
    capabilities:
      - capability: onoff
        values:
          "on": {http: {poll: state, pointer: /ison}}
        commands:
          turn_on: {http: {method: GET, path: "/relay/0?turn=on"}}
          turn_off: {http: {method: GET, path: "/relay/0?turn=off"}}
`;
const RECIPE = {
  format: 1,
  type: 'recipe',
  id: 'one_follows_another',
  name: 'One follows another',
  description: 'Turns one device on when another one turns on.',
  blanks: [
    { id: 'first', title: 'What is watched', type: 'value', capability: 'onoff' },
    { id: 'second', title: 'What is turned on', type: 'part', capability: 'onoff' },
  ],
  rule: {
    format: 1,
    type: 'rule',
    id: 'one_follows_another',
    name: 'One follows another',
    enabled: true,
    when: [{ id: 'turned', kind: 'value_changes', value: { blank: 'first' }, to: { bool: true } }],
    then: [{ id: 'on', do: 'command', target: { blank: 'second' }, capability: 'onoff', command: 'turn_on' }],
  },
};

const CARD = (summary) => `<!doctype html>
<script type="application/json" id="card">
{
  "format": 1,
  "interface": 1,
  "id": "big_switch",
  "name": "Big switch",
  "summary": "${summary}",
  "sizes": ["small", "wide"],
  "devices": [{ "id": "device", "name": "What it switches", "capability": "onoff" }],
  "controls": true
}
</script>
<button id="b"></button>
<script>
  const b = document.getElementById('b');
  homesm.show((state) => (b.textContent = state.devices.device?.name ?? 'Nothing yet'));
</script>
`;

/** A page with the card above on it: what it switches is chosen in each home. */
const PAGE = (summary) => `${JSON.stringify(
  {
    format: 1,
    type: 'page',
    id: 'shelf',
    name: 'Shelf',
    summary,
    icon: 'plug',
    blanks: [{ id: 'plug', type: 'device', name: 'The plug of the shelf', kind: 'plug' }],
    cards: [
      { type: 'device', size: 'wide', device: { blank: 'plug' } },
      { type: 'marketplace', options: { item: 'ann-example.big_switch', devices: { device: [{ blank: 'plug' }] } } },
    ],
  },
  null,
  2,
)}\n`;

const author = new Home(authors);
const user = new Home(users);

// ------------------------------------------------------------------ people share
await until('the stand-in answers', () => act('plugs'), 120);
await Promise.all([author.open("Ann's home"), user.open('Another home')]);
assert.deepEqual(await act('first'), PUBLISHED);
ok('two homes, and a marketplace with its first publishing');

await author.module('described');
await author.converse('described', 'describe', [{ choice: 'new' }, { document: DESCRIPTION }, { choice: 'save' }]);
await author.ok('POST', '/automation/recipes', RECIPE);
await author.ok('POST', '/cards', CARD('One switch as a large button.'));
for (const [kind, what] of [['device_description', { id: 'acme.shelf_plug' }], ['recipe', { id: 'one_follows_another' }], ['card', { id: 'my_home.big_switch' }], ['page', { document: PAGE('The shelf at a glance.') }]]) {
  const share = await author.ok('POST', '/marketplace/share', { kind, ...what });
  assert.deepEqual([share.refused, share.open.carries_text], [[], true], JSON.stringify(share.refused));
  const done = await act('share', { who: 'ann', address: share.open.address });
  assert.equal(done.template, 'share.yml');
  assert.match(done.answer ?? '', /\*\*Shared\.\*\*/, done.log);
  assert.deepEqual([done.state, done.published], ['closed', PUBLISHED]);
  ok(`Share of a ${kind} opens the filled-in form; sent, it is checked and published by itself`);
}

await act('repository', { name: REPOSITORY, who: 'octo' });
await act('release', { name: REPOSITORY });
const linked = await act('link', { who: 'octo', repository: `https://github.com/${REPOSITORY}` });
assert.match(linked.answer ?? '', /\*\*Added\.\*\*/, linked.log);
assert.deepEqual(linked.published, PUBLISHED);
ok("an app is added by its repository's link, once");

// ------------------------------------------------------------------ another home installs them
let m = await user.list();
assert.equal(m.official_source, true);
const want = { 'ann-example.acme_shelf_plug': 'community', 'ann-example.one_follows_another': 'community', 'ann-example.big_switch': 'community', 'ann-example.shelf': 'community', [APP]: 'community' };
for (const [id, label] of Object.entries(want)) assert.deepEqual([item(m, id)?.label, item(m, id)?.installable], [label, true], `${id}: ${JSON.stringify(item(m, id))}`);
ok(`the other home reads the list: ${m.items.length} items, the five of them with their labels`);

const plug = await user.install('ann-example.acme_shelf_plug', '1.0.0');
await user.module('described', false);
await user.install('ann-example.one_follows_another', '1.0.0');
ok('the device description and the recipe are installed');

const { look } = await user.install('ann-example.big_switch', '1.0.0');
assert.deepEqual([look.card.controls, look.card.devices.map((d) => d.capability)], [true, ['onoff']], JSON.stringify(look.card));
const made = async () => (await user.ok('GET', '/cards')).find((c) => c.item === 'ann-example.big_switch');
const page = async () => (await user.ok('GET', `/cards/ann-example.big_switch/${(await made()).address}`));
assert.ok((await page()).includes('One switch as a large button.'));
ok('the card is installed, and says first what it is given and that it switches it; the home serves its page');

const shown = (await user.install('ann-example.shelf', '1.0.0')).look.page;
assert.deepEqual([shown.blanks.map((b) => b.name), shown.cards[1].options.item], [['The plug of the shelf'], 'ann-example.big_switch'], JSON.stringify(shown));
const shelves = async () => (await user.ok('GET', '/pages')).find((p) => p.item === 'ann-example.shelf')?.document;
assert.deepEqual(await shelves(), shown);
ok('the page is installed, and says first what it asks for; the home offers it while the home screen is edited');

const { item: installed } = await user.install(APP, '0.1.0');
const app = installed.installed.module;
await user.module(app, false);
ok('the app is installed and runs');

// ------------------------------------------------------------------ and uses them together
let step = await user.converse(app, 'add', [{ address: `${plugs}:8080` }]);
assert.equal(step.kind, 'done', JSON.stringify(step));
const desk = (await user.device(app)).id;
const pick = (words) => (s) => {
  const found = s.choices?.find((c) => words.some((w) => c.id.includes(w)));
  assert.ok(found, JSON.stringify(s));
  return { choice: found.id };
};
step = await user.converse('described', 'add', [pick(['acme.shelf_plug']), { host: plugs }]);
assert.equal(step.kind, 'done', JSON.stringify(step));
const shelf = (await user.device('described')).id;
await user.is(desk, false);
await user.is(shelf, false);
await user.ok('POST', '/automation/recipes/one_follows_another/use', {
  id: 'follow',
  name: 'The shelf follows the desk',
  answers: { first: { device: desk, part: await user.part(desk), capability: 'onoff', value: 'on' }, second: { device: shelf, part: await user.part(shelf) } },
});
await user.turn(desk, true);
await user.is(desk, true);
await user.is(shelf, true);
assert.deepEqual(await act('plugs'), { desk: true, shelf: true });
ok("the app's plug is turned on, and the recipe's rule turns the described plug on: both plugs are on");
if (how === 'installed') process.exit(0);

// ------------------------------------------------------------------ a new version of each
await author.ok('PUT', '/automation/recipes/one_follows_another', { ...RECIPE, description: 'Turns one device on as soon as another one turns on.' });
const again = await author.ok('POST', '/marketplace/share', { kind: 'recipe', id: 'one_follows_another' });
assert.match((await act('share', { who: 'ann', address: again.open.address })).answer, /\*\*Updated\.\*\*/);
await author.ok('POST', '/cards', CARD('One switch as a large button, for a wall.'));
const larger = await author.ok('POST', '/marketplace/share', { kind: 'card', id: 'my_home.big_switch' });
assert.match((await act('share', { who: 'ann', address: larger.open.address })).answer, /\*\*Updated\.\*\*/);
const later = await author.ok('POST', '/marketplace/share', { kind: 'page', document: PAGE('The shelf and its switch.') });
assert.match((await act('share', { who: 'ann', address: later.open.address })).answer, /\*\*Updated\.\*\*/);
await act('release', { name: REPOSITORY, manifest: { version: '0.2.0' } });
const robot = await act('robot');
assert.deepEqual(robot.published, PUBLISHED, robot.log);
m = await user.list();
assert.deepEqual(['ann-example.one_follows_another', 'ann-example.big_switch', 'ann-example.shelf', APP].map((id) => item(m, id).installed.update), ['1.0.1', '1.0.1', '1.0.1', '0.2.0']);
assert.equal((await user.ok('GET', `/modules/${app}`)).version, '0.1.0', 'nothing updates by itself');
await user.ok('POST', '/marketplace/items/ann-example.one_follows_another/update');
await user.ok('POST', '/marketplace/items/ann-example.big_switch/update');
assert.ok((await page()).includes('for a wall.'));
await user.ok('POST', '/marketplace/items/ann-example.shelf/update');
assert.equal((await shelves()).summary, 'The shelf and its switch.');
await user.ok('POST', `/marketplace/items/${APP}/update`);
assert.equal((await user.module(app, false)).version, '0.2.0');
await user.turn(desk, false);
await user.is(desk, false);
assert.equal((await act('plugs')).desk, false);
ok("the recipe, the card and the page are shared again, the app's author makes a release: all are offered as updates, and the app keeps its plug");

// ------------------------------------------------------------------ a bad app
const reason = 'It switches plugs nobody asked it to.';
assert.deepEqual(await act('maintain', { message: 'Withdraws a version', files: { 'withdrawn.json': [{ id: APP, version: '0.2.0', reason }] } }), PUBLISHED);
m = await user.list();
let seen = item(m, APP);
assert.deepEqual([seen.installed.stopped, seen.installed.withdrawn?.reason], [true, reason], JSON.stringify(seen));
let stopped = await until('the app is stopped', async () => {
  const s = await user.ok('GET', `/modules/${app}`);
  return s.state !== 'running' && s;
});
assert.equal(stopped.app.stopped?.reason, reason, JSON.stringify(stopped.app));
assert.equal((await user.refused('PATCH', `/modules/${app}`, { enabled: true }))[0], 409);
ok(`a withdrawn version: the app is stopped, its page says "${reason}", and it cannot be turned on`);
await act('release', { name: REPOSITORY, manifest: { version: '0.2.1' } });
await act('robot');
m = await user.list();
await user.ok('POST', `/marketplace/items/${APP}/update`);
await user.module(app, false);
await user.turn(desk, true);
await user.is(desk, true);
ok('the next version is installed, and the app runs again with its plug');
assert.deepEqual(await act('maintain', { message: 'Blocks an app', files: { 'blocked.json': [{ id: APP, reason }, { repository: REPOSITORY, reason }] } }), PUBLISHED);
await user.list();
stopped = await until('the blocked app is stopped', async () => {
  const s = await user.ok('GET', `/modules/${app}`);
  return s.state !== 'running' && s;
});
assert.equal(stopped.app.stopped?.reason, reason);
const link = (address) => user.refused('POST', '/marketplace/link', { address });
assert.deepEqual((await link(`https://github.com/${REPOSITORY}`)).slice(0, 1), [409]);
ok('a blocked app is stopped, and is refused from its link too');

// ------------------------------------------------------------------ an app that is not listed
const own = 'octo-cat/garden-plug';
await act('repository', { name: own, who: 'octo' });
const manifest = { id: 'octo-cat.garden_plug', name: 'Garden plug' };
await act('release', { name: own, manifest: { ...manifest, version: '0.1.0' } });
let from = await user.ok('POST', '/marketplace/link', { address: `https://github.com/${own}` });
assert.equal(from.listed, false, JSON.stringify(from));
await user.ok('POST', '/marketplace/link/install', { address: `https://github.com/${own}`, version: '0.1.0', sha256: from.preview.sha256 });
seen = item(await user.ok('GET', '/marketplace'), 'octo-cat.garden_plug');
assert.equal(seen.label, 'unlisted', JSON.stringify(seen));
await user.module(seen.installed.module, false);
ok('an app is installed from its link, and marked as not listed');
await act('sold', { name: own, who: 'buyer' });
await act('release', { name: own, manifest: { ...manifest, version: '0.2.0' } });
const [status, code, text] = await link(`https://github.com/${own}`);
assert.deepEqual([status, code], [409, 'owner_changed'], text);
assert.equal((await user.ok('GET', `/modules/${seen.installed.module}`)).state, 'running');
ok('its repository gets a new owner: no version is taken from there, and the installed one goes on running');

// ------------------------------------------------------------------ all of it goes
for (const id of [APP, 'octo-cat.garden_plug', 'ann-example.big_switch', 'ann-example.shelf']) await user.ok('DELETE', `/marketplace/items/${id}`);
assert.equal((await user.call('GET', `/modules/${app}`)).status, 404);
assert.ok(!(await user.ok('GET', '/devices')).some((d) => d.id === desk));
assert.deepEqual([await made(), await shelves()], [undefined, undefined]);
ok('removed: the apps with their devices, the card and the page');
const asked = await act('seen');
const strange = asked.filter((s) => !['raw.githubusercontent.com', 'github.com', 'api.github.com', 'release-assets.githubusercontent.com'].includes(s.host));
assert.deepEqual(strange, []);
console.log('Every step held.');
