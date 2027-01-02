// Every page the shell can show (each <Route> of src/app.tsx) is drawn from
// the smallest answers the API contract allows: what is required and no more,
// every optional field left out; once with every list empty, and once with one
// item in each. A page that reads something the contract does not promise
// throws here, and the test of its route fails. What the pages say and do is
// tested in their own files.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, test } from 'node:test';
import yaml from 'js-yaml';
import { h, render } from 'preact';
import { answers, done, draw, load, settle } from './harness.mjs';

const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const routes = [...read('../src/app.tsx').matchAll(/<Route path="([^"]+)"/g)].map((m) => m[1]);
/** What stands in a route's place of a name (`:type`), where only some words are a page. */
const words = { ':type': 'rules', ':kind': 'zigbee', ':how': 'search', ':tab': 'costs', ':section': 'general' };
/** Pages with a map: Leaflet measures the page it draws on, which the tests' page has no size for. */
const maps = ['/radar', '/people/map'];

// ---------------------------------------------------------------- the contract's smallest answers

const files = {};
/** The document a reference names and the place in it, from the document it stands in. */
function follow(ref, doc) {
  const [file, at] = ref.split('#');
  const name = file.split('/').pop();
  const there = file ? (files[name] ??= JSON.parse(read(`../../contracts/schemas/${name}`))) : doc;
  const parts = (at ?? '').split('/').filter(Boolean).map((p) => decodeURIComponent(p).replaceAll('~1', '/').replaceAll('~0', '~'));
  return [parts.reduce((o, p) => o[p], there), there];
}
const TEXTS = { 'date-time': '2026-06-01T12:00:00Z', date: '2026-06-01', time: '12:00', uri: 'http://localhost/' };
/** Items in every list. */
let items = 0;
/** The smallest value a schema allows. */
function least(schema, doc, deep = 0) {
  assert.ok(deep < 40, 'a schema that needs itself');
  if (schema === true || schema === undefined) return null;
  if (schema.$ref) return least(...follow(schema.$ref, doc), deep + 1);
  if ('const' in schema) return schema.const;
  if (schema.enum) return schema.enum[0];
  const of = schema.allOf ?? (schema.oneOf ?? schema.anyOf)?.slice(0, 1) ?? [];
  const parts = of.map((s) => least(s, doc, deep + 1));
  const type = [schema.type].flat()[0];
  if (type === 'object' || schema.properties || parts.some((p) => p && typeof p === 'object')) {
    const out = Object.assign({}, ...parts);
    for (const name of schema.required ?? []) out[name] ??= least(schema.properties?.[name], doc, deep + 1);
    // The one a page's address names.
    if (out.id === '') out.id = 'x1';
    return out;
  }
  if (parts.length) return parts[0];
  if (type === 'array') return Array.from({ length: Math.max(items, schema.minItems ?? 0) }, () => least(schema.items, doc, deep + 1));
  if (type === 'string') return TEXTS[schema.format] ?? 'x'.repeat(schema.minLength ?? 0);
  if (type === 'integer' || type === 'number') return schema.minimum ?? 0;
  if (type === 'boolean') return false;
  return null;
}
const spec = yaml.load(read('../../contracts/api/openapi.yaml'));
// A path without a name in it before one with: /homes/overview is not /homes/{home}.
const paths = Object.keys(spec.paths)
  .sort((a, b) => a.split('{').length - b.split('{').length)
  .map((path) => [new RegExp(`^${path.replace(/\{[^}]+\}/g, '([^/]+)')}$`), spec.paths[path]]);
/** Requests the contract does not know: none may be made. */
const unknown = [];
function smallest(method, path) {
  const at = path.replace(/\?.*$/, '');
  const [, item] = paths.find(([re, item]) => re.test(at) && item[method.toLowerCase()]) ?? [];
  if (!item) return void unknown.push(`${method} ${path}`);
  const responses = item[method.toLowerCase()].responses;
  const good = Object.keys(responses).find((s) => s.startsWith('2'));
  const [answer, doc] = responses[good].$ref ? follow(responses[good].$ref, spec) : [responses[good], spec];
  const json = answer.content?.['application/json'];
  return json ? least(json.schema, doc) : new Response('', { status: 200 });
}

// ---------------------------------------------------------------- the pages

const amy = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer', installation: 'administer' } };
let app, live, t;

before(async () => {
  history.replaceState = history.pushState = (_state, _title, url) => (location.pathname = String(url));
  globalThis.dispatchEvent ??= () => true;
  globalThis.scrollTo ??= () => {};
  globalThis.ResizeObserver ??= class {
    observe() {}
    disconnect() {}
  };
  document.getElementById ??= () => null;
  answers(smallest);
  app = await load('/src/app.tsx');
  live = await load('/src/state/live.ts');
  ({ t } = await load('/src/text/t.ts'));
  const system = await load('/src/state/system.ts');
  system.setSystem({ ...smallest('GET', '/system'), name: 'Home', version: '0', time_zone: 'UTC' });
  system.session.value = { ...smallest('GET', '/session'), ...amy };
});
after(done);

test('the routes are read from the shell', () => {
  assert.ok(routes.length > 40, `${routes.length} routes`);
});

for (const route of routes) {
  for (const n of [0, 1]) {
    test(`${route} is drawn with ${n ? 'one item in every list' : 'every list empty'}`, { skip: maps.includes(route) && 'a map needs a browser' }, async () => {
      items = n;
      location.pathname = route.replace(/:\w+/g, (name) => words[name] ?? 'x1');
      unknown.length = 0;
      // What the event connection tells: the test's socket never opens.
      for (const [topic, path] of [['devices', '/devices'], ['places', '/places'], ['modules', '/modules']]) live[topic].value = smallest('GET', path);
      const page = await draw(h(app.Shell, {}));
      const main = page.all((n) => n.localName === 'main')[0];
      // A page is loaded when it is first opened.
      for (let i = 0; i < 100 && main.all((n) => n.attributes['aria-busy'] === 'true').length; i++) await settle(50);
      await settle(60);
      const said = main.textContent;
      for (const failed of ['app.load_failed', 'app.part_failed']) assert.ok(!said.includes(t(failed)), said);
      assert.deepEqual(unknown, [], 'requests the contract does not know');
      render(null, page);
    });
  }
}
