// The Modules page (docs/development/ui.md, "Modules"): a row's line under
// the module's name is one line, cut, while the row is closed; opened, it is
// the whole health text, wrapped, so that a long one can be read; a row
// carries its module's icon, the P1 smart meter reader's a meter, the solar
// module's a sun.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { done, draw, load, module_, settle } from './harness.mjs';

let live, system;

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'] });
});
after(done);

test('an opened module row shows the whole health text, wrapped', async () => {
  const health =
    '2 devices; Greenhouse: its program now announces another set of components; remove the device and add it again to take them';
  live.modules.value = [module_({ id: 'mqttdev', name: 'MQTT devices', state: 'degraded', detail: health })];
  const { ModulesList } = await load('/src/pages/Modules.tsx');
  const page = await draw(h(ModulesList, {}));
  const lines = () => page.all((n) => n.is('row-sub') || n.is('module-line')).map((n) => [n.attributes.class, n.textContent]);
  // Closed: the one line under the name, which the page may cut.
  assert.deepEqual(lines(), [['row-sub', health]]);
  page.all((n) => n.is('module-row-main'))[0].click();
  await settle();
  // Opened: the whole text once, at the row's full width, where it wraps.
  assert.deepEqual(lines(), [['module-line', health]]);
});

test('the row of described devices: the files not loaded, each on a line of its own once opened', async () => {
  // As the module's health says them (Library::not_loaded, then the other problems on the next line).
  const files = Array.from({ length: 5 }, (_, i) => `descriptions/broken${i}.device.yaml: id: the field is missing`);
  const health = ['5 descriptions not loaded:', ...files].join('\n') + '\nThe Example plug at 192.168.1.20:8443: no answer; dev_x: the description a.b is not loaded';
  live.modules.value = [module_({ id: 'described', name: 'Described devices', state: 'degraded', detail: health })];
  const { ModulesList } = await load('/src/pages/Modules.tsx');
  const page = await draw(h(ModulesList, {}));
  const lines = () => page.all((n) => n.is('row-sub') || n.is('module-line')).map((n) => [n.attributes.class, n.textContent]);
  // Closed: one line, cut by the page (white-space: nowrap folds the line ends into spaces).
  assert.deepEqual(lines(), [['row-sub', health]]);
  page.all((n) => n.is('module-row-main'))[0].click();
  await settle();
  // Opened: the text with its line ends, which .module-line keeps (white-space: pre-line).
  const [[cls, text]] = lines();
  assert.equal(cls, 'module-line');
  const shown = text.split('\n');
  assert.equal(shown.length, 7, text);
  assert.equal(shown[0], '5 descriptions not loaded:');
  assert.deepEqual(shown.slice(1, 6), files);
  assert.match(shown[6], /; dev_x: /);
  const css = (await import('node:fs')).readFileSync(new URL('../src/styles/pages.css', import.meta.url), 'utf8');
  assert.match(css, /\.module-line \{[^}]*white-space: pre-line;/);
  assert.match(css, /\.module-row-main \.row-sub \{[^}]*white-space: nowrap;/);
});

test("the P1 smart meter reader's row carries the meter icon", async () => {
  live.modules.value = [module_({ id: 'p1', name: 'P1 smart meter' }), module_({ id: 'esphome', name: 'ESPHome' })];
  const { ModulesList } = await load('/src/pages/Modules.tsx');
  const { Icon } = await load('/src/kit/icons.tsx');
  const pathOf = (root) => root.all((n) => n.localName === 'path')[0].attributes.d;
  const icons = (await draw(h('div', {}, h(Icon, { name: 'meter' }), h(Icon, { name: 'chip' })))).all((n) => n.localName === 'path').map((n) => n.attributes.d);
  const page = await draw(h(ModulesList, {}));
  const rows = page.all((n) => n.is('module-row'));
  const row = (name) => rows.find((r) => r.textContent.includes(name));
  assert.equal(pathOf(row('P1 smart meter').all((n) => n.is('row-icon'))[0]), icons[0]);
  assert.equal(pathOf(row('ESPHome').all((n) => n.is('row-icon'))[0]), icons[1]);
});

test("the solar module's row carries the sun icon", async () => {
  live.modules.value = [module_({ id: 'solar', name: 'Solar and batteries' })];
  const { ModulesList } = await load('/src/pages/Modules.tsx');
  const { Icon } = await load('/src/kit/icons.tsx');
  const pathOf = (root) => root.all((n) => n.localName === 'path')[0].attributes.d;
  const sun = pathOf(await draw(h('div', {}, h(Icon, { name: 'sun' }))));
  const page = await draw(h(ModulesList, {}));
  const row = page.all((n) => n.is('module-row')).find((r) => r.textContent.includes('Solar and batteries'));
  assert.equal(pathOf(row.all((n) => n.is('row-icon'))[0]), sun);
});
