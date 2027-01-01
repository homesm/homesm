// Described devices in the app (docs/development/ui.md, "Add a device" and
// "A device that does not answer"): a found entry carries its description's
// label as a brand does, a label in a row is as wide as its text, a device
// Reconnect does not apply to is offered neither Reconnect nor "Search
// again", and one its module holds back for the person says "Waiting for
// you" wherever its state is said in words.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, module_, requests, settle } from './harness.mjs';

let live, system, values;

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  values = await load('/src/controls/values.tsx');
});
after(done);

beforeEach(() => {
  requests.length = 0;
  live.devices.value = [];
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'] });
});

const add = [{ id: 'add', title: 'Add a device', purpose: 'add' }];

/** The module for described devices with one description of the home's own, one from the marketplace and a built-in one. */
const described = () =>
  module_({
    id: 'described',
    name: 'Described devices',
    connects: ['lan'],
    brands: ['Tasmota', 'Example HTTPS plug', 'Acme Plug One'],
    own_brands: [{ brand: 'Example HTTPS plug', description: 'example.https_plug' }],
    market_brands: [{ brand: 'Acme Plug One', description: 'acme.plug_one', label: 'community', author: 'amy-dev' }],
    setup_flows: add,
  });

test('a found entry says whose description it is by that description’s label, as a brand does', async () => {
  live.modules.value = [described()];
  const entry = (id, title, ip, name, group, description) => ({ id, title, text: `${ip} · “${name}”`, group, description });
  answers((method) => {
    if (method === 'GET') return live.modules.peek();
    return {
      flow_id: 'f_described',
      step: {
        kind: 'choice',
        title: 'Found on your network',
        choices: [
          entry('fd_1', 'Example HTTPS plug', '192.168.1.31', 'example-plug-1a2b3c', 'Example', 'example.https_plug'),
          entry('fd_2', 'Acme Plug One', '192.168.1.32', 'acme-plug', 'Acme', 'acme.plug_one'),
          entry('fd_3', 'Tasmota plug', '192.168.1.33', 'tasmota-1A2B3C', 'Tasmota', 'tasmota.plug_http'),
          { id: 'address', title: 'Enter an address' },
        ],
      },
    };
  });
  const { AddHowPage } = await load('/src/pages/add/AddDevice.tsx');
  const page = await draw(h(AddHowPage, { params: { how: 'lan' } }));
  await settle(300);
  const row = (title) => page.all((n) => n.is('row') && n.all((x) => x.is('row-title') && x.textContent === title).length > 0 && !n.is('row-link'))[0];
  const labels = (r) => r.all((n) => n.is('market-label')).map((n) => n.textContent);
  // The home's own: "Yours"; the marketplace's: its item's label with its author; a built-in one: none.
  assert.deepEqual(labels(row('Example HTTPS plug')), ['Yours'], page.textContent);
  assert.deepEqual(labels(row('Acme Plug One')), ['Community · by amy-dev · not made or tested by HomeSM'], page.textContent);
  assert.deepEqual(labels(row('Tasmota plug')), [], page.textContent);
  // The module's text is the address and the name it announced, and the label is the app's own element beside it.
  assert.ok(row('Example HTTPS plug').textContent.includes('192.168.1.31 · “example-plug-1a2b3c”'), page.textContent);
  // HomeSM's label stands before what the description's author and the device wrote, on a found entry and on a brand.
  assert.ok(row('Example HTTPS plug').textContent.startsWith('YoursExample HTTPS plug'), row('Example HTTPS plug').textContent);
  const brand = page.all((n) => n.is('row-link') && n.textContent.includes('Acme Plug One'))[0];
  assert.ok(brand.textContent.startsWith('Community · by amy-dev · not made or tested by HomeSMAcme Plug One'), brand.textContent);
});

test('a label in a row is as wide as its text', () => {
  const css = readFileSync(new URL('../src/styles/pages.css', import.meta.url), 'utf8');
  // A row's text column stretches what it holds; a label there keeps to its text.
  assert.match(css, /\.row-text > \.market-label \{\s*align-self: flex-start;\s*\}/);
});

/** A device of the module for described devices that does not answer. */
const silent = (m) => ({ id: 'd_kitchen', name: 'Kitchen sensor', module: 'described', module_device: 'dev_1', place: 'p_kitchen', parts: [{ id: 'main', kind: 'sensor', capabilities: [] }], availability: 'offline', ...m });

test('a device Reconnect does not apply to is offered neither Reconnect nor Search again', async () => {
  live.modules.value = [{ ...described(), setup_flows: [...add, { id: 'reconnect', title: 'Reconnect', purpose: 'reconnect' }] }];
  const { Unreachable } = await load('/src/pages/Reconnect.tsx');
  const buttons = (page) => page.all((n) => n.localName === 'button' || n.localName === 'a').map((n) => n.textContent.trim());
  // One that does not answer and to which Reconnect applies: Reconnect.
  live.devices.value = [silent()];
  const offered = await draw(h(Unreachable, { device: live.devices.value[0] }));
  assert.ok(buttons(offered).includes('Reconnect'), offered.textContent);
  // Reconnect does not apply (an MQTT topic): the text and the checklist, and no button that would add it again.
  live.devices.value = [silent({ reconnect: 'none' })];
  const none = await draw(h(Unreachable, { device: live.devices.value[0] }));
  assert.ok(none.textContent.includes('Things to check:'), none.textContent);
  assert.ok(!buttons(none).includes('Reconnect'), none.textContent);
  assert.ok(!buttons(none).includes('Search again'), none.textContent);
});

test('a device held back for the person says Waiting for you wherever its state is said in words', async () => {
  live.modules.value = [described()];
  const held = silent({ reconnect: 'needed' });
  live.devices.value = [held];
  assert.equal(values.offlineText(held), 'Waiting for you');
  // Before it: a device that waits for its device, and one too old for its module.
  assert.notEqual(values.offlineText({ ...held, waiting: { since: '2026-11-21T10:00:00Z' } }), 'Waiting for you');
  assert.equal(values.offlineText({ ...held, firmware_required: { version: '2.0' } }), 'Firmware too old');
  // After it: one that left its network, and one that does not answer.
  assert.equal(values.offlineText(silent({ left_at: '2026-11-21T10:00:00Z' })), 'Left the network');
  assert.equal(values.offlineText(silent()), 'No answer');
  // Held back and gone from its network as well: held back comes first.
  assert.equal(values.offlineText({ ...held, left_at: '2026-11-21T10:00:00Z' }), 'Waiting for you');
  assert.equal(values.qualityText({ quality: 'stale', at: '2026-11-21T10:00:00Z' }, { ...held, left_at: '2026-11-21T10:00:00Z' }), 'Waiting for you');
  // The tile says it from what the device last said too, not "No answer, last heard …".
  assert.equal(values.qualityText({ quality: 'stale', at: '2026-11-21T10:00:00Z' }, held), 'Waiting for you');
  // Its state line may take the room the chevron keeps beside the title, so it stays on one line at 320 px.
  const css = readFileSync(new URL('../src/styles/home.css', import.meta.url), 'utf8');
  assert.match(css, /\.tile-main > \.tile-state \{\s*inline-size: max-content;\s*max-inline-size: calc\(100% \+ 40px - var\(--s-3\)\);\s*\}/);
});

test('a description refused at Install for a host it writes out is told in Install’s words, not Share’s', async () => {
  const { said } = await load('/src/pages/settings/Marketplace.tsx');
  const { ApiError } = await load('/src/api/client.ts');
  const refused = (code) => new ApiError(422, 'item_refused', undefined, undefined, undefined, undefined, undefined, undefined, { code, file: 'plug.device.yaml' });
  const host = said(refused('host_written_out'));
  assert.ok(host.includes('In plug.device.yaml: It writes out a host HomeSM does not reach.'), host);
  assert.ok(!host.includes('make it one setting'), 'nothing for the person who installs to change: ' + host);
  // A code Install has no sentence of its own for: Share's.
  const loop = said(refused('this_machine'));
  assert.ok(loop.includes('In plug.device.yaml: The address is this machine or a loopback address.'), loop);
});

test('a device held back whose module is not running offers the way to the Modules page', async () => {
  live.modules.value = [{ ...described(), enabled: false, state: 'stopped', setup_flows: [...add, { id: 'reconnect', title: 'Reconnect', purpose: 'reconnect' }] }];
  const { Unreachable } = await load('/src/pages/Reconnect.tsx');
  live.devices.value = [silent({ reconnect: 'needed' })];
  const page = await draw(h(Unreachable, { device: live.devices.value[0] }));
  assert.ok(page.textContent.includes('Its module is not running.'), page.textContent);
  const links = page.all((n) => n.localName === 'a').map((n) => [n.textContent.trim(), n.attributes.href]);
  assert.ok(links.some(([text, href]) => text === 'Modules' && href === '/modules'), JSON.stringify(links));
});

test('a person who does not manage the home is told what is off by what was picked, or by the module for a description', async () => {
  const { toasts } = await load('/src/state/toasts.ts');
  system.session.value = { person: { id: 'u_mara', name: 'Mara' }, rights: { home: 'configure' } };
  live.modules.value = [{ ...described(), enabled: false, state: 'stopped' }];
  answers((method) => (method === 'GET' ? live.modules.peek() : {}));
  const { AddHowPage } = await load('/src/pages/add/AddDevice.tsx');
  const page = await draw(h(AddHowPage, { params: { how: 'lan' } }));
  await settle(300);
  const told = async (title) => {
    toasts.value = [];
    page.all((n) => n.is('row-link') && n.all((x) => x.is('row-title') && x.textContent === title).length > 0)[0].click();
    await settle();
    return toasts.peek().map((x) => x.text);
  };
  // A brand of the module's own: that brand.
  assert.deepEqual(await told('Tasmota'), ['Tasmota is not turned on yet. Someone who manages the home can turn it on here.']);
  // The home's own description and one from the marketplace: the module, never another of its brands.
  assert.deepEqual(await told('Example HTTPS plug'), ['Described devices is not turned on yet. Someone who manages the home can turn it on here.']);
  assert.deepEqual(await told('Acme Plug One'), ['Described devices is not turned on yet. Someone who manages the home can turn it on here.']);
  assert.ok(!requests.some((r) => r.method !== 'GET'), JSON.stringify(requests));
});
