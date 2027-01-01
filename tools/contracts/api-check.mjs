#!/usr/bin/env node
// The API contract test: drives a running core through a home's first day
// (set-up, sign-in, places, the record of changes and undo, the simulated
// module and its demo home, commands, helpers, lists and this machine with
// its connections, the event connection, the home screen's layers with cards of every
// type, a group's and a wall panel's layers and the panel's PIN, rights (a second step set up with codes worked out here, hours, the
// home network only, a single device), menus (one's own for every screen and a kind of screen, what administrators leave out for everyone, by a preset and for one person, and why, the topic menu), history (an energy meter's hours with their flags), the energy switch (off in a new home, 409 energy_off, turned on, off and on again, a guest refused), energy and its cost (every
// period, the flags of its hours, one device, an estimate set and removed), a rule replayed against
// it, chat turned on and off with its settings, the people one may talk with and its conversations and members, its messages (a retry, a reply, an edit and its conflict, a reaction, a pin, a read mark, pages and what changed, reset, removing, search), its pictures (an upload and what the door refuses, a picture without words served only to members, five unused), a person's own chat settings, erasing (the home's chat asked for and taken back, one's own as an operation), saving (a conversation and all of one's own as a ZIP), removing a person with what becomes of their messages, a home that keeps chat not moved away and its chat in the backup, chat on the event connection (its topics, a change, an alert on every connection and its clear, writing and read marks, a page in panel mode, being out), quiet hours dimming a rule's commands, a camera's still (shared, refused to a tool, in no log), a device replaced by a new one
// and the replacement undone, an AI assistant over MCP, the description
// editor's conversation, a QR code, a home's package and moving one away,
// backups and one home of a backup, Multihome on one core) and checks every
// answer against
// contracts/api/openapi.yaml. Every answer must also tell search engines to
// stay out, and /robots.txt keep them out of everything.
//
//   node api-check.mjs http://127.0.0.1:8080     a core with an empty data folder
//
// Exits 1 and lists every problem if there is one.

import { readFileSync, readdirSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import Ajv2020 from 'ajv/dist/2020.js';
import addFormats from 'ajv-formats';
import yaml from 'js-yaml';

const base = (process.argv[2] || 'http://127.0.0.1:8080').replace(/\/$/, '');
const api = `${base}/api/v1`;
const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const contracts = join(root, 'contracts');

// The OpenAPI file's schemas, with their references made absolute.
const ajv = new Ajv2020({ allErrors: true, strict: false });
addFormats(ajv);
for (const f of readdirSync(join(contracts, 'schemas')).filter((f) => f.endsWith('.schema.json'))) {
  ajv.addSchema(JSON.parse(readFileSync(join(contracts, 'schemas', f), 'utf8')));
}
const spec = yaml.load(readFileSync(join(contracts, 'api', 'openapi.yaml'), 'utf8'));
const fix = (v) => {
  if (Array.isArray(v)) return v.map(fix);
  if (v && typeof v === 'object') {
    const o = {};
    for (const [k, x] of Object.entries(v)) {
      if (k === '$ref' && typeof x === 'string') {
        o[k] = x.startsWith('#/') ? `openapi${x}` : x.replace(/^\.\.\/schemas\/(.*)$/, 'https://home-sm.com/contracts/$1');
      } else {
        o[k] = fix(x);
      }
    }
    return o;
  }
  return v;
};
ajv.addSchema({ $id: 'openapi', components: fix(spec.components) });
const schema = (name) => ajv.getSchema(`openapi#/components/schemas/${name}`);
const arrayOf = (name) => ajv.compile({ type: 'array', items: { $ref: `openapi#/components/schemas/${name}` } });
// Whether the contract names `status` itself among the answers of `method` at `path`, as
// openapi.yaml writes the path: an answer only `default` covers is not named.
const named = (method, path, status) => Object.hasOwn(spec.paths[path]?.[method.toLowerCase()]?.responses ?? {}, String(status));

const problems = [];
let checks = 0;
const expect = (what, cond, detail) => {
  checks++;
  if (!cond) problems.push(`${what}${detail ? `: ${detail}` : ''}`);
};
const conforms = (what, validate, body) => {
  checks++;
  if (!validate(body)) problems.push(`${what}: ${ajv.errorsText(validate.errors, { dataVar: 'answer' })}`);
};
// Every item of a list whose length the core decides (the events that arrived in a time window, the
// entries of an answer): one check, so that the count is the same however many came; a problem for each
// item that does not conform, named by `label`.
const conformsEach = (what, validate, items, label = (_x, i) => `${i + 1} of ${items.length}`) => {
  checks++;
  items.forEach((x, i) => {
    if (!validate(x)) problems.push(`${what} (${label(x, i)}): ${ajv.errorsText(validate.errors, { dataVar: 'answer' })}`);
  });
};

// Search engines are told to stay out on every answer (docs/contracts/api.md,
// "Search engines"): each answer read here is looked at, and those without
// the header are listed once, at the end.
const ROBOTS = 'noindex, nofollow, noarchive, nosnippet, noimageindex';
const letIn = new Set();
let answers = 0;
const staysOut = (what, r) => {
  answers++;
  if (r.headers.get('x-robots-tag') !== ROBOTS) letIn.add(what);
  return r;
};

let cookie = '';
async function call(method, path, body, { raw = false, type = 'application/json', extra = {} } = {}) {
  const headers = { 'X-Requested-With': 'homesm', ...extra };
  if (cookie) headers.Cookie = cookie;
  if (body !== undefined && !raw) headers['Content-Type'] = type;
  if (raw) headers['Content-Type'] = type;
  const r = staysOut(`${method} ${path}`, await fetch(`${api}${path}`, { method, headers, body: body === undefined ? undefined : raw ? body : JSON.stringify(body) }));
  const set = r.headers.get('set-cookie');
  if (set) cookie = set.split(';')[0];
  const text = await r.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = text;
  }
  return { status: r.status, json, headers: r.headers };
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// A JSON body that may be left out is refused as every JSON body is (openapi.yaml's conventions):
// `body` sent as `type` to `method` at `path` (`template` as openapi.yaml writes the path) is
// answered `status` with `code` in the shape Error, and the contract names that answer there.
async function refusedBody(what, method, path, template, body, type, status, code) {
  const r = await call(method, path, body, { raw: true, type });
  expect(what, r.status === status && r.json?.error?.code === code, `${r.status} ${JSON.stringify(r.json)}`);
  conforms(what, schema('Error'), r.json);
  expect(`${what}: the contract names ${status} for ${method} ${template}`, named(method, template, status));
}
const error = schema('Error');

// --- the first run
let r = await call('GET', '/health');
expect('GET /health', r.status === 200 && r.json.status === 'ok', JSON.stringify(r.json));
r = await call('GET', '/system');
conforms('GET /system', schema('System'), r.json);
expect('a new core needs setting up', r.json.setup_needed === true);
r = await call('GET', '/session');
expect('GET /session without signing in is 401', r.status === 401);
conforms('401 has the error shape', error, r.json);
r = await call('POST', '/system/setup', { home_name: 'Contract home', person: { name: 'Amy', user: 'amy', password: 'short' }, time_zone: 'Europe/London' });
expect('a short password is refused', r.status === 422 && r.json.error.field === '/person/password', JSON.stringify(r.json));
r = await call('POST', '/system/setup', {
  home_name: 'Contract home',
  person: { name: 'Amy', user: 'amy', password: 'a long enough password' },
  time_zone: 'Europe/London',
  location: { latitude: 51.51, longitude: -0.13 },
});
expect('POST /system/setup', r.status === 200, JSON.stringify(r.json));
conforms('POST /system/setup answers a Session', schema('Session'), r.json);
expect('the session cookie is set', cookie.startsWith('homesm_session='));
r = await call('POST', '/system/setup', { home_name: 'x', person: { name: 'x', user: 'xx', password: 'a long enough password' }, time_zone: 'UTC' });
expect('a second set-up is refused', r.status === 409);
r = await call('GET', '/session');
conforms('GET /session', schema('Session'), r.json);
r = await call('GET', '/system');
conforms('GET /system with a location', schema('System'), r.json);
expect('the system says whether the sun is up', typeof r.json.sun?.up === 'boolean', JSON.stringify(r.json.sun));

// --- Remote Link: a home that is not linked, as an administrator sees it
r = await call('GET', '/remote-link');
conforms('GET /remote-link', schema('RemoteLinkState'), r.json);
expect('a new home is not linked to an account', r.status === 200 && r.json.state === 'off' && r.json.linked === false && r.json.on === true, JSON.stringify(r.json));
r = await call('PATCH', '/remote-link', { on: false });
expect('a home that is not linked has no link to turn off', r.status === 409 && r.json.error.code === 'conflict', JSON.stringify(r.json));
conforms('409 has the error shape', error, r.json);
r = await call('DELETE', '/remote-link/link');
expect('DELETE /remote-link/link with no code open', r.status === 200, JSON.stringify(r.json));
conforms('DELETE /remote-link/link answers the state', schema('RemoteLinkState'), r.json);
r = await call('POST', '/remote-link/leave');
expect('POST /remote-link/leave on a home that is not linked', r.status === 200 && r.json.state === 'off', JSON.stringify(r.json));
conforms('POST /remote-link/leave answers the state', schema('RemoteLinkState'), r.json);
r = await call('GET', '/system');
expect('a home that is not linked has no licence', r.json.licence.state === 'none' && r.json.licence.features.length === 0, JSON.stringify(r.json.licence));

// --- search engines: /robots.txt for anyone, the pages' own tag at the web UI's paths, 404 at
// every path the home does not have, the header outside the API
{
  const saved = cookie;
  cookie = '';
  let page = staysOut('GET /robots.txt', await fetch(`${base}/robots.txt`));
  let text = await page.text();
  expect('GET /robots.txt keeps every crawler out of everything, signed in or not', page.status === 200 && /^text\/plain\b/.test(page.headers.get('content-type') ?? '') && text === 'User-agent: *\nDisallow: /\n\nUser-agent: __usage_ai-training\nDisallow: /\n', `${page.status} ${page.headers.get('content-type')} ${JSON.stringify(text)}`);
  for (const path of ['/', '/settings', '/room/r_1/']) {
    page = staysOut(`GET ${path}`, await fetch(`${base}${path}`));
    text = await page.text();
    expect(`the page at ${path} tells search engines to stay out itself`, page.status === 200 && text.includes(`<meta name="robots" content="${ROBOTS}"`), `${page.status} ${text.slice(0, 300)}`);
  }
  for (const path of ['/api/v1/nothing', '/clips/nothing.mp3', '/.well-known/oauth-protected-resource', '/nothing/at/all', '/sign-in', '/assets/nothing.js']) {
    page = staysOut(`GET ${path}`, await fetch(`${base}${path}`));
    expect(`nothing at ${path}`, page.status === 404, `${page.status}`);
  }
  page = staysOut('POST /mcp/v1 without a token', await fetch(`${base}/mcp/v1`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' }));
  expect('the MCP endpoint refuses a request without a token', page.status === 401, `${page.status}`);
  cookie = saved;
}

// --- the rain radar, off so that the check reaches no weather service
expect('the rain radar is automatic until chosen', r.json.maps?.radar === 'auto', JSON.stringify(r.json.maps));
r = await call('PATCH', '/system', { maps: { radar: 'cloud' } });
expect('an unknown radar source is refused', r.status === 422 && r.json?.error?.field === '/maps/radar', JSON.stringify(r.json));
r = await call('PATCH', '/system', { maps: { radar: 'off' } });
expect('the rain radar is turned off', r.status === 200 && r.json.maps?.radar === 'off', JSON.stringify(r.json));
r = await call('GET', '/maps/radar');
conforms('GET /maps/radar', schema('Radar'), r.json);
expect('a radar turned off says so', r.json.setting === 'off' && r.json.none === 'off' && r.json.frames === undefined, JSON.stringify(r.json));
r = await call('POST', '/maps/radar/device', { name: 'Rain radar' });
expect('no rain radar device without a radar', r.status === 409, JSON.stringify(r.json));
conforms('the refusal is an Error', error, r.json);
r = await call('GET', '/maps/radar/arso/all/20261112T001000Z.png');
expect('no picture without a radar', r.status === 409, JSON.stringify(r.json));
r = await call('GET', '/maps/radar/arso/all/yesterday.png');
expect('a picture is named by its time', r.status === 422 && r.json?.error?.field === '/frame', JSON.stringify(r.json));

// --- sign-in
const saved = cookie;
cookie = '';
r = await call('POST', '/session/sign-in', { user: 'amy', password: 'wrong password' });
expect('a wrong password is refused', r.status === 401);
r = await call('POST', '/session/sign-in', { user: 'amy', password: 'a long enough password', device_name: 'Contract test' });
conforms('POST /session/sign-in', schema('Session'), r.json);
expect('signing in sets a cookie', cookie && cookie !== saved);

// --- places
r = await call('POST', '/places', { name: 'Kitchen', type: 'room', parent: 'p_home' });
expect('POST /places', r.status === 201, JSON.stringify(r.json));
conforms('POST /places answers a Place', schema('Place'), r.json);
r = await call('POST', '/places', { name: 'Hall', type: 'room', parent: 'p_home' });
r = await call('GET', '/places');
conforms('GET /places', arrayOf('Place'), r.json);
expect('places come parents first', r.json[0].type === 'home');
r = await call('DELETE', '/places/p_home');
expect('the home cannot be removed', r.status === 409);

// --- the record of changes and undo
{
  const change = schema('Change');
  r = await call('PATCH', '/places/p_hall', { name: 'Entrance' });
  const id = r.headers.get('x-change');
  expect('a change names itself in X-Change', /^c_[0-9]+$/.test(id ?? ''), String(id));
  r = await call('GET', '/changes?limit=5');
  expect('GET /changes', r.status === 200 && Array.isArray(r.json.entries), JSON.stringify(r.json));
  conformsEach('a change in the list', change, r.json.entries);
  expect('the rename is listed first, by its person', r.json.entries[0]?.id === id && r.json.entries[0]?.by_name === 'Amy' && r.json.entries[0]?.undo === 'possible', JSON.stringify(r.json.entries[0]));
  r = await call('GET', `/changes/${id}`);
  conforms('GET /changes/{id}', change, r.json);
  expect('a change has its versions', r.json.before?.name === 'Hall' && r.json.after?.name === 'Entrance', JSON.stringify(r.json));
  r = await call('POST', `/changes/${id}/undo`);
  conforms('POST /changes/{id}/undo answers a Change', change, r.json);
  expect('the undo undoes it', r.json.undoes === id && r.json.after?.name === 'Hall', JSON.stringify(r.json));
  r = await call('POST', `/changes/${id}/undo`);
  expect('a change undone already has changed since', r.status === 409 && r.json.error?.code === 'changed_since', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  r = await call('GET', '/places/p_hall');
  expect('the hall has its name back', r.json.name === 'Hall', JSON.stringify(r.json));
}

// --- people and tokens
r = await call('POST', '/people', { name: 'Guest', user: 'guest', password: 'another long password', rights: { home: 'none', places: { p_kitchen: 'control' } } });
conforms('POST /people answers a Person', schema('Person'), r.json);
r = await call('GET', '/people');
conforms('GET /people', arrayOf('Person'), r.json);
r = await call('POST', '/tokens', { name: 'A tool', rights: { home: 'see' } });
expect('POST /tokens', r.status === 201 && typeof r.json.secret === 'string', JSON.stringify(r.json));
conforms('POST /tokens answers a Token', schema('Token'), r.json);
const tokenSecret = r.json.secret;
r = await call('GET', '/tokens');
conforms('GET /tokens', arrayOf('Token'), r.json);

// --- a floor's plan: empty until drawn, saved and read back, refused out of its limits
{
  let r = await call('GET', '/places/p_home/plan');
  conforms('GET /places/{id}/plan', schema('FloorPlan'), r.json);
  expect('a floor not drawn has an empty plan', r.status === 200 && r.json.rooms?.length === 0, JSON.stringify(r.json));
  const plan = { v: 1, rooms: [], walls: [{ id: 'w_1', points: [[0, 0], [400, 0]], thick: 25 }], openings: [{ id: 'o_1', kind: 'door', wall: 'w_1', seg: 0, at: 0.5, width: 90 }], items: [] };
  r = await call('PUT', '/places/p_home/plan', plan);
  conforms('PUT /places/{id}/plan', schema('FloorPlan'), r.json);
  r = await call('GET', '/places/p_home/plan');
  expect('the plan read back as saved', r.json.walls?.[0]?.id === 'w_1' && r.json.openings?.[0]?.wall === 'w_1', JSON.stringify(r.json));
  r = await call('PUT', '/places/p_home/plan', { ...plan, openings: [{ ...plan.openings[0], seg: 3 }] });
  expect('a door on a segment its wall lacks is refused', r.status === 422 && r.json.error?.field === '/openings/0/seg', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  r = await call('DELETE', '/places/p_home/plan');
  expect('DELETE /places/{id}/plan', r.status === 204, `${r.status}`);
}

// --- groups of people: the ready-made ones, one of one's own, several for a person, removing a group
{
  r = await call('GET', '/people/groups');
  conforms('GET /people/groups', arrayOf('Group'), r.json);
  expect('the four ready-made groups come first', r.json.slice(0, 4).map((g) => g.preset).join() === 'hosts,young_ones,inner_circle,guests', JSON.stringify(r.json));
  expect('the first administrator is one of the Hosts', r.json[0].people?.includes('u_amy'), JSON.stringify(r.json[0]));
  r = await call('POST', '/people/groups', { name: 'Cleaners', rights: { home: 'control', protected_kinds: false, valid: { weekly: [{ days: ['tue'], from: '08:00', to: '13:00' }] }, home_network_only: true } });
  expect('POST /people/groups', r.status === 201, JSON.stringify(r.json));
  conforms('POST /people/groups answers a Group', schema('Group'), r.json);
  const group = r.json.id;
  r = await call('GET', `/people/groups/${group}`);
  conforms('GET /people/groups/{id}', schema('Group'), r.json);
  r = await call('PATCH', '/people/groups/g_guests', { name: 'Visitors', rights: { home: 'none', places: { p_kitchen: 'control' }, protected_kinds: false, home_network_only: true } });
  conforms('PATCH /people/groups/{id}', schema('Group'), r.json);
  r = await call('PATCH', '/people/groups/g_guests', { name: null });
  expect('a ready-made group gets its own name back', r.status === 200 && r.json.name === null, JSON.stringify(r.json));
  r = await call('POST', '/people', { name: 'Cleaner', user: 'cleaner', password: 'another long password', groups: [group] });
  conforms('POST /people into a group answers a Person', schema('Person'), r.json);
  r = await call('PATCH', '/people/u_cleaner', { groups: [] });
  expect('an empty list takes them out of every group', r.status === 200 && r.json.groups === undefined, JSON.stringify(r.json));
  r = await call('PATCH', '/people/u_cleaner', { groups: [group] });
  conforms('PATCH /people/{id} into a group answers a Person', schema('Person'), r.json);
  expect('a person in a group has its rights and their own', r.json.groups?.join() === group && r.json.effective?.home === 'control' && r.json.rights?.home === 'none' && r.json.effective?.valid?.group_weekly?.length === 1, JSON.stringify(r.json));
  r = await call('PATCH', '/people/u_cleaner', { groups: ['g_guests', group] });
  conforms('PATCH /people/{id} into two groups answers a Person', schema('Person'), r.json);
  expect("in two groups, in the home's order, with the broadest of each", r.json.groups?.join() === `g_guests,${group}` && r.json.effective?.home === 'control' && r.json.effective?.places?.p_kitchen === 'control', JSON.stringify(r.json));
  r = await call('PATCH', '/people/u_cleaner', { groups: [group] });
  r = await call('GET', `/changes?subject=${group}`);
  conformsEach('a change of a group', schema('Change'), r.json.entries);
  r = await call('DELETE', '/people/groups/g_hosts');
  expect('Hosts is never removed', r.status === 409 && r.json.error?.code === 'conflict', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  r = await call('DELETE', `/people/groups/${group}`);
  expect('DELETE /people/groups/{id}', r.status === 204, `${r.status}`);
  r = await call('GET', '/people/u_cleaner');
  conforms('GET /people/{id} after its group went', schema('Person'), r.json);
  expect('its people keep what it gave them', r.json.groups === undefined && r.json.rights?.home === 'control' && r.json.rights?.valid?.weekly?.length === 1, JSON.stringify(r.json));
  r = await call('GET', '/changes?subject=u_cleaner&limit=1');
  r = await call('GET', `/changes/${r.json.entries[0].id}`);
  conforms('the rights a removed group left', schema('Change'), r.json);
  expect('they are a change of their own, not undone', r.json.what === 'person.group_removed' && r.json.undo === 'not_possible', JSON.stringify(r.json));
  // Groups inside groups: made inside Guests, moved out and back, never inside itself, its parent removed.
  r = await call('POST', '/people/groups', { name: 'Weekend guests', parent: 'g_guests' });
  expect('POST /people/groups inside another', r.status === 201 && r.json.parent === 'g_guests' && r.json.rights?.home_network_only === true, JSON.stringify(r.json));
  conforms('a group inside another is a Group', schema('Group'), r.json);
  const weekend = r.json.id;
  r = await call('POST', '/people/groups', { name: 'Summer house', parent: weekend });
  const summer = r.json.id;
  r = await call('PATCH', '/people/groups/g_guests', { parent: summer });
  expect('a group never sits inside one inside it', r.status === 422 && r.json.error?.field === '/parent', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  r = await call('PATCH', `/people/groups/${summer}`, { parent: null });
  conforms('PATCH /people/groups/{id} to the top', schema('Group'), r.json);
  expect('a group moved to the top', r.status === 200 && r.json.parent === undefined, JSON.stringify(r.json));
  r = await call('PATCH', `/people/groups/${summer}`, { parent: weekend });
  r = await call('PATCH', '/people/u_cleaner', { groups: [summer] });
  expect('in an inner group, they have what the groups around it give', r.json.groups?.join() === summer && r.json.effective?.places?.p_kitchen === 'control', JSON.stringify(r.json));
  r = await call('GET', `/changes?subject=${summer}`);
  conformsEach('a group moved', schema('Change'), r.json.entries);
  r = await call('DELETE', `/people/groups/${weekend}`);
  expect('a group with one inside it is removed', r.status === 204, `${r.status}`);
  r = await call('GET', `/people/groups/${summer}`);
  expect('the group inside it moves up a level', r.json.parent === 'g_guests', JSON.stringify(r.json));
  r = await call('GET', `/changes?subject=${summer}&limit=1`);
  r = await call('GET', `/changes/${r.json.entries[0].id}`);
  conforms('a group moved up a level', schema('Change'), r.json);
  expect('moving up is a change of its own, not undone', r.json.what === 'group.parent_removed' && r.json.undo === 'not_possible', JSON.stringify(r.json));
  // How HomeSM shows things to a person: only what they chose, one field at a time, null back.
  r = await call('GET', '/region');
  conforms('GET /region', schema('Region'), r.json);
  expect('who chose nothing has nothing', Object.keys(r.json).length === 0, JSON.stringify(r.json));
  r = await call('PUT', '/region', { language: 'de', temperature: 'fahrenheit', country: 'AT', clock: 'h12', first_day: 'sun' });
  conforms('PUT /region answers a Region', schema('Region'), r.json);
  r = await call('PUT', '/region', { temperature: null, clock: 'h24' });
  expect('a field left out stays, null takes it back', JSON.stringify(Object.entries(r.json).sort()) === JSON.stringify([['clock', 'h24'], ['country', 'AT'], ['first_day', 'sun'], ['language', 'de']]), JSON.stringify(r.json));
  r = await call('GET', '/session');
  conforms('GET /session with a region', schema('Session'), r.json);
  expect('the session has it', r.json.region?.country === 'AT', JSON.stringify(r.json.region));
  r = await call('PUT', '/region', { country: 'QQ' });
  expect('a country HomeSM does not know is refused', r.status === 422 && r.json.error?.field === '/country', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  await call('PUT', '/region', { language: null, country: null, clock: null, first_day: null });
  // Menus and presets: one's own menu for every screen and for a kind of its own, what
  // administrators leave out for everyone, by a preset given to a group and for one person,
  // and why; their record of changes and undo; the topic menu.
  r = await call('GET', '/menu');
  conforms('GET /menu', schema('Menu'), r.json);
  r = await call('PUT', '/menu', { hidden: ['networks'], folded: true });
  conforms('PUT /menu answers a Menu', schema('Menu'), r.json);
  expect('one hides items of the menu and folds it, which is not what administrators leave out', r.json.folded === true && r.json.hidden?.join() === 'networks' && r.json.not_shown?.menu?.length === 0 && r.json.left_out?.length === 0, JSON.stringify(r.json));
  r = await call('PUT', '/menu', { more_options: true, technical: true });
  conforms('PUT /menu with the choices of how the UI meets one', schema('Menu'), r.json);
  expect('every field left out stays as it is', r.json.hidden?.join() === 'networks' && r.json.folded === true, JSON.stringify(r.json));
  r = await call('PUT', '/menu', { order: ['lists', 'settings', 'home'], screens: { phone: {} } });
  conforms('PUT /menu with an order and a phone of its own', schema('Menu'), r.json);
  expect('a kind of screen given {} has a copy of the menu of every screen', r.json.screens?.phone?.hidden?.join() === 'networks' && r.json.screens?.phone?.order?.join() === 'lists,settings,home' && r.json.more_options === true && r.json.technical === true, JSON.stringify(r.json));
  r = await call('PUT', '/menu', { screens: { phone: { hidden: ['calendar'] }, tablet: {} } });
  conforms('PUT /menu with two kinds of screen', schema('Menu'), r.json);
  expect("a kind's field given replaces its own, the rest stays", r.json.screens?.phone?.hidden?.join() === 'calendar' && r.json.screens?.phone?.order?.join() === 'lists,settings,home' && r.json.screens?.tablet?.hidden?.join() === 'networks', JSON.stringify(r.json));
  r = await call('PUT', '/menu', { screens: { phone: null, tablet: null } });
  expect('a kind set to null shows the menu of every screen again', r.status === 200 && r.json.screens && Object.keys(r.json.screens).length === 0 && r.json.order?.join() === 'lists,settings,home', JSON.stringify(r.json));
  r = await call('PUT', '/menu', { hidden: ['settings'] });
  expect('Settings is always shown', r.status === 422 && r.json.error?.field === '/hidden/0', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  r = await call('PUT', '/menu', { screens: { phone: { hidden: ['settings'] } } });
  expect('Settings is always shown on every kind of screen', r.status === 422 && r.json.error?.field === '/screens/phone/hidden/0', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  r = await call('PUT', '/menu', { hidden: null });
  expect('null clears nothing: it is refused but for a kind of screen', r.status === 422 && r.json.error?.code === 'invalid', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  r = await call('POST', '/menu/presets', { name: 'Simple', menu: ['plan'], settings: ['technical'], home_screen: ['more_options'], groups: ['g_hosts'] });
  expect('POST /menu/presets', r.status === 201, JSON.stringify(r.json));
  conforms('POST /menu/presets answers a MenuPreset', schema('MenuPreset'), r.json);
  const preset = r.json.id;
  r = await call('GET', '/menu');
  conforms('GET /menu with a preset', schema('Menu'), r.json);
  expect("a group's preset holds for its people", r.json.presets?.[0]?.id === preset && r.json.not_shown?.menu?.join() === 'plan' && r.json.left_out?.[0]?.by === 'preset' && r.json.left_out?.[0]?.preset === preset && r.json.not_shown?.settings?.join() === 'technical' && r.json.not_shown?.home_screen?.join() === 'more_options', JSON.stringify(r.json));
  r = await call('PATCH', `/menu/presets/${preset}`, { groups: [], people: ['u_amy'] });
  conforms('PATCH /menu/presets/{id}', schema('MenuPreset'), r.json);
  r = await call('GET', '/menu/presets');
  conforms('GET /menu/presets', arrayOf('MenuPreset'), r.json);
  r = await call('GET', `/changes?subject=${preset}`);
  conformsEach('a change of a menu preset', schema('Change'), r.json.entries);
  r = await call('GET', `/changes/${r.json.entries[0]?.id}`);
  conforms("a menu preset's change with its versions", schema('Change'), r.json);
  // For everyone and for one person.
  r = await call('GET', '/menu/everyone');
  conforms('GET /menu/everyone', schema('MenuEveryone'), r.json);
  expect('nothing is left out for everyone at first', r.json.hidden?.length === 0, JSON.stringify(r.json));
  r = await call('PUT', '/menu/everyone', { hidden: ['automation', 'places', 'automation'] });
  conforms('PUT /menu/everyone', schema('MenuEveryone'), r.json);
  expect('each item once', r.json.hidden?.join() === 'automation,places', JSON.stringify(r.json));
  r = await call('PUT', '/menu/everyone', { hidden: ['settings'] });
  expect('Settings is left out for nobody', r.status === 422 && r.json.error?.field === '/hidden/0', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  const why = (l) => (l ?? []).map((x) => `${x.id}:${x.by}${x.preset ? `:${x.preset}` : ''}`).join();
  r = await call('GET', '/menu/people/u_cleaner');
  conforms('GET /menu/people/{person}', schema('MenuForPerson'), r.json);
  expect("everyone's setting holds for them", r.json.person === 'u_cleaner' && why(r.json.left_out) === 'automation:everyone,places:everyone', JSON.stringify(r.json));
  r = await call('PUT', '/menu/people/u_cleaner', { shown: ['automation'], hidden: ['people'] });
  conforms('PUT /menu/people/{person}', schema('MenuForPerson'), r.json);
  expect('turned on for them wins over everyone, turned off leaves out', why(r.json.left_out) === 'people:person,places:everyone', JSON.stringify(r.json));
  r = await call('PUT', '/menu/people/u_cleaner', { shown: ['plan'], hidden: ['plan'] });
  expect('an item is turned on or off, in one list only', r.status === 422 && r.json.error?.field === '/hidden/0', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  r = await call('GET', '/menu/people/u_nobody');
  expect('only for a person of the home', r.status === 404 && r.json.error?.code === 'not_found', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  r = await call('GET', '/menu');
  conforms('GET /menu with everything administrators leave out', schema('Menu'), r.json);
  expect("an administrator's menu too, a preset's reason before everyone's", why(r.json.left_out) === `plan:preset:${preset},automation:everyone,places:everyone` && r.json.not_shown?.menu?.join() === 'plan,automation,places', JSON.stringify(r.json));
  r = await call('GET', `/changes?subject=${encodeURIComponent('p_home/u_cleaner')}`);
  conformsEach("a change of one person's menu", schema('Change'), r.json.entries);
  const personChange = r.json.entries[0]?.id;
  r = await call('GET', `/changes/${personChange}`);
  conforms("a change of one person's menu with its versions", schema('Change'), r.json);
  expect("one person's menu in the record", r.json.what === 'menu_person.changed' && r.json.subject?.kind === 'menu_person' && r.json.subject?.id === 'p_home/u_cleaner' && r.json.before?.shown?.length === 0 && r.json.after?.hidden?.join() === 'people' && r.json.undo === 'possible', JSON.stringify(r.json));
  r = await call('POST', `/changes/${personChange}/undo`);
  expect("one person's menu undone", r.status === 200, JSON.stringify(r.json));
  conforms("the undo of one person's menu answers a Change", schema('Change'), r.json);
  r = await call('GET', '/menu/people/u_cleaner');
  expect('as before the change', r.json.shown?.length === 0 && r.json.hidden?.length === 0, JSON.stringify(r.json));
  r = await call('GET', '/changes?subject=p_home');
  const everyoneChange = r.json.entries.find((c) => c.what === 'menu_everyone.changed');
  expect("everyone's setting in the record", everyoneChange?.subject?.kind === 'menu_everyone', JSON.stringify(r.json));
  r = await call('GET', `/changes/${everyoneChange?.id}`);
  conforms("a change of everyone's setting with its versions", schema('Change'), r.json);
  // The topic menu: the asker's menu, and again when an administrator changes what it may hold.
  const menuTopic = await new Promise((resolve) => {
    const got = [];
    const ws = new WebSocket(`${base.replace(/^http/, 'ws')}/ws/v1/events`, { headers: { Cookie: cookie } });
    ws.onopen = async () => {
      ws.send(JSON.stringify({ op: 'sub', topics: ['menu'] }));
      await sleep(300);
      await call('PUT', '/menu/everyone', { hidden: ['places'] });
    };
    ws.onmessage = (e) => got.push(JSON.parse(e.data));
    setTimeout(() => {
      ws.close();
      resolve(got);
    }, 1000);
  });
  const menuState = menuTopic.find((e) => e.type === 'state' && e.topic === 'menu');
  if (menuState) conforms('the menu topic sends the Menu', schema('Menu'), menuState.data);
  const menuChanged = menuTopic.filter((e) => e.type === 'changed' && e.topic === 'menu');
  expect('the menu topic sends a change', menuState && menuChanged.length >= 1 && why(menuChanged.at(-1)?.data?.left_out) === `plan:preset:${preset},places:everyone`, JSON.stringify(menuTopic));
  conformsEach('a change of the menu topic is the Menu', schema('Menu'), menuChanged.map((c) => c.data));
  r = await call('DELETE', `/menu/presets/${preset}`);
  expect('DELETE /menu/presets/{id}', r.status === 204, `${r.status}`);
  r = await call('PUT', '/menu/everyone', { hidden: [] });
  r = await call('PUT', '/menu', { hidden: [], order: [], folded: false, more_options: false, technical: false, screens: { desktop: null, tablet: null, phone: null } });
  expect('one menu as at first', r.status === 200 && r.json.left_out?.length === 0 && Object.keys(r.json.screens ?? { x: 1 }).length === 0, JSON.stringify(r.json));
  r = await call('GET', '/session');
  expect('the session names the groups one is in', Array.isArray(r.json?.groups), JSON.stringify(r.json));
  const topic = await new Promise((resolve) => {
    const got = [];
    const ws = new WebSocket(`${base.replace(/^http/, 'ws')}/ws/v1/events`, { headers: { Cookie: cookie } });
    ws.onopen = async () => {
      ws.send(JSON.stringify({ op: 'sub', topics: ['groups'] }));
      await sleep(300);
      await call('PATCH', '/people/groups/g_inner_circle', { role: 'visitor' });
    };
    ws.onmessage = (e) => got.push(JSON.parse(e.data));
    setTimeout(() => {
      ws.close();
      resolve(got);
    }, 1000);
  });
  const st = topic.find((e) => e.type === 'state' && e.topic === 'groups');
  if (st) conforms('the groups topic sends the groups', arrayOf('Group'), st.data);
  const ch = topic.filter((e) => e.type === 'changed' && e.topic === 'groups');
  expect('the groups topic sends a change', st && ch.length >= 1, JSON.stringify(topic));
  conformsEach('a change of the groups topic is the groups', arrayOf('Group'), ch.map((c) => c.data));
}

// --- modules and the simulated home
r = await call('GET', '/modules');
conforms('GET /modules', arrayOf('Module'), r.json);
expect('the simulated module is known', r.json.some((m) => m.id === 'sim'));
r = await call('PATCH', '/modules/sim', { enabled: true });
conforms('PATCH /modules/sim', schema('Module'), r.json);
for (let i = 0; i < 50; i++) {
  r = await call('GET', '/modules/sim');
  if (r.json.state === 'running') break;
  await sleep(200);
}
expect('the simulated module runs', r.json.state === 'running', JSON.stringify(r.json));
r = await call('POST', '/modules/sim/setup', { flow: 'demo' });
expect('POST /modules/sim/setup', r.status === 200 && r.json.flow_id, JSON.stringify(r.json));
expect('the demo flow ends', r.json.step && r.json.step.kind === 'done', JSON.stringify(r.json));
await sleep(500);
r = await call('GET', '/devices');
conforms('GET /devices', arrayOf('Device'), r.json);
expect('the demo home has devices', r.json.length >= 10, `${r.json.length}`);
const devices = r.json;
const lamp = devices.find((d) => d.kind === 'light' && d.parts[0].capabilities.some((c) => c.capability === 'level'));
const sensor = devices.find((d) => d.parts.some((p) => p.capabilities.some((c) => c.capability === 'temperature_measurement')));
expect('a dimmable lamp is there', !!lamp);
expect('devices that suggest the Kitchen are placed there', devices.some((d) => d.place === 'p_kitchen'));
r = await call('GET', `/devices/${lamp.id}/values`);
conforms('GET /devices/{id}/values', arrayOf('Reading'), r.json);
// A media library: the top folder, a folder in it, and a lamp that is none.
const library = devices.find((d) => d.parts.some((p) => p.capabilities.some((c) => c.capability === 'media_library')));
expect('the demo home has a media library', !!library);
if (library) {
  r = await call('GET', `/devices/${library.id}/library`);
  conforms('GET /devices/{id}/library', schema('LibraryPage'), r.json);
  const sub = r.json?.items?.find((i) => i.folder);
  expect('a library has folders', !!sub, JSON.stringify(r.json));
  if (sub) {
    r = await call('GET', `/devices/${library.id}/library?container=${encodeURIComponent(sub.id)}&count=1`);
    conforms('GET /devices/{id}/library of a folder', schema('LibraryPage'), r.json);
    expect('a page holds what was asked for', r.json.items.length === 1, JSON.stringify(r.json));
  }
}
r = await call('GET', `/devices/${lamp.id}/library`);
expect('a lamp is no library', r.status === 422, `${r.status}`);
r = await call('PATCH', `/devices/${lamp.id}`, { name: 'Contract lamp', place: 'p_hall' });
conforms('PATCH /devices/{id}', schema('Device'), r.json);
r = await call('PATCH', `/devices/${lamp.id}`, { icon: 'star' });
expect('a device takes an icon of its own', r.status === 200 && r.json.icon === 'star', JSON.stringify(r.json));
conforms('PATCH /devices/{id} with an icon', schema('Device'), r.json);
r = await call('PATCH', `/devices/${lamp.id}`, { icon: 'Star!' });
expect('an icon that is not a name is refused', r.status === 422 && r.json.error.field === '/icon', JSON.stringify(r.json));
r = await call('PATCH', `/devices/${lamp.id}`, { icon: '' });
expect("an empty icon gives the kind's back", r.status === 200 && r.json.icon === undefined, JSON.stringify(r.json));

// --- networks: the simulated Zigbee network set up, a pairing window on it, a device that joins it
{
  r = await call('GET', '/modules/sim');
  expect('the simulated module says how it connects', JSON.stringify(r.json.connects) === '["zigbee","bluetooth","lan"]', JSON.stringify(r.json.connects));
  expect('its Zigbee conversation sets up a network', r.json.setup_flows.some((f) => f.id === 'zigbee' && f.purpose === 'network' && f.connects === 'zigbee'), JSON.stringify(r.json.setup_flows));
  r = await call('POST', '/modules/sim/pairing', { duration: 'PT1M' });
  expect('a pairing window needs a network', r.status >= 400, JSON.stringify(r.json));
  await refusedBody('a pairing window with a body that is not JSON', 'POST', '/modules/sim/pairing', '/modules/{id}/pairing', 'PT1M', 'text/plain', 400, 'bad_request');
  await refusedBody('a pairing window with a body of another shape', 'POST', '/modules/sim/pairing', '/modules/{id}/pairing', '{"duration":60}', 'application/json', 422, 'invalid');
  r = await call('POST', '/modules/sim/setup', { flow: 'zigbee' });
  expect('POST /modules/sim/setup (zigbee)', r.status === 200 && r.json.step?.kind === 'choice', JSON.stringify(r.json));
  r = await call('POST', `/setup/${r.json.flow_id}/step`, { input: { choice: 'smhub' } });
  expect('the Zigbee network is set up', r.json.step?.kind === 'done', JSON.stringify(r.json));
  let net;
  for (let i = 0; i < 25 && !net; i++) {
    r = await call('GET', '/modules/sim');
    net = (r.json.networks ?? []).find((n) => n.type === 'zigbee');
    if (!net) await sleep(200);
  }
  conforms('GET /modules/{id} with a network', schema('Module'), r.json);
  expect('the module reports its Zigbee network', net && net.pairing === true && net.channel === 20 && net.radios?.length === 1, JSON.stringify(r.json.networks));
  r = await call('POST', '/modules/sim/pairing', { duration: 'PT1M', network: 'nowhere' });
  expect('a pairing window on a network the module does not have is refused', r.status === 422, JSON.stringify(r.json));
  r = await call('POST', '/modules/sim/setup', { flow: 'zigbee', network: 'nowhere' });
  expect('a set-up conversation for a network the module does not have is refused', r.status === 422, JSON.stringify(r.json));
  r = await call('POST', '/modules/sim/pairing', { duration: 'PT1M', network: net.id });
  expect('POST /modules/{id}/pairing on a network', r.status === 202, JSON.stringify(r.json));
  conforms('a pairing window answers an Operation', schema('Operation'), r.json);
  const window = r.json.id;
  let joined;
  for (let i = 0; i < 40 && !joined; i++) {
    await sleep(250);
    r = await call('GET', '/devices');
    joined = r.json.find((d) => d.module === 'sim' && d.network === net.id);
  }
  expect('a device joins the network and names it', !!joined, JSON.stringify(r.json.map((d) => [d.id, d.network])));
  conforms('a device on a network', schema('Device'), joined);
  r = await call('POST', `/operations/${window}/cancel`);
  expect('the pairing window closes', r.status === 204, JSON.stringify(r.json));

  // A second Zigbee network: set up with no network named, then each network's own conversation.
  r = await call('POST', '/modules/sim/setup', { flow: 'zigbee' });
  expect('setting up another Zigbee network offers the radios no network runs on', r.status === 200 && r.json.step?.kind === 'choice' && !r.json.step.choices.some((c) => c.id === net.radios[0].id), JSON.stringify(r.json));
  r = await call('POST', `/setup/${r.json.flow_id}/step`, { input: { choice: 'ultima' } });
  expect('the second Zigbee network is set up', r.json.step?.kind === 'done', JSON.stringify(r.json));
  let nets = [];
  for (let i = 0; i < 25 && nets.length < 2; i++) {
    r = await call('GET', '/modules/sim');
    nets = (r.json.networks ?? []).filter((n) => n.type === 'zigbee');
    if (nets.length < 2) await sleep(200);
  }
  conforms('GET /modules/{id} with two networks', schema('Module'), r.json);
  expect('the module reports two Zigbee networks', nets.length === 2 && nets[0].id !== nets[1].id, JSON.stringify(nets));
  const second = nets.find((n) => n.id !== net.id);
  r = await call('POST', '/modules/sim/setup', { flow: 'zigbee', network: second.id });
  expect('a conversation started for a network is about that network', r.status === 200 && r.json.step?.kind === 'choice' && /channel 25/.test(r.json.step.text ?? ''), JSON.stringify(r.json));
  r = await call('POST', '/modules/sim/pairing', { duration: 'PT1M' });
  expect('with two networks a pairing window needs the network named', r.status >= 400, JSON.stringify(r.json));

  // A radio put in a room, the change undone, and a radio the module does not have.
  const radioPath = `/modules/sim/networks/${encodeURIComponent(second.id)}/radios/${encodeURIComponent(second.radios[0].id)}`;
  r = await call('PATCH', radioPath, { place: 'p_hall' });
  expect('PATCH a radio into a room', r.status === 200, JSON.stringify(r.json));
  conforms('a radio in a room answers the Module', schema('Module'), r.json);
  const placed = (r.json.networks ?? []).find((n) => n.id === second.id)?.radios?.[0];
  expect('the radio is in the room', placed?.place === 'p_hall', JSON.stringify(placed));
  const radioChange = r.headers?.get?.('x-change');
  if (radioChange) {
    r = await call('POST', `/changes/${radioChange}/undo`);
    expect('the radio’s room is undone', r.status === 200, JSON.stringify(r.json));
    r = await call('GET', '/modules/sim');
    const back = (r.json.networks ?? []).find((n) => n.id === second.id)?.radios?.[0];
    expect('the radio is in no room again', back && back.place === undefined, JSON.stringify(back));
  } else expect('placing a radio names its change', false, 'no X-Change');
  r = await call('PATCH', `/modules/sim/networks/${encodeURIComponent(second.id)}/radios/nowhere`, { place: 'p_hall' });
  expect('a radio the module does not have is not found', r.status === 404, JSON.stringify(r.json));

  // The homes a network serves: with one home every network serves it, a list that names it included.
  const homesPath = `/modules/sim/networks/${encodeURIComponent(second.id)}`;
  r = await call('PATCH', homesPath, { homes: ['p_home'] });
  expect('PATCH the homes a network serves', r.status === 200, JSON.stringify(r.json));
  conforms('choosing a network’s homes answers the Module', schema('Module'), r.json);
  const one = (r.json.networks ?? []).find((n) => n.id === second.id);
  expect('with one home a network serves every home', one && one.homes === undefined, JSON.stringify(one));
  for (const homes of [[], ['p_nowhere']]) {
    r = await call('PATCH', homesPath, { homes });
    expect(`a network's homes ${JSON.stringify(homes)} are refused`, r.status === 422 && r.json?.error?.field?.startsWith('/homes'), JSON.stringify(r.json));
  }
  r = await call('PATCH', homesPath, { homes: null });
  expect('every home again', r.status === 200, JSON.stringify(r.json));
  r = await call('PATCH', '/modules/sim/networks/nowhere', { homes: null });
  expect('the homes of a network the module does not have are refused', r.status === 422, JSON.stringify(r.json));

  // The first network stopped, started and restarted: its operations, its state, its device away and back, the record of changes.
  expect('the simulated Zigbee network is stopped and started on request', net.control === true, JSON.stringify(net));
  const netPath = (verb) => `/modules/sim/networks/${encodeURIComponent(net.id)}/${verb}`;
  const ended = async (id) => {
    for (let i = 0; i < 60; i++) {
      const o = await call('GET', `/operations/${id}`);
      if (o.json && o.json.state !== 'running' && o.json.state !== 'queued') return o.json;
      await sleep(100);
    }
    return null;
  };
  const netState = async (want) => {
    for (let i = 0; i < 60; i++) {
      r = await call('GET', '/modules/sim');
      const n = (r.json.networks ?? []).find((x) => x.id === net.id);
      if (n?.state === want) return n;
      await sleep(100);
    }
    return null;
  };
  const availability = async (want) => {
    for (let i = 0; i < 60; i++) {
      r = await call('GET', `/devices/${joined.id}`);
      if (r.json?.availability === want) return true;
      await sleep(100);
    }
    return false;
  };
  r = await call('POST', '/modules/sim/networks/nowhere/stop');
  expect('stopping a network the module does not have is refused', r.status === 422, JSON.stringify(r.json));
  conforms('422 has the error shape', error, r.json);
  for (const [verb, want, availabilityAfter] of [['stop', 'stopped', 'offline'], ['start', 'running', 'online'], ['restart', 'running', 'online']]) {
    r = await call('POST', netPath(verb));
    expect(`POST /modules/{id}/networks/{network}/${verb}`, r.status === 202 && r.json.kind === `network_${verb}`, JSON.stringify(r.json));
    conforms(`${verb} answers an Operation`, schema('Operation'), r.json);
    const o = await ended(r.json.id);
    expect(`the network's ${verb} is done`, o?.state === 'done', JSON.stringify(o));
    conforms(`GET /operations/{id} of a network's ${verb}`, schema('Operation'), o);
    const n = await netState(want);
    expect(`after ${verb} the network is ${want}`, !!n, JSON.stringify(r.json.networks));
    conforms(`GET /modules/{id} after ${verb}`, schema('Module'), r.json);
    expect(`after ${verb} its device is ${availabilityAfter}`, await availability(availabilityAfter), JSON.stringify(r.json));
    if (verb === 'stop') {
      r = await call('POST', '/modules/sim/pairing', { duration: 'PT1M', network: net.id });
      expect('a pairing window on a stopped network is refused', r.status === 409, JSON.stringify(r.json));
      conforms('409 has the error shape', error, r.json);
      r = await call('GET', '/changes?limit=1');
      const c = r.json.entries?.[0];
      expect('stopping a network is in the record of changes', c?.what === 'network.stopped' && c.subject?.kind === 'network' && c.undo === 'not_possible', JSON.stringify(c));
      conforms('a network stopped, as a change', schema('Change'), c);
    }
  }
}

// --- commands
r = await call('POST', `/devices/${lamp.id}/command`, { part: 'main', capability: 'level', command: 'set_level', args: { level: 160 } });
expect('an argument out of range is refused', r.status === 422 && r.json.error.field === '/args/level', JSON.stringify(r.json));
conforms('422 has the error shape', error, r.json);
r = await call('POST', `/devices/${lamp.id}/command`, { part: 'main', capability: 'level', command: 'fly' });
expect('an unknown command is refused', r.status === 422, JSON.stringify(r.json));
r = await call('POST', `/devices/${lamp.id}/command`, { part: 'main', capability: 'level', command: 'set_level', args: { level: 42 } });
expect('POST /devices/{id}/command', r.status === 202, JSON.stringify(r.json));
conforms('a command answers an Operation', schema('Operation'), r.json);
const op = r.json.id;
await sleep(600);
r = await call('GET', `/operations/${op}`);
conforms('GET /operations/{id}', schema('Operation'), r.json);
expect('the command was confirmed', r.json.state === 'confirmed', JSON.stringify(r.json));
r = await call('GET', `/devices/${lamp.id}/values`);
expect('the lamp reports the new level', r.json.some((x) => x.capability === 'level' && x.data === 42), JSON.stringify(r.json));
r = await call('POST', '/places/p_hall/command', { kind: 'light', capability: 'onoff', command: 'turn_off' });
conforms('a place command answers an Operation', schema('Operation'), r.json);
r = await call('GET', '/operations');
conforms('GET /operations', arrayOf('Operation'), r.json);

// --- helpers and presence
r = await call('POST', '/devices/helpers', { name: 'House mode', type: 'choice', options: ['home', 'away', 'night'] });
conforms('POST /devices/helpers', schema('Device'), r.json);
const helper = r.json.id;
r = await call('POST', `/devices/${helper}/command`, { part: 'main', capability: 'choice', command: 'choose', args: { option: 'night' } });
expect('a helper is set at once', r.json.state === 'confirmed', JSON.stringify(r.json));
for (const [h, cap, cmd, args] of [
  [{ name: 'Note', type: 'text', max_length: 20 }, 'text', 'set_text', { text: 'Pizza tonight' }],
  [{ name: 'Alarm time', type: 'date_time', holds: 'time' }, 'date_time', 'set', { time: '06:45' }],
  [{ name: 'Holiday starts', type: 'date_time', holds: 'date' }, 'date_time', 'set', { date: '2026-12-24T13:00:00Z' }],
  [{ name: 'Coffee', type: 'button' }, 'push_button', 'press', undefined],
  [{ name: 'Coffees', type: 'counter', min: 0, step: 1 }, 'counter', 'increment', { by: 2 }],
]) {
  r = await call('POST', '/devices/helpers', h);
  conforms(`POST /devices/helpers (${h.type})`, schema('Device'), r.json);
  const id = r.json.id;
  r = await call('POST', `/devices/${id}/command`, { part: 'main', capability: cap, command: cmd, ...(args ? { args } : {}) });
  expect(`a ${h.type} helper is set at once`, r.json.state === 'confirmed', JSON.stringify(r.json));
}
r = await call('POST', '/devices/helpers', { name: 'Too long', type: 'text', max_length: 300 });
expect('a text of more than 255 characters is refused', r.status === 422, JSON.stringify(r.json));
const lights = devices.filter((d) => d.kind === 'light').slice(0, 2);
r = await call('POST', '/devices/helpers', { name: 'Two lamps', type: 'group', of: 'light', members: lights.map((d) => ({ device: d.id, part: d.parts[0].id })) });
conforms('POST /devices/helpers (group)', schema('Device'), r.json);
expect('a group of lamps can be switched', r.json.parts[0].capabilities.some((c) => c.capability === 'onoff'), JSON.stringify(r.json));
r = await call('POST', `/devices/${r.json.id}/command`, { part: 'main', capability: 'onoff', command: 'turn_on' });
conforms('a command to a group answers an Operation', schema('Operation'), r.json);
expect('a group commands each member', (r.json.parts ?? []).length === 2, JSON.stringify(r.json));
r = await call('POST', '/devices/helpers', { name: 'Lamps on', type: 'formula', formula: { count: { place: 'p_hall', kind: 'light' }, capability: 'onoff', value: 'on' } });
conforms('POST /devices/helpers (formula)', schema('Device'), r.json);
expect('a count is a plain number', r.json.parts[0].capabilities[0].capability === 'figure', JSON.stringify(r.json));
r = await call('POST', '/devices/helpers', { name: 'Now', type: 'formula', formula: { fn: 'now' } });
expect('a formula of the time is refused', r.status === 422 && r.json.error.field.startsWith('/formula'), JSON.stringify(r.json));
r = await call('POST', '/devices/helpers', { name: 'Heater', type: 'toggle' });
const heater = r.json.id;
r = await call('POST', '/devices/helpers', { name: 'Heater today', type: 'state_time', inputs: [{ device: heater, part: 'main', capability: 'onoff', value: 'on' }], states: ['true'], period: 'day' });
conforms('POST /devices/helpers (state_time)', schema('Device'), r.json);
expect('time in a state has its capability', r.json.parts[0].capabilities[0].capability === 'state_time', JSON.stringify(r.json));
r = await call('POST', '/devices/helpers', { name: 'Level', type: 'number', min: 0, max: 100 });
r = await call('POST', '/devices/helpers', { name: 'Level, a day', type: 'statistics', inputs: [{ device: r.json.id, part: 'main', capability: 'number', value: 'value' }], statistic: 'median', duration: 'PT24H' });
conforms('POST /devices/helpers (statistics)', schema('Device'), r.json);
r = await call('POST', '/devices/helpers', { name: 'Both', type: 'statistics', inputs: [{ device: heater, part: 'main', capability: 'onoff', value: 'on' }], statistic: 'mean', period: 'day' });
expect('statistics of a value that is not a number are refused', r.status === 422, JSON.stringify(r.json));
r = await call('POST', '/devices/helpers', { name: 'Workday', type: 'workday', country: 'DE', region: 'BY', days_off: ['2026-12-24'] });
conforms('POST /devices/helpers (workday)', schema('Device'), r.json);
r = await call('POST', '/devices/helpers', { name: 'Wake up', type: 'alarm', person: 'u_amy', times: { mon: '06:45', sat: null } });
conforms('POST /devices/helpers (alarm)', schema('Device'), r.json);
expect('an alarm gives each setting, its defaults too', r.json.helper?.early?.lead === 45 && r.json.helper?.snooze === 9 && r.json.helper?.times?.mon === '06:45', JSON.stringify(r.json));
r = await call('PATCH', `/devices/${r.json.id}/helper`, { early: null });
conforms('PATCH /devices/{id}/helper (alarm)', schema('Device'), r.json);
expect("an alarm's early given as null is off", r.json.helper?.early === null, JSON.stringify(r.json));
r = await call('GET', '/holidays');
conforms('GET /holidays', schema('HolidayCountries'), r.json);
const germany = r.json.countries.find((c) => c.id === 'DE');
expect('the countries have their regions, and towns below them', germany?.regions.filter((a) => /^DE-[A-Z]{2}$/.test(a.id)).length === 16 && germany.regions.some((a) => a.id === 'DE-BY:09761'), JSON.stringify(germany).slice(0, 300));
r = await call('GET', '/holidays/DE?year=2026&region=BY');
conforms('GET /holidays/{country}', schema('Holidays'), r.json);
expect('a year of holidays', r.json.days.some((d) => d.date === '2026-06-04' && d.day_off), JSON.stringify(r.json).slice(0, 300));
r = await call('GET', '/holidays/XX');
expect('an unknown country is not found', r.status === 404, JSON.stringify(r.json));
r = await call('PUT', '/holidays/settings/home', { areas: ['DE-MV', 'DE-MV:bbs'], school: true });
conforms('PUT /holidays/settings/home', schema('HolidaySettingView'), r.json);
expect('the home takes school holidays in, of a school type too', r.json.school === true && r.json.areas.length === 2, JSON.stringify(r.json));
r = await call('GET', '/holidays/school/DE?from=2026-07-01&to=2026-09-30&region=DE-BY');
conforms('GET /holidays/school/{country}', schema('HolidaySchool'), r.json);
expect('the school holidays of a region', r.json.periods.length > 0, JSON.stringify(r.json));
r = await call('PUT', '/holidays/settings/home', { areas: ['DE-MV', 'DE-MV:bbs'] });
expect('an area of school holidays alone needs them taken in', r.status === 422, JSON.stringify(r.json));
r = await call('PUT', '/holidays/settings/home', {});
expect("nothing chosen is the time zone's country again", r.status === 200 && r.json.school === false && r.json.areas.every((a) => a.length === 2), JSON.stringify(r.json));
r = await call('GET', '/holidays/settings');
conforms('GET /holidays/settings', schema('HolidaySettings'), r.json);
r = await call('PATCH', '/people/u_amy', { home: true });
conforms('PATCH /people/{id}', schema('Person'), r.json);
expect('presence is kept', r.json.home === true);

// --- people and presence: a person without a sign-in, a phone and a tag as sources, the household, history
{
  const household = schema('Household');
  const settings = schema('PresenceSettings');
  r = await call('POST', '/people', { name: 'Mia', colour: 'amber' });
  conforms('POST /people without a sign-in', schema('Person'), r.json);
  expect('a person without a sign-in has no rights', r.json.sign_in === false && r.json.rights?.home === 'none' && !r.json.user, JSON.stringify(r.json));
  const mia = r.json.id;
  const phone = devices.find((d) => d.kind === 'phone');
  const tag = devices.find((d) => d.kind === 'tag' && d.parts[0].capabilities.some((c) => c.capability === 'presence'));
  expect('the demo home has a phone and a tag', phone && tag, JSON.stringify(devices.map((d) => d.kind)));
  const put = (person, sources, extra = {}) =>
    call('PUT', `/people/${person}/presence`, { role: 'resident', tracking: true, share: 'household', sources, leave_delay: 'PT2M', ...extra });
  r = await put('u_amy', [{ device: phone.id, part: 'main' }]);
  conforms('PUT /people/{id}/presence', settings, r.json);
  r = await put(mia, [{ device: tag.id, part: 'main' }], { leave_delay: 'PT5M' });
  expect('a child gets a tag', r.status === 200 && r.json.sources.length === 1, JSON.stringify(r.json));
  r = await put('u_amy', [{ device: tag.id, part: 'main' }]);
  expect("a source is one person's", r.status === 409, JSON.stringify(r.json));
  r = await put('u_amy', [{ device: phone.id, part: 'main' }], { leave_delay: 'PT31M' });
  expect('a leave delay over 30 minutes is refused', r.status === 422 && r.json.error.field === '/leave_delay', JSON.stringify(r.json));
  r = await call('GET', '/people/u_amy/presence');
  conforms('GET /people/{id}/presence', settings, r.json);
  r = await call('GET', `/devices/${phone.id}`);
  expect("a person's phone says whose it is", r.json.person === 'u_amy', JSON.stringify(r.json));
  r = await call('PATCH', '/people/u_amy', { asleep: true });
  expect('asleep is set', r.json.presence?.asleep === true, JSON.stringify(r.json));
  r = await call('PATCH', '/people/u_amy', { asleep: false });
  r = await call('PATCH', '/presence', { activity: { parts: [{ device: devices.find((d) => d.module_device === 'hall_motion').id, part: 'main' }], window: 'PT10M', at_most: 'PT1H' }, holiday: { until: '2099-01-01' } });
  expect('a holiday is at most 90 days', r.status === 422 && r.json.error.field === '/holiday/until', JSON.stringify(r.json));
  const soon = new Date(Date.now() + 3 * 86400000).toISOString().slice(0, 10);
  r = await call('PATCH', '/presence', { holiday: { until: soon } });
  conforms('PATCH /presence', household, r.json);
  expect('the holiday is kept', r.json.holiday?.until === soon && r.json.holiday.end_on_return === true, JSON.stringify(r.json));
  r = await call('PATCH', '/presence', { holiday: null });
  r = await call('GET', '/presence');
  conforms('GET /presence', household, r.json);
  expect('the household counts who lives here', typeof r.json.residents_home === 'number' && r.json.people.some((p) => p.id === mia), JSON.stringify(r.json));
  r = await call('GET', '/people/u_amy/presence/history?limit=10');
  expect('GET /people/{id}/presence/history', r.status === 200 && Array.isArray(r.json.changes), JSON.stringify(r.json));
  conformsEach('a presence history entry', schema('PresenceEntry'), r.json.changes ?? []);
  r = await call('DELETE', '/people/u_amy/presence/history');
  expect('DELETE /people/{id}/presence/history', r.status === 204, `${r.status}`);
  r = await call('GET', '/people');
  conforms('GET /people with presence', arrayOf('Person'), r.json);
  r = await call('GET', '/session');
  expect('the session says whether it comes from the home network', typeof r.json.home_network === 'boolean', JSON.stringify(r.json));
  r = await call('GET', '/system/summary');
  expect('the summary counts who is home', typeof r.json.people_home === 'number', JSON.stringify(r.json));
  const topic = await new Promise((resolve) => {
    const got = [];
    const ws = new WebSocket(`${base.replace(/^http/, 'ws')}/ws/v1/events`, { headers: { Cookie: cookie } });
    ws.onopen = async () => {
      ws.send(JSON.stringify({ op: 'sub', topics: ['presence'] }));
      await sleep(300);
      await call('PATCH', `/people/${mia}`, { home: false });
      await call('PATCH', `/people/${mia}`, { home: true });
    };
    ws.onmessage = (e) => got.push(JSON.parse(e.data));
    setTimeout(() => {
      ws.close();
      resolve(got);
    }, 1200);
  });
  const st = topic.find((e) => e.type === 'state' && e.topic === 'presence');
  if (st) conforms('the presence topic sends the Household', household, st.data);
  const ch = topic.filter((e) => e.type === 'changed' && e.topic === 'presence');
  expect('the presence topic sends a change', st && ch.length >= 1, JSON.stringify(topic));
  conformsEach('a change of the presence topic is the Household', household, ch.map((c) => c.data));
  r = await put(mia, [], { tracking: false });
  expect('tracking off', r.json.tracking === false && r.json.tracking_off_by === 'administrator', JSON.stringify(r.json));
  r = await call('PATCH', `/people/${mia}`, { home: true });
  expect('presence of a person whose tracking is off is refused', r.status === 409 && r.json.error.code === 'presence_off', JSON.stringify(r.json));
  conforms('presence_off is an Error', error, r.json);
  r = await put(mia, [{ device: tag.id, part: 'main' }], { leave_delay: 'PT5M' });
}

// --- zones and the map: the home's zones set, recorded and undone; Amy's own phone in a zone; the map and its topic
{
  r = await call('GET', '/zones');
  conforms('GET /zones', schema('Zones'), r.json);
  r = await call('PUT', '/zones', { home_radius: 120, zones: [{ name: 'Work', icon: 'work', latitude: 51.5169, longitude: -0.1292, radius: 150 }] });
  conforms('PUT /zones', schema('Zones'), r.json);
  expect('a new zone gets its id from its name', r.json.zones?.[0]?.id === 'z_work', JSON.stringify(r.json));
  const changed = r.headers.get('x-change');
  r = await call('GET', `/changes/${changed}`);
  conforms('the zones, as a change', schema('Change'), r.json);
  r = await call('PUT', '/zones', { home_radius: 120, zones: [{ name: 'Work', latitude: 51.5169, longitude: -0.1292, radius: 10 }] });
  expect('a radius under 50 m is refused', r.status === 422 && r.json.error?.field === '/zones/0/radius', JSON.stringify(r.json));
  conforms('a zone refused is an Error', error, r.json);
  r = await call('PUT', '/people/u_amy/location', { latitude: 51.5169, longitude: -0.1292, accuracy: 15 });
  expect("a phone's place before the person lets it is refused", r.status === 409, JSON.stringify(r.json));
  r = await call('GET', '/people/u_amy/presence');
  const own = { ...r.json, own_location: true };
  delete own.tracking_off_by;
  delete own.on_map_off_by;
  r = await call('PUT', '/people/u_amy/presence', own);
  conforms('PUT /people/{id}/presence with own_location', schema('PresenceSettings'), r.json);
  const topic = await new Promise((resolve) => {
    const got = [];
    const ws = new WebSocket(`${base.replace(/^http/, 'ws')}/ws/v1/events`, { headers: { Cookie: cookie } });
    ws.onopen = async () => {
      ws.send(JSON.stringify({ op: 'sub', topics: ['map'] }));
      await sleep(300);
      const sent = await call('PUT', '/people/u_amy/location', { latitude: 51.5169, longitude: -0.1292, accuracy: 15 });
      got.push({ sent: sent.status });
    };
    ws.onmessage = (e) => got.push(JSON.parse(e.data));
    setTimeout(() => {
      ws.close();
      resolve(got);
    }, 2200);
  });
  expect('PUT /people/{id}/location', topic.some((e) => e.sent === 204), JSON.stringify(topic));
  const st = topic.find((e) => e.type === 'state' && e.topic === 'map');
  if (st) conforms('the map topic sends a MapNow', schema('MapNow'), st.data);
  const ch = topic.filter((e) => e.type === 'changed' && e.topic === 'map');
  expect('the map topic sends a change', st && ch.length >= 1, JSON.stringify(topic));
  conformsEach('a change of the map topic is a MapNow', schema('MapNow'), ch.map((c) => c.data));
  r = await call('GET', '/map');
  conforms('GET /map', schema('MapNow'), r.json);
  expect("Amy is on the map at work", r.json.people?.some((p) => p.id === 'u_amy' && p.zone === 'z_work'), JSON.stringify(r.json));
  r = await call('PUT', '/people/u_amy/location', { latitude: 51.5169, longitude: -0.1292, accuracy: 15 });
  expect('a second place within 10 s is refused', r.status === 429, JSON.stringify(r.json));
  conforms('too soon is an Error', error, r.json);
  r = await call('GET', '/presence');
  conforms('GET /presence with a zone', schema('Household'), r.json);
  r = await call('GET', '/session');
  expect('the session says that the phone tells where it is', r.json.own_location === true, JSON.stringify(r.json));
  r = await call('DELETE', '/people/u_amy/location');
  expect('DELETE /people/{id}/location', r.status === 204, `${r.status}`);
  r = await call('PUT', '/people/u_amy/presence', { ...own, own_location: false });
  r = await call('POST', `/changes/${changed}/undo`);
  expect('the zones are undone', r.status === 200, JSON.stringify(r.json));
}

// --- the home's mode: worked out by itself, chosen by hand, held by a holiday, set by a rule's step
// and started on by a rule, pretended in a dry run; its settings in the record of changes, undone
{
  const household = schema('Household');
  const modes = ['home', 'away', 'night', 'holiday'];
  r = await call('GET', '/presence');
  expect("the household says the home's mode", modes.includes(r.json.home_mode?.mode) && modes.includes(r.json.home_mode?.automatic), JSON.stringify(r.json));
  expect("an administrator sees what changes it by itself", r.json.home_mode_settings?.away_when_empty === true, JSON.stringify(r.json));
  r = await call('PUT', '/presence/home-mode', { mode: 'night' });
  conforms('PUT /presence/home-mode', household, r.json);
  expect('Night chosen by hand', r.json.home_mode?.mode === 'night' && r.json.home_mode.by?.kind === 'manual' && r.json.home_mode.by.person === 'u_amy', JSON.stringify(r.json));
  r = await call('PUT', '/presence/home-mode', { mode: 'holiday' });
  expect('Holiday is set as a holiday, not chosen', r.status === 422 && r.json.error?.field === '/mode', JSON.stringify(r.json));
  conforms('Holiday chosen is an Error', error, r.json);
  r = await call('PATCH', '/presence', { home_mode_settings: { away_when_empty: true, night_with_quiet_hours: false, night_when_asleep: true } });
  conforms('PATCH /presence with home_mode_settings', household, r.json);
  expect('the settings of the mode are kept', r.json.home_mode_settings?.night_with_quiet_hours === false, JSON.stringify(r.json));
  const set = r.headers.get('x-change');
  r = await call('GET', `/changes/${set}`);
  conforms('the settings of the mode, as a change', schema('Change'), r.json);
  expect('the settings of the mode are in the household\'s version', r.json.what === 'presence.changed' && r.json.after?.home_mode?.night_with_quiet_hours === false, JSON.stringify(r.json));
  r = await call('POST', `/changes/${set}/undo`);
  expect('the settings of the mode are undone', r.status === 200, JSON.stringify(r.json));
  r = await call('GET', '/presence');
  expect('every source is on again', r.json.home_mode_settings?.night_with_quiet_hours === true, JSON.stringify(r.json));
  // A holiday makes it Holiday, and nothing chosen by hand changes that.
  const soon = new Date(Date.now() + 2 * 86400000).toISOString().slice(0, 10);
  await call('PATCH', '/presence', { holiday: { until: soon } });
  await sleep(300);
  r = await call('GET', '/presence');
  expect('a holiday makes it Holiday', r.json.home_mode?.mode === 'holiday' && r.json.home_mode.by === undefined, JSON.stringify(r.json));
  r = await call('PUT', '/presence/home-mode', { mode: 'home' });
  expect('another mode is refused on holiday', r.status === 409 && r.json.error?.code === 'conflict', JSON.stringify(r.json));
  await call('PATCH', '/presence', { holiday: null });
  await sleep(300);
  r = await call('GET', '/presence');
  expect('the holiday ended: the home follows its own mode', r.json.home_mode?.mode === r.json.home_mode?.automatic && r.json.home_mode.mode !== 'holiday', JSON.stringify(r.json));
  // A rule's step sets it; another rule starts on the change and reads it.
  const rules = [
    {
      format: 1, type: 'rule', id: 'contract_mode_set', name: 'Contract: away by a rule', enabled: true,
      when: [{ id: 'hook', kind: 'webhook', webhook: 'w_contract_home_mode' }],
      then: [{ id: 'away', do: 'set_home_mode', mode: 'away' }],
    },
    {
      format: 1, type: 'rule', id: 'contract_mode_heard', name: 'Contract: when the home is away', enabled: true,
      when: [{ id: 'gone', kind: 'home_mode', to: 'away' }],
      then: [{ id: 'check', do: 'if', branches: [{ when: { op: 'eq', args: [{ fn: 'home_mode' }, { option: 'night' }] }, then: [{ id: 'night', do: 'delay', for: { duration: 'PT0S' } }] }], else: [{ id: 'other', do: 'delay', for: { duration: 'PT0S' } }] }],
    },
  ];
  for (const doc of rules) {
    r = await call('POST', '/automation/rules', doc);
    expect(`${doc.id} is saved`, r.status === 201, JSON.stringify(r.json));
  }
  r = await call('PUT', '/presence/home-mode', { mode: 'home' });
  expect('Home chosen by hand', r.json.home_mode?.mode === 'home', JSON.stringify(r.json));
  r = await call('POST', '/webhooks/w_contract_home_mode', {});
  await sleep(800);
  r = await call('GET', '/presence');
  expect("a rule's step set the mode", r.json.home_mode?.mode === 'away' && r.json.home_mode.by?.kind === 'rule' && r.json.home_mode.by.id === 'contract_mode_set', JSON.stringify(r.json));
  r = await call('GET', '/automation/rules/contract_mode_set/traces');
  expect('the step is done', r.json[0]?.steps?.[0]?.result === 'done', JSON.stringify(r.json[0]));
  r = await call('GET', '/automation/rules/contract_mode_heard/traces');
  conforms('the traces of a rule the mode started', arrayOf('Trace'), r.json);
  expect('a rule starts when the home becomes Away', r.json[0]?.trigger?.id === 'gone' && r.json[0].steps?.some((s) => s.id === 'other'), JSON.stringify(r.json[0]));
  // A dry run reads the mode it pretends.
  r = await call('POST', '/automation/rules/contract_mode_heard/run', { dry: true, pretend_home_mode: 'night' });
  expect('a dry run with a pretended mode', r.status === 202, JSON.stringify(r.json));
  await sleep(400);
  r = await call('GET', '/automation/rules/contract_mode_heard/traces');
  const dry = r.json.find((x) => x.dry);
  expect('the dry run read the pretended mode', dry?.steps?.some((s) => s.id === 'night'), JSON.stringify(dry));
  r = await call('POST', '/automation/rules/contract_mode_heard/run', { pretend_home_mode: 'night' });
  expect('a pretended mode is only for a dry run', r.status === 422 && r.json.error?.field === '/pretend_home_mode', JSON.stringify(r.json));
  // The bodies that may be left out, refused as every JSON body is; a webhook refused so runs nothing.
  r = await call('PUT', '/presence/home-mode', { mode: 'home' });
  const run = ['/automation/rules/contract_mode_heard/run', '/automation/{type}/{id}/run'];
  await refusedBody('a run with a body that is not JSON', 'POST', ...run, 'dry', 'text/plain', 400, 'bad_request');
  await refusedBody('a run with a body of another shape', 'POST', ...run, '{"dry":"yes"}', 'application/json', 422, 'invalid');
  const stop = ['/automation/rules/contract_mode_heard/stop', '/automation/{type}/{id}/stop'];
  await refusedBody('a stop with a body that is not JSON', 'POST', ...stop, '{"run":', 'application/json', 400, 'bad_request');
  await refusedBody('a stop with a body of another shape', 'POST', ...stop, '{"run":5}', 'application/json', 422, 'invalid');
  const hook = ['/webhooks/w_contract_home_mode', '/webhooks/{id}'];
  await refusedBody('a webhook with a body that is not JSON', 'POST', ...hook, 'away', 'text/plain', 400, 'bad_request');
  await refusedBody('a webhook with a body that cannot be read as JSON', 'POST', ...hook, '{"to":', 'application/json', 400, 'bad_request');
  await refusedBody('a webhook with a body over 64 KiB', 'POST', ...hook, JSON.stringify({ text: 'x'.repeat(65 * 1024) }), 'application/json', 413, 'too_large');
  await refusedBody('a webhook no rule waits for', 'POST', '/webhooks/w_contract_nobody_waits', '/webhooks/{id}', '{}', 'application/json', 404, 'not_found');
  for (const status of [400, 403, 404, 408, 413]) expect(`the contract names ${status} for a webhook`, named('POST', '/webhooks/{id}', status));
  for (const [path, template] of [run, stop, ['/modules/sim/pairing', '/modules/{id}/pairing']]) {
    expect(`the contract names 408 for ${template}`, named('POST', template, 408), path);
  }
  await sleep(400);
  r = await call('GET', '/presence');
  expect('a webhook whose body was refused ran nothing', r.json.home_mode?.mode === 'home', JSON.stringify(r.json.home_mode));
  for (const doc of rules) await call('DELETE', `/automation/rules/${doc.id}`);
  await call('PUT', '/presence/home-mode', { mode: 'home' });
}

// --- hunches: worked out on asking, at most once a minute; turned off and on; an unknown one is not found
{
  const hunches = schema('Hunches');
  r = await call('GET', '/hunches');
  conforms('GET /hunches', hunches, r.json);
  expect('hunches are on', r.json.on === true && Array.isArray(r.json.hunches) && typeof r.json.next === 'string', JSON.stringify(r.json));
  r = await call('POST', '/hunches/look');
  conforms('POST /hunches/look', hunches, r.json);
  expect('they were worked out now', r.status === 200 && typeof r.json.worked_out === 'string', JSON.stringify(r.json));
  r = await call('POST', '/hunches/look');
  expect('looking again within a minute is refused', r.status === 409 && r.json.error?.code === 'conflict', JSON.stringify(r.json));
  r = await call('PATCH', '/hunches', { on: false });
  expect('hunches turned off', r.status === 200 && r.json.on === false && r.json.hunches.length === 0, JSON.stringify(r.json));
  r = await call('PATCH', '/hunches', { on: true });
  conforms('PATCH /hunches', hunches, r.json);
  expect('hunches turned on again', r.json.on === true, JSON.stringify(r.json));
  r = await call('POST', '/hunches/h_0000000000000000/answer', { answer: 'never' });
  expect('an unknown hunch is not found', r.status === 404, JSON.stringify(r.json));
  r = await call('POST', '/hunches/h_0000000000000000/answer', { answer: 'later' });
  expect('an answer that is not one of them is refused', r.status === 422 || r.status === 404, JSON.stringify(r.json));
}

// --- lists and this machine
{
  r = await call('GET', '/devices');
  const machine = r.json.find((d) => d.module === 'machine');
  expect('the machine HomeSM runs on is a device', machine && machine.kind === 'computer', JSON.stringify(r.json.map((d) => d.module)));
  if (machine) {
    r = await call('GET', `/devices/${machine.id}/values`);
    conforms('the machine has readings', arrayOf('Reading'), r.json);
    expect(
      'the machine reports the free space of the data folder',
      r.json.some((x) => x.part === 'data' && x.capability === 'storage' && x.value === 'free' && typeof x.data === 'number'),
      JSON.stringify(r.json),
    );
    r = await call('DELETE', `/devices/${machine.id}`);
    expect('the machine cannot be removed', r.status === 409, JSON.stringify(r.json));
    conforms('409 has the error shape', error, r.json);
  }
  // Its own cable ports and Wi-Fi adapters: none in a container, whose eth0 is a veth.
  r = await call('GET', '/system/interfaces');
  expect('GET /system/interfaces', r.status === 200, JSON.stringify(r.json));
  conforms('GET /system/interfaces', arrayOf('NetworkInterface'), r.json);
  r = await call('POST', '/lists', { name: 'Shopping', place: 'p_kitchen' });
  expect('POST /lists', r.status === 201, JSON.stringify(r.json));
  conforms('POST /lists answers a List', schema('List'), r.json);
  expect('a list named Shopping is a shopping list, the default one', r.json.kind === 'shopping' && r.json.default === true, JSON.stringify(r.json));
  const list = r.json.id;
  r = await call('POST', '/lists', { name: 'Jobs', kind: 'chores' });
  conforms('POST /lists with a kind', schema('List'), r.json);
  const jobs = r.json.id;
  r = await call('PATCH', `/lists/${jobs}`, { kind: 'todo', default: true });
  expect('PATCH /lists/{id}', r.status === 200 && r.json.kind === 'todo' && r.json.default === true, JSON.stringify(r.json));
  conforms('PATCH /lists/{id} answers a List', schema('List'), r.json);
  r = await call('PATCH', `/lists/${jobs}`, { kind: 'groceries' });
  expect('a kind that is not one is refused', r.status === 422 && r.json.error.field === '/kind', JSON.stringify(r.json));
  r = await call('POST', `/lists/${list}/items`, { text: 'Milk' });
  expect('POST /lists/{id}/items', r.status === 201, JSON.stringify(r.json));
  conforms('an item is a ListItem', schema('ListItem'), r.json);
  expect('an item says who added it', r.json.added_by?.by === 'person', JSON.stringify(r.json));
  const milk = r.json.id;
  r = await call('POST', `/lists/${list}/items`, { text: ' milk ' });
  expect('the same text is not added twice', r.status === 200 && r.json.id === milk, JSON.stringify(r.json));
  r = await call('POST', `/lists/${list}/items`, { text: 'Bread', due: '2026-11-08' });
  conforms('an item due on a date', schema('ListItem'), r.json);
  const bread = r.json.id;
  r = await call('POST', `/lists/${list}/items`, { text: 'Butter', due: 'tomorrow' });
  expect('a due date that is not one is refused', r.status === 422 && r.json.error.field === '/due', JSON.stringify(r.json));
  r = await call('PATCH', `/lists/${list}/items/${milk}`, { done: true });
  conforms('PATCH /lists/{id}/items/{item}', schema('ListItemChanged'), r.json);
  expect('an item is ticked off, with what undoes it', r.json.done === true && typeof r.json.done_at === 'string' && typeof r.json.undo === 'string', JSON.stringify(r.json));
  r = await call('POST', `/lists/${list}/undo`, { undo: r.json.undo });
  conforms('POST /lists/{id}/undo answers the List', schema('List'), r.json);
  expect('a tick is undone', r.json.items?.find((i) => i.id === milk)?.done === false, JSON.stringify(r.json));
  r = await call('PATCH', `/lists/${list}/items/${milk}`, { done: true });
  r = await call('PATCH', `/lists/${list}/items/${bread}`, { due: null, after: null });
  expect('a due date is removed with null, and the item moved first', r.status === 200 && r.json.due === undefined, JSON.stringify(r.json));
  r = await call('POST', `/devices/${list}/command`, { part: 'main', capability: 'list', command: 'add', args: { text: 'Eggs', due_in: 'PT1H' } });
  expect('a list takes items as commands', r.status === 202 && r.json.state === 'confirmed', JSON.stringify(r.json));
  r = await call('POST', `/devices/${list}/command`, { part: 'main', capability: 'list', command: 'mark_done', args: { text: 'eggs' } });
  expect('a command ticks an item off', r.json.state === 'confirmed', JSON.stringify(r.json));
  r = await call('GET', `/lists/${list}`);
  conforms('GET /lists/{id}', schema('List'), r.json);
  expect('the list counts what is to do', r.json.open === 1 && r.json.items.length === 3, JSON.stringify(r.json));
  expect('the items are in their order', r.json.items[0].id === bread, JSON.stringify(r.json));
  r = await call('GET', `/devices/${list}/values`);
  expect('the counts are the list values', r.json.some((x) => x.capability === 'list' && x.value === 'open' && x.data === 1), JSON.stringify(r.json));
  let cleared;
  const topic = await new Promise((resolve) => {
    const got = [];
    const ws = new WebSocket(`${base.replace(/^http/, 'ws')}/ws/v1/events`, { headers: { Cookie: cookie } });
    ws.onopen = async () => {
      ws.send(JSON.stringify({ op: 'sub', topics: [`list:${list}`] }));
      await sleep(300);
      cleared = await call('POST', `/lists/${list}/clear`);
    };
    ws.onmessage = (e) => got.push(JSON.parse(e.data));
    setTimeout(() => {
      ws.close();
      resolve(got);
    }, 1200);
  });
  const state = topic.find((e) => e.type === 'state');
  if (state) conforms('the list topic sends the List', schema('List'), state.data);
  expect('a cleared list sends the items removed', topic.some((e) => e.type === 'changed' && e.data.length === 2 && e.data.every((x) => x.removed)), JSON.stringify(topic));
  conforms('POST /lists/{id}/clear', schema('ListRemoved'), cleared?.json);
  expect('removing what is done says what and how to undo it', cleared?.json.removed?.length === 2 && typeof cleared?.json.undo === 'string', JSON.stringify(cleared?.json));
  r = await call('GET', `/lists/${list}/remembered`);
  conforms('GET /lists/{id}/remembered', arrayOf('ListRemembered'), r.json);
  expect('what is done is remembered', r.json.length === 2 && r.json.some((x) => x.text === 'Milk'), JSON.stringify(r.json));
  r = await call('POST', `/lists/${list}/items`, { text: 'MILK' });
  expect('a remembered item comes back', r.status === 201 && r.json.text === 'Milk', JSON.stringify(r.json));
  r = await call('GET', '/lists');
  conforms('GET /lists', arrayOf('List'), r.json);
  r = await call('DELETE', `/lists/${list}/items/${bread}`);
  expect('DELETE /lists/{id}/items/{item}', r.status === 200, `${r.status}`);
  conforms('DELETE /lists/{id}/items/{item}', schema('ListRemoved'), r.json);
  r = await call('POST', `/lists/${list}/undo`, { undo: 'un_0000000000' });
  expect('an unknown undo is not found', r.status === 404, JSON.stringify(r.json));
  conforms('404 has the error shape', error, r.json);
  // To-do and chores: who it is for, a repeat in place, a note on disk, Today and Mine.
  const me = (await call('GET', '/session')).json.person.id;
  const today = new Date().toISOString().slice(0, 10);
  r = await call('POST', `/lists/${jobs}/items`, { text: 'Bins out', due: today, repeat: { rule: 'FREQ=WEEKLY;BYDAY=MO' }, for: [me], important: true, icon: '🗑️', part: 'evening', note: 'Green bin: https://example.com/bins' });
  expect('an item with its to-do fields', r.status === 201 && r.json.repeat?.rule === 'FREQ=WEEKLY;BYDAY=MO' && r.json.has_note === true, JSON.stringify(r.json));
  conforms('an item with its to-do fields is a ListItem', schema('ListItem'), r.json);
  const bins = r.json.id;
  r = await call('GET', `/lists/${jobs}/items/${bins}`);
  conforms('GET /lists/{id}/items/{item}', schema('ListItemOne'), r.json);
  expect('an item is read with its note', r.json.note === 'Green bin: https://example.com/bins', JSON.stringify(r.json));
  r = await call('PATCH', `/lists/${jobs}/items/${bins}`, { done: true });
  conforms('a repeating item ticked off', schema('ListItemChanged'), r.json);
  expect('a repeating item moves on in place', r.json.done === false && r.json.due > today && typeof r.json.done_at === 'string', JSON.stringify(r.json));
  r = await call('PATCH', `/lists/${jobs}/items/${bins}`, { repeat: { rule: 'FREQ=DAILY;COUNT=2' } });
  expect('a repeat by COUNT is refused', r.status === 422 && r.json.error.field === '/repeat/rule', JSON.stringify(r.json));
  r = await call('PATCH', `/lists/${jobs}/items/${bins}`, { repeat: null, note: null, icon: null, part: null, for: [] });
  conforms('to-do fields removed', schema('ListItemChanged'), r.json);
  r = await call('GET', '/lists/today');
  conforms('GET /lists/today', schema('ListsToday'), r.json);
}

// --- a shopping list: a quantity and a section, the list's sections, a trip to the shops
{
  r = await call('POST', '/lists', { name: 'Market', kind: 'shopping' });
  const market = r.json.id;
  expect('a list has the usual sections', r.json.sections?.length === 12, JSON.stringify(r.json));
  r = await call('POST', `/lists/${market}/items`, { text: 'Flour', quantity: '2 kg', section: 'pantry' });
  conforms('an item with a quantity and a section', schema('ListItem'), r.json);
  expect('an item keeps its quantity and section', r.json.quantity === '2 kg' && r.json.section === 'pantry', JSON.stringify(r.json));
  r = await call('POST', `/lists/${market}/items`, { text: 'Rice', section: 'garage' });
  expect('a section the list has not is refused', r.status === 422 && r.json.error.field === '/section', JSON.stringify(r.json));
  const usual = (await call('GET', `/lists/${market}`)).json.sections;
  r = await call('PUT', `/lists/${market}/sections`, { sections: [...usual.slice(1), { name: 'Garden', icon: 'flower', color: 'green' }] });
  expect('PUT /lists/{id}/sections', r.status === 200, JSON.stringify(r.json));
  conforms('PUT /lists/{id}/sections answers a List', schema('List'), r.json);
  expect('a new section gets its id', r.json.sections?.at(-1)?.id?.startsWith('s_'), JSON.stringify(r.json.sections));
  r = await call('PUT', `/lists/${market}/sections`, { sections: [{ name: 'A', icon: 'tag', color: 'red' }, { name: 'a', icon: 'tag', color: 'red' }] });
  expect('never two sections of one name', r.status === 409 && r.json.error.code === 'name_taken', JSON.stringify(r.json));
  r = await call('POST', `/lists/${market}/trip`, { tell: [] });
  expect('POST /lists/{id}/trip', r.status === 200 && r.json.trip?.by?.by === 'person', JSON.stringify(r.json));
  conforms('POST /lists/{id}/trip answers a List', schema('List'), r.json);
  r = await call('DELETE', `/lists/${market}/trip`);
  expect('DELETE /lists/{id}/trip', r.status === 200 && r.json.trip === undefined, JSON.stringify(r.json));
  conforms('DELETE /lists/{id}/trip answers a List', schema('List'), r.json);
  r = await call('GET', `/lists/${market}/remembered`);
  conforms('what a shopping list remembers', arrayOf('ListRemembered'), r.json);
  // More options: store orders and a trip to one, a price and tags, a photo.
  r = await call('PUT', `/lists/${market}/stores`, { stores: [{ name: 'Corner shop', order: ['dairy', 'bakery'] }] });
  expect('PUT /lists/{id}/stores', r.status === 200 && r.json.stores?.[0]?.id?.startsWith('st_'), JSON.stringify(r.json));
  conforms('PUT /lists/{id}/stores answers a List', schema('List'), r.json);
  const corner = r.json.stores[0].id;
  r = await call('PUT', `/lists/${market}/stores`, { stores: [{ name: 'X', order: ['nowhere'] }] });
  expect('a store orders the list\'s sections', r.status === 422, JSON.stringify(r.json));
  r = await call('POST', `/lists/${market}/trip`, { tell: [], store: corner });
  expect('a trip to a store', r.status === 200 && r.json.trip?.store === corner, JSON.stringify(r.json));
  conforms('a trip to a store answers a List', schema('List'), r.json);
  await call('DELETE', `/lists/${market}/trip`);
  r = await call('POST', `/lists/${market}/items`, { text: 'Coffee', price: 4.49, tags: ['#breakfast'] });
  expect('an item with a price and tags', r.status === 201 && r.json.price === 4.49 && r.json.tags?.[0] === 'breakfast', JSON.stringify(r.json));
  conforms('an item with a price and tags is a ListItem', schema('ListItem'), r.json);
  const coffee = r.json.id;
  const webp = Buffer.concat([Buffer.from('RIFF\x24\x00\x00\x00WEBPVP8 ', 'latin1'), Buffer.alloc(24, 7)]);
  r = await call('PUT', `/lists/${market}/items/${coffee}/photo`, webp, { raw: true, type: 'image/webp' });
  expect('PUT /lists/{id}/items/{item}/photo', r.status === 200 && typeof r.json.photo === 'string', JSON.stringify(r.json));
  conforms('PUT /lists/{id}/items/{item}/photo answers a ListItem', schema('ListItem'), r.json);
  r = await call('GET', `/lists/${market}/items/${coffee}/photo?v=${r.json.photo}`);
  expect('GET /lists/{id}/items/{item}/photo', r.status === 200 && r.headers.get('content-type') === 'image/webp' && /immutable/.test(r.headers.get('cache-control') ?? ''), `${r.status}`);
  r = await call('PUT', `/lists/${market}/items/${coffee}/photo`, 'not a picture', { raw: true, type: 'image/webp' });
  expect('a photo is a picture', r.status === 422, JSON.stringify(r.json));
  r = await call('DELETE', `/lists/${market}/items/${coffee}/photo`);
  expect('DELETE /lists/{id}/items/{item}/photo', r.status === 200 && r.json.photo === undefined, JSON.stringify(r.json));
  conforms('DELETE /lists/{id}/items/{item}/photo answers a ListItem', schema('ListItem'), r.json);
}

// --- More options of a to-do list and of chores: steps, rotation, stars and rewards, views, templates
{
  const me = (await call('GET', '/session')).json.person.id;
  const today = new Date().toISOString().slice(0, 10);
  r = await call('POST', '/lists', { name: 'House jobs', kind: 'chores' });
  const house = r.json.id;
  r = await call('POST', `/lists/${house}/items`, { text: 'Feed the cat', stars: 2, due: today, repeat: { rule: 'FREQ=DAILY' }, show_before: 1 });
  expect('an item with stars', r.status === 201 && r.json.stars === 2 && r.json.show_before === 1, JSON.stringify(r.json));
  const cat = r.json.id;
  r = await call('PATCH', `/lists/${house}/items/${cat}`, { step_list: [{ text: 'Food', done: true }, { text: 'Water' }] });
  expect('steps are counted', r.status === 200 && r.json.steps?.done === 1 && r.json.steps?.all === 2, JSON.stringify(r.json));
  conforms('an item with steps is a ListItemChanged', schema('ListItemChanged'), r.json);
  r = await call('GET', `/lists/${house}/items/${cat}`);
  expect('an item is read with its steps', r.json.step_list?.length === 2 && r.json.step_list[0].done === true, JSON.stringify(r.json));
  conforms('an item with its steps is a ListItemOne', schema('ListItemOne'), r.json);
  r = await call('PATCH', `/lists/${house}/items/${cat}`, { step_list: Array.from({ length: 21 }, (_, i) => ({ text: `Step ${i}` })) });
  expect('at most 20 steps', r.status === 422, JSON.stringify(r.json));
  r = await call('PATCH', `/lists/${house}/items/${cat}`, { done: true });
  expect('a tick earns the stars', r.status === 200, JSON.stringify(r.json));
  r = await call('PUT', `/lists/${house}/rewards`, { rewards: [{ name: 'Ice cream', stars: 2, icon: '🍦' }] });
  expect('PUT /lists/{id}/rewards', r.status === 200 && r.json.stars?.[me] === 2, JSON.stringify(r.json));
  conforms('PUT /lists/{id}/rewards answers a List', schema('List'), r.json);
  const ice = r.json.rewards[0].id;
  r = await call('POST', `/lists/${house}/rewards/${ice}/claim`, {});
  expect('POST /lists/{id}/rewards/{reward}/claim', r.status === 200 && r.json.claims?.length === 1, JSON.stringify(r.json));
  conforms('a claim answers a List', schema('List'), r.json);
  r = await call('POST', `/lists/${house}/rewards/${ice}/claim`, {});
  expect('one claim of a reward at a time', r.status === 409 && r.json.error.code === 'claim_waiting', JSON.stringify(r.json));
  const claim = (await call('GET', `/lists/${house}`)).json.claims[0].id;
  r = await call('POST', `/lists/${house}/claims/${claim}`, { approve: true });
  expect('POST /lists/{id}/claims/{claim}', r.status === 200 && r.json.claims === undefined && r.json.stars === undefined, JSON.stringify(r.json));
  conforms('an answered claim answers a List', schema('List'), r.json);
  r = await call('POST', `/lists/${house}/items`, { text: 'Bins out' });
  const bins = r.json.id;
  r = await call('PATCH', `/lists/${house}/items/${bins}`, { rotate: { people: [me, me], every: 'week' } });
  expect('a rotation names each person once', r.status === 422, JSON.stringify(r.json));
  r = await call('PUT', `/lists/${house}/views`, { views: [{ name: 'Mine this week', for: 'me', due: 'week', tags: ['kitchen'] }] });
  expect('PUT /lists/{id}/views', r.status === 200 && r.json.views?.[0]?.id?.startsWith('vw_'), JSON.stringify(r.json));
  conforms('PUT /lists/{id}/views answers a List', schema('List'), r.json);
  r = await call('POST', `/lists/${house}/templates`, { name: 'Weekly cleaning', items: [{ text: 'Hoover', icon: '🧹', part: 'morning', stars: 1 }, { text: 'Bathroom' }] });
  expect('POST /lists/{id}/templates', r.status === 201, JSON.stringify(r.json));
  conforms('POST /lists/{id}/templates answers a ListTemplate', schema('ListTemplate'), r.json);
  const weekly = r.json.id;
  r = await call('GET', '/lists/templates');
  conforms('GET /lists/templates', arrayOf('ListTemplateSummary'), r.json);
  r = await call('GET', `/lists/${house}/templates/${weekly}`);
  conforms('GET /lists/{id}/templates/{template}', schema('ListTemplate'), r.json);
  r = await call('PUT', `/lists/${house}/templates/${weekly}`, { name: 'Weekly clean', items: [{ text: 'Hoover' }] });
  conforms('PUT /lists/{id}/templates/{template}', schema('ListTemplate'), r.json);
  r = await call('POST', '/lists', { name: 'Holiday', kind: 'todo' });
  const holiday = r.json.id;
  r = await call('POST', `/lists/${holiday}/fill`, { list: house, template: weekly });
  expect('POST /lists/{id}/fill', r.status === 200 && r.json.items?.length === 1, JSON.stringify(r.json));
  conforms('POST /lists/{id}/fill answers a ListFilled', schema('ListFilled'), r.json);
  r = await call('POST', `/lists/${holiday}/fill`, { items: [{ text: 'Passport', important: true, tags: ['papers'] }] });
  conforms('a fill with items given', schema('ListFilled'), r.json);
  r = await call('DELETE', `/lists/${house}/templates/${weekly}`);
  expect('DELETE /lists/{id}/templates/{template}', r.status === 204, `${r.status}`);
  r = await call('GET', `/lists/${house}`);
  conforms('a list with its parts of More options', schema('List'), r.json);
}

// --- a list written out and brought in: plain text and iCalendar to-dos
{
  r = await call('POST', '/lists', { name: 'Hardware store', kind: 'shopping' });
  const store = r.json.id;
  r = await call('POST', `/lists/${store}/import`, { text: 'Dairy and eggs:\n- Milk, 2 l\n[x] Salt\n3× Screws' });
  expect('POST /lists/{id}/import (text)', r.status === 200 && r.json.added === 2 && r.json.left_out === 1, JSON.stringify(r.json));
  conforms('POST /lists/{id}/import answers ListImported', schema('ListImported'), r.json);
  r = await call('GET', `/lists/${store}/export`);
  expect('GET /lists/{id}/export (text)', r.status === 200 && (r.headers.get('content-type') ?? '').startsWith('text/plain') && String(r.json).includes('Milk, 2 l'), `${r.status} ${r.json}`);
  r = await call('GET', `/lists/${store}/export?format=ical`);
  expect('GET /lists/{id}/export (ical)', r.status === 200 && (r.headers.get('content-type') ?? '').startsWith('text/calendar') && String(r.json).includes('BEGIN:VTODO'), `${r.status}`);
  const ics = String(r.json);
  r = await call('POST', '/lists', { name: 'Errands', kind: 'todo' });
  const errands = r.json.id;
  r = await call('POST', `/lists/${errands}/import`, { text: ics });
  expect('POST /lists/{id}/import (ical)', r.status === 200 && r.json.format === 'ical' && r.json.added === 2, JSON.stringify(r.json));
  conforms('POST /lists/{id}/import (ical) answers ListImported', schema('ListImported'), r.json);
  r = await call('GET', `/lists/${store}/export?format=csv`);
  expect('an unknown format is refused', r.status === 422 && r.json.error.field === '/format', JSON.stringify(r.json));
  r = await call('POST', `/lists/${store}/import`, { text: 'x'.repeat(512 * 1024 + 1) });
  expect('a file over 512 KiB is refused', r.status === 422 && r.json.error.field === '/text', JSON.stringify(r.json));
}

// --- a calendar kept in HomeSM: events made, repeating, written out and brought in
{
  r = await call('POST', '/calendars', { name: 'Family' });
  conforms('POST /calendars', schema('Calendar'), r.json);
  const cal = r.json.id;
  const start = new Date(Date.now() + 3600_000).toISOString();
  const end = new Date(Date.now() + 7200_000).toISOString();
  r = await call('POST', `/calendars/${cal}/events`, { title: 'Dentist', starts: start, ends: end, notes: 'Bring the card' });
  conforms('POST /calendars/{id}/events', schema('CalendarEvent'), r.json);
  const dentist = r.json.id;
  // The weather at its place: none, so the home's, from the simulated module's made-up forecast.
  r = await call('GET', `/calendar/forecast?calendar=${cal}&event=${dentist}`);
  conforms('GET /calendar/forecast', schema('EventForecast'), r.json);
  expect("the weather of an event without a place is the home's", r.status === 200 && r.json.place === 'home', JSON.stringify(r.json));
  r = await call('GET', `/calendar/forecast?calendar=${cal}&event=e_none`);
  expect('an event not found has no forecast', r.status === 404 && r.json.error?.code === 'no_forecast', JSON.stringify(r.json));
  r = await call('POST', `/calendars/${cal}/events`, { title: 'Bins out', all_day: true, starts: start.slice(0, 10), repeat: 'FREQ=WEEKLY' });
  conforms('POST /calendars/{id}/events (all day, weekly)', schema('CalendarEvent'), r.json);
  r = await call('POST', `/calendars/${cal}/events`, { title: 'Never', starts: start, repeat: 'FREQ=NEVER' });
  expect('a rule not understood is refused', r.status === 422 && r.json.error.field === '/repeat', JSON.stringify(r.json));
  r = await call('PATCH', `/calendars/${cal}/events/${dentist}`, { title: 'Dentist, Dr Brown', notes: null });
  conforms('PATCH /calendars/{id}/events/{event}', schema('CalendarEvent'), r.json);
  expect('notes set to null go', r.json.notes === undefined, JSON.stringify(r.json));
  r = await call('GET', `/calendars/${cal}`);
  conforms('GET /calendars/{id}', schema('Calendar'), r.json);
  expect('a calendar lists its events', r.json.items.length === 2, JSON.stringify(r.json));
  r = await call('GET', `/calendars/${cal}/occurrences?from=${new Date().toISOString()}&to=${new Date(Date.now() + 20 * 86400_000).toISOString()}`);
  expect('a weekly event repeats', r.status === 200 && r.json.occurrences.filter((o) => o.title === 'Bins out').length >= 2, JSON.stringify(r.json));
  r = await call('PATCH', `/calendars/${cal}`, { soon: 10 });
  conforms('PATCH /calendars/{id}', schema('Calendar'), r.json);
  r = await call('GET', `/calendars/${cal}/calendar.ics`);
  expect('a calendar is written out as iCalendar', r.status === 200 && String(r.headers.get('content-type')).startsWith('text/calendar') && String(r.json).includes('BEGIN:VCALENDAR'), `${r.status}`);
  const ics = r.json;
  r = await call('POST', '/calendars', { name: 'Copy' });
  r = await call('POST', `/calendars/${r.json.id}/import`, { ics });
  expect('a calendar is brought in', r.status === 200 && r.json.added === 2, JSON.stringify(r.json));
  r = await call('GET', '/calendars');
  conforms('GET /calendars', arrayOf('Calendar'), r.json);
  r = await call('PATCH', `/calendars/${cal}`, { colour: 'teal' });
  const colourChange = r.headers.get('x-change');
  expect('PATCH /calendars/{id} names its change', !!colourChange, `${r.status}`);
  r = await call('POST', `/changes/${colourChange}/undo`);
  conforms('POST /changes/{id}/undo of calendar.changed', schema('Change'), r.json);
  r = await call('GET', `/calendars/${cal}`);
  expect('the undo takes the colour away again', r.status === 200 && r.json.colour !== 'teal', JSON.stringify(r.json));
  r = await call('PATCH', '/calendar/settings', { personal_level: 'titles' });
  const levelChange = r.headers.get('x-change');
  r = await call('POST', `/changes/${levelChange}/undo`);
  conforms('POST /changes/{id}/undo of calendar_settings.changed', schema('Change'), r.json);
  r = await call('GET', '/calendar/settings');
  expect('the undo puts the personal level back', r.json.personal_level === 'busy', JSON.stringify(r.json));
  r = await call('DELETE', `/calendars/${cal}/events/${dentist}`);
  conforms('DELETE /calendars/{id}/events/{event}', schema('CalendarRemoved'), r.json);
  r = await call('POST', `/calendars/${cal}/undo`, { undo: r.json.undo });
  conforms('POST /calendars/{id}/undo', schema('CalendarEvent'), r.json);
  expect('an undone removal brings the same event back', r.json.id === dentist && r.json.notes === undefined, JSON.stringify(r.json));
  r = await call('DELETE', `/calendars/${cal}/events/${dentist}`);
  r = await call('POST', `/calendars/${cal}/undo`, { undo: 'un_unknown0' });
  expect('an unknown undo is not_found', r.status === 404, JSON.stringify(r.json));
}

// --- chat: off until an administrator turns it on, then the home's file with an epoch, System
// and the session saying so, the people one may talk with, a shorter keeping time that waits,
// the record of changes, and off again through undo
{
  r = await call('GET', '/chat');
  conforms('GET /chat while off', schema('ChatSettings'), r.json);
  expect('chat is off until it is turned on', r.status === 200 && JSON.stringify(r.json) === '{"on":false}', JSON.stringify(r.json));
  r = await call('GET', '/chat/people');
  expect('a chat route answers chat_off while chat is off', r.status === 409 && r.json?.error?.code === 'chat_off', JSON.stringify(r.json));
  conforms('chat_off is an Error', error, r.json);
  const t = await fetch(`${api}/chat`, { headers: { Authorization: `Bearer ${tokenSecret}` } });
  expect("a tool's token is refused on chat", t.status === 403, `${t.status}`);
  r = await call('GET', '/system');
  expect('System says nothing of chat while it is off', r.json.chat === undefined, JSON.stringify(r.json));
  r = await call('PUT', '/chat', { on: true });
  conforms('PUT /chat', schema('ChatSettings'), r.json);
  expect('turning chat on gives the file an epoch', r.status === 200 && r.json.on === true && /^[a-z0-9]{16}$/.test(r.json.epoch ?? ''), JSON.stringify(r.json));
  const turnedOn = r.headers.get('x-change');
  expect('turning chat on is a change of the home', /^c_[0-9]+$/.test(turnedOn ?? ''), String(turnedOn));
  r = await call('GET', '/chat');
  conforms('GET /chat', schema('ChatSettings'), r.json);
  r = await call('GET', '/system');
  conforms('GET /system with chat on', schema('System'), r.json);
  expect('System says chat is on', r.json.chat === true, JSON.stringify(r.json));
  r = await call('GET', '/session');
  conforms('GET /session with chat on', schema('Session'), r.json);
  expect('the session says its person has chat', r.json.chat === true && typeof r.json.rights?.chat === 'object', JSON.stringify(r.json));
  r = await call('GET', '/chat/people');
  conforms('GET /chat/people', arrayOf('ChatContact'), r.json);
  expect('the guest is among the people Amy may talk with', r.status === 200 && r.json.some((c) => c.kind === 'person' && c.name === 'Guest'), JSON.stringify(r.json));
  r = await call('GET', '/people/groups');
  expect("a ready-made group shows the core's chat for it as its own", r.json.find((g) => g.preset === 'young_ones')?.rights?.chat?.level === 'full', JSON.stringify(r.json.map((g) => g.rights)));
  r = await call('PUT', '/chat', { on: true, keep: { messages: 30, people_pictures: 30, home_pictures: 30 } });
  conforms('PUT /chat with shorter keeping times', schema('ChatSettings'), r.json);
  expect('a shorter keeping time waits', typeof r.json.keep_from === 'string' && r.json.keep?.messages === 30, JSON.stringify(r.json));
  const shorter = r.headers.get('x-change');
  r = await call('PUT', '/chat', { on: true, keep: { messages: 0, people_pictures: 30, home_pictures: 30 } });
  expect('a keeping time out of its bounds is refused', r.status === 422 && r.json.error?.field === '/keep/messages', JSON.stringify(r.json));
  r = await call('GET', `/changes/${turnedOn}`);
  conforms('a change of chat', schema('Change'), r.json);
  expect('the change names chat and its versions', r.json.what === 'chat.changed' && r.json.subject?.kind === 'chat' && r.json.before?.on === false && r.json.after?.on === true, JSON.stringify(r.json));
  r = await call('POST', `/changes/${shorter}/undo`);
  conforms('undoing the keeping times', schema('Change'), r.json);
  r = await call('POST', `/changes/${turnedOn}/undo`);
  conforms('undoing the turn-on', schema('Change'), r.json);
  r = await call('GET', '/chat');
  conforms('GET /chat while off with a file kept', schema('ChatSettings'), r.json);
  expect('undoing the turn-on turns chat off and keeps the file', JSON.stringify(r.json) === '{"on":false,"kept":true}', JSON.stringify(r.json));
  r = await call('GET', '/session');
  expect('the session no longer says chat', r.json.chat === undefined, JSON.stringify(r.json));
}

// --- chat's conversations: Family, a direct conversation found again, a group run by who made
// it, the home added and taken out, the asker's alerts, leaving, a conversation one is not in,
// and only their names while chat is off
{
  const key = () => Array.from({ length: 32 }, () => Math.floor(Math.random() * 16).toString(16)).join('');
  let r = await call('PUT', '/chat', { on: true });
  expect('chat is turned on again', r.status === 200 && r.json.on === true, JSON.stringify(r.json));
  r = await call('GET', '/chat/conversations');
  conforms('GET /chat/conversations', arrayOf('ChatSummary'), r.json);
  expect('Family comes first', r.status === 200 && r.json[0]?.kind === 'home', JSON.stringify(r.json));
  expect('the overview says the home is in Family, what it hears and whether words are passed on', r.json[0]?.home === true && r.json[0]?.home_hears === 'mentions' && r.json[0]?.pass_on === false, JSON.stringify(r.json[0]));
  const family = r.json[0]?.id;
  r = await call('GET', `/chat/conversations/${family}`);
  conforms('GET /chat/conversations/{cv}', schema('ChatConversation'), r.json);
  expect('the administrators who are in Family run it', r.json.people?.some((p) => p.name === 'Amy' && p.admin === true), JSON.stringify(r.json.people));
  r = await call('GET', '/people');
  const guest = r.json.find((p) => p.name === 'Guest')?.id;
  const direct = { kind: 'direct', client_id: key(), members: [{ kind: 'person', id: guest }] };
  r = await call('POST', '/chat/conversations', direct);
  conforms('POST /chat/conversations, direct', schema('ChatConversation'), r.json);
  expect('a direct conversation is made', r.status === 201 && r.json.kind === 'direct', `${r.status} ${JSON.stringify(r.json)}`);
  const pair = r.json.id;
  r = await call('POST', '/chat/conversations', { ...direct, client_id: key() });
  expect('the direct conversation of a pair is found again', r.status === 200 && r.json.id === pair, `${r.status} ${JSON.stringify(r.json)}`);
  r = await call('POST', '/chat/conversations', { kind: 'group', client_id: 'not a key', members: [{ kind: 'person', id: guest }] });
  expect('a key of another form is refused', r.status === 422 && r.json.error?.field === '/client_id', JSON.stringify(r.json));
  r = await call('POST', '/chat/conversations', { kind: 'group', client_id: key(), name: 'Trip', members: [{ kind: 'person', id: guest }] });
  conforms('POST /chat/conversations, group', schema('ChatConversation'), r.json);
  expect('a group is run by who made it', r.status === 201 && r.json.people?.find((p) => p.name === 'Amy')?.admin === true, `${r.status} ${JSON.stringify(r.json)}`);
  const trip = r.json.id;
  r = await call('PATCH', `/chat/conversations/${trip}`, { name: 'Summer', pass_on: false });
  conforms('PATCH /chat/conversations/{cv}', schema('ChatConversation'), r.json);
  expect('who runs it names it, and the line takes a number', r.json.name === 'Summer' && r.json.seq === 1, JSON.stringify(r.json));
  r = await call('POST', `/chat/conversations/${trip}/members`, { members: [{ kind: 'home' }] });
  conforms('POST /chat/conversations/{cv}/members', schema('ChatConversation'), r.json);
  expect('the home added hears only what is said to it', r.json.home_hears === 'mentions', JSON.stringify(r.json));
  r = await call('PATCH', `/chat/conversations/${trip}`, { home_hears: 'everything' });
  expect('what the home hears is changed', r.json.home_hears === 'everything', JSON.stringify(r.json));
  r = await call('PATCH', `/chat/conversations/${trip}/mine`, { alerts: 'mentions', muted: true });
  conforms('PATCH /chat/conversations/{cv}/mine', schema('ChatMine'), r.json);
  expect('the asker mutes it for themselves', r.json.alerts === 'mentions' && r.json.muted === true, JSON.stringify(r.json));
  r = await call('DELETE', `/chat/conversations/${trip}/members?member=home`);
  conforms('DELETE /chat/conversations/{cv}/members', schema('ChatConversation'), r.json);
  expect('the home taken out', r.status === 200 && r.json.home_hears === undefined, JSON.stringify(r.json));
  r = await call('DELETE', `/chat/conversations/${family}/members?member=residents`);
  expect('residents are never taken out of Family', r.status === 422 && r.json.error?.code === 'invalid', JSON.stringify(r.json));
  r = await call('POST', `/chat/conversations/${family}/leave`);
  expect('nobody leaves Family', r.status === 409 && r.json.error?.code === 'conflict', JSON.stringify(r.json));
  conforms('a refused leave is an Error', error, r.json);
  r = await call('GET', '/chat/conversations/cv_notthere');
  expect('a conversation one is not in answers not_member', r.status === 404 && r.json.error?.code === 'not_member', JSON.stringify(r.json));
  conforms('not_member is an Error', error, r.json);
  r = await call('POST', `/chat/conversations/${trip}/leave`);
  expect('POST /chat/conversations/{cv}/leave', r.status === 204, `${r.status}`);
  r = await call('GET', `/chat/conversations/${trip}`);
  expect('who left reads nothing more of it', r.status === 404 && r.json.error?.code === 'not_member', JSON.stringify(r.json));
  const t = await fetch(`${api}/chat/conversations`, { headers: { Authorization: `Bearer ${tokenSecret}` } });
  expect("a tool's token is refused on the conversations", t.status === 403, `${t.status}`);
  r = await call('PUT', '/chat', { on: false });
  r = await call('GET', '/chat/conversations');
  conforms('GET /chat/conversations while chat is off', arrayOf('ChatSummary'), r.json);
  expect('while chat is off, only the names', r.status === 200 && r.json.length === 2 && r.json.every((c) => Object.keys(c).sort().join() === 'epoch,id,kind,name'), JSON.stringify(r.json));
  r = await call('GET', `/chat/conversations/${family}`);
  expect('a conversation answers chat_off while chat is off', r.status === 409 && r.json.error?.code === 'chat_off', JSON.stringify(r.json));
}

// --- chat's messages: written once with a key, a reply, an edit and its conflict, a reaction, a
// pin, a read mark, a page, what changed after a number, reset, one message, removing, search,
// and the overview's counts; then chat is off again
{
  const key = () => Array.from({ length: 32 }, () => Math.floor(Math.random() * 16).toString(16)).join('');
  let r = await call('PUT', '/chat', { on: true });
  r = await call('GET', '/chat/conversations');
  const family = r.json[0]?.id;
  const msgs = `/chat/conversations/${family}/messages`;
  const k = key();
  r = await call('POST', msgs, { client_id: k, parts: [{ kind: 'home' }, { kind: 'text', text: ' good night' }], waited: 'PT1M' });
  conforms('POST /chat/conversations/{cv}/messages', schema('ChatMessageAnswer'), r.json);
  expect('a message is stored', r.status === 201 && r.json.message?.parts?.[0]?.alt === '@Home' && typeof r.json.message?.written === 'string', `${r.status} ${JSON.stringify(r.json)}`);
  const first = r.json.message;
  const epoch = r.json.epoch;
  r = await call('POST', msgs, { client_id: k, parts: [{ kind: 'text', text: 'again' }] });
  expect('the same key answers the message stored', r.status === 200 && r.json.message?.id === first?.id, `${r.status} ${JSON.stringify(r.json)}`);
  r = await call('POST', msgs, { client_id: key(), parts: [{ kind: 'value', value: { number: 3 } }] });
  expect('a person writes no value', r.status === 422 && r.json.error?.field === '/parts/0/kind', JSON.stringify(r.json));
  conforms('a refused message is an Error', error, r.json);
  r = await call('POST', msgs, { client_id: key(), parts: [{ kind: 'text', text: 'Milk' }], reply_to: first?.id });
  conforms('a reply', schema('ChatMessageAnswer'), r.json);
  expect('a reply carries the first line of what it replies to', r.json.message?.reply?.line === '@Home good night', JSON.stringify(r.json));
  const milk = r.json.message;
  const one = `${msgs}/${milk?.id}`;
  r = await call('PUT', `${one}/reactions`, { emoji: '👍' });
  conforms('PUT .../reactions', schema('ChatMessageAnswer'), r.json);
  expect('a reaction is a change of the message', r.json.message?.reactions?.[0]?.emoji === '👍' && r.json.message?.rev > milk?.rev, JSON.stringify(r.json));
  r = await call('PATCH', one, { parts: [{ kind: 'text', text: 'Milk and eggs' }], wording: milk?.wording });
  conforms('PATCH .../messages/{m}', schema('ChatMessageAnswer'), r.json);
  expect('an edit after a reaction is taken', r.status === 200 && typeof r.json.message?.edited === 'string', JSON.stringify(r.json));
  r = await call('PATCH', one, { parts: [{ kind: 'text', text: 'Bread' }], wording: milk?.wording });
  expect('an edit of words changed meanwhile is a conflict with the message as it is', r.status === 409 && r.json.error?.current?.parts?.[0]?.text === 'Milk and eggs', JSON.stringify(r.json));
  conforms('a refused edit is an Error', error, r.json);
  r = await call('PUT', `${one}/pin`, { until: 'tonight' });
  conforms('PUT .../pin', schema('ChatPins'), r.json);
  expect('the pin is kept with its end and line', r.json.pins?.[0]?.line === 'Milk and eggs' && typeof r.json.pins?.[0]?.until === 'string', JSON.stringify(r.json));
  r = await call('GET', `${msgs}?limit=10`);
  conforms('GET .../messages', schema('ChatMessages'), r.json);
  expect('a page in the order of places, with the header whole', r.json.messages?.at(-1)?.id === milk?.id && r.json.conversation?.pins?.length === 1 && r.json.epoch === epoch, JSON.stringify(r.json));
  const seq = r.json.conversation?.seq;
  r = await call('GET', `${msgs}?since=${first?.place}&epoch=${epoch}`);
  conforms('GET .../messages?since=', schema('ChatMessages'), r.json);
  // The message said to the home changed too: its mark ("Home has nothing
  // for this": the home has no rules) is a change with its own number.
  expect('what changed after a number, and the highest number covered', r.json.upto === seq && r.json.more === false && r.json.messages?.length === 2 && r.json.messages?.[0]?.id === first?.id && r.json.messages?.[0]?.handled?.as === 'nothing', JSON.stringify(r.json));
  r = await call('GET', `${msgs}?since=${first?.place}&epoch=notthisepoch`);
  expect('another epoch is answered reset with the newest page', r.json.reset === true, JSON.stringify(r.json));
  r = await call('POST', `/chat/conversations/${family}/read`, { seq, epoch });
  expect('POST .../read', r.status === 204, `${r.status}`);
  r = await call('GET', `/chat/conversations/${family}`);
  expect("the asker's read mark", r.json.my_read === seq, JSON.stringify(r.json));
  r = await call('GET', '/chat/search?q=EGG');
  conforms('GET /chat/search', schema('ChatSearch'), r.json);
  expect('search finds the start of a word', r.json.results?.[0]?.id === milk?.id && r.json.results?.[0]?.conversation === family, JSON.stringify(r.json));
  expect('search names the writers of its results once', Array.isArray(r.json.people) && r.json.people.some((p) => p.id === r.json.results?.[0]?.author?.id) && new Set(r.json.people.map((p) => p.id)).size === r.json.people.length, JSON.stringify(r.json.people));
  r = await call('DELETE', `${msgs}/${first?.id}`);
  conforms('DELETE .../messages/{m}', schema('ChatMessageAnswer'), r.json);
  expect('a removed message leaves its mark', r.json.message?.removed?.by?.kind === 'person' && r.json.message?.parts === undefined, JSON.stringify(r.json));
  r = await call('GET', `${msgs}/${first?.id}`);
  conforms('GET .../messages/{m}', schema('ChatMessageAnswer'), r.json);
  r = await call('PUT', `${msgs}/${first?.id}/hidden`);
  expect('only a message of the home is removed for oneself', r.status === 422, `${r.status}`);
  r = await call('GET', '/chat/conversations');
  conforms('the overview with its counts', arrayOf('ChatSummary'), r.json);
  expect('the overview has the last line and the counts', r.json[0]?.last?.line === 'Milk and eggs' && r.json[0]?.unread === 0, JSON.stringify(r.json[0]));
  r = await call('PUT', '/chat', { on: false });
}

// --- chat's pictures: a picture and its small form uploaded as a form and taken by their first
// bytes, a message with a picture and no words, the picture served byte for byte only to members as
// a download with no stored copy, what the door refuses (bytes, pixels, location or device data,
// another type, a part missing, no form), five unused for a person, and the picture gone with its
// message; then chat is off again
{
  const key = () => Array.from({ length: 32 }, () => Math.floor(Math.random() * 16).toString(16)).join('');
  // A PNG of w×h: its structure whole, its chunks' checksums left zero (the core walks a picture's
  // structure and decodes nothing), with `extra` chunks before its data.
  const png = (w, h, extra = [], data = 5) => {
    const chunk = (type, body) => {
      const b = Buffer.alloc(12 + body.length);
      b.writeUInt32BE(body.length, 0);
      b.write(type, 4, 'latin1');
      body.copy(b, 8);
      return b;
    };
    const ihdr = Buffer.alloc(13);
    ihdr.writeUInt32BE(w, 0);
    ihdr.writeUInt32BE(h, 4);
    ihdr[8] = 8;
    ihdr[9] = 2;
    return Buffer.concat([
      Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
      chunk('IHDR', ihdr),
      ...extra.map(([t, d]) => chunk(t, Buffer.from(d))),
      chunk('IDAT', Buffer.alloc(data)),
      chunk('IEND', Buffer.alloc(0)),
    ]);
  };
  // A form as a browser sends it; the stated types and names are not what counts. A connection
  // the core closed before the whole body was sent comes back as `reset`.
  const upload = async (picture, small, who = cookie) => {
    const form = new FormData();
    if (picture) form.append('picture', new Blob([picture], { type: 'image/gif' }), 'p.gif');
    if (small) form.append('small', new Blob([small], { type: 'image/gif' }), 's.gif');
    let r;
    try {
      r = staysOut('POST /chat/pictures', await fetch(`${api}/chat/pictures`, { method: 'POST', headers: { 'X-Requested-With': 'homesm', Cookie: who }, body: form }));
    } catch (e) {
      return { status: 0, json: null, reset: `${e?.cause?.code ?? e?.code ?? e?.message ?? e}` };
    }
    const text = await r.text();
    let json = null;
    try {
      json = text ? JSON.parse(text) : null;
    } catch {
      json = text;
    }
    return { status: r.status, json };
  };
  const fetched = async (path, who = cookie) => {
    const r = staysOut(`GET ${path}`, await fetch(`${api}${path}`, { headers: { 'X-Requested-With': 'homesm', Cookie: who } }));
    return { status: r.status, headers: r.headers, bytes: Buffer.from(await r.arrayBuffer()) };
  };
  const kept = ajv.compile(fix(spec.paths['/chat/pictures'].post.responses['201'].content['application/json'].schema));
  let r = await call('PUT', '/chat', { on: true });
  const guest = (await call('GET', '/people')).json.find((p) => p.name === 'Guest')?.id;
  const g = await fetch(`${api}/session/sign-in`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'homesm' },
    body: JSON.stringify({ user: 'guest', password: 'another long password' }),
  });
  const guestCookie = (g.headers.get('set-cookie') ?? '').split(';')[0];
  expect('the guest signs in to see pictures', g.status === 200 && guestCookie !== '', `${g.status}`);
  r = await call('POST', '/chat/conversations', { kind: 'group', client_id: key(), name: 'Pictures', members: [{ kind: 'person', id: guest }] });
  const cv = r.json?.id;
  const pic = png(1600, 1200);
  const small = png(320, 240);
  r = await upload(pic, small);
  conforms('POST /chat/pictures', kept, r.json);
  expect('an upload is kept for a message to name', r.status === 201 && /^cp_/.test(r.json?.id ?? '') && r.json.width === 1600 && r.json.height === 1200, `${r.status} ${JSON.stringify(r.json)}`);
  const cp = r.json?.id;
  const msgs = `/chat/conversations/${cv}/messages`;
  r = await call('POST', msgs, { client_id: key(), parts: [], picture: cp });
  conforms('a message with a picture and no words', schema('ChatMessageAnswer'), r.json);
  const a = r.json?.message?.attachment;
  expect('a message with a picture needs no words', r.status === 201 && a?.id === cp && a?.from === 'person' && a?.small === true && a?.width === 1600, `${r.status} ${JSON.stringify(r.json)}`);
  const message = r.json?.message;
  r = await call('POST', msgs, { client_id: key(), parts: [], picture: cp });
  expect('a picture is taken into one message', r.status === 422 && r.json?.error?.field === '/picture', JSON.stringify(r.json));
  conforms('a picture already used is an Error', error, r.json);
  let p = await fetched(`/chat/pictures/${cp}`, guestCookie);
  expect('GET /chat/pictures/{cp}: the picture byte for byte, to a member', p.status === 200 && p.headers.get('content-type') === 'image/png' && p.bytes.equals(pic), `${p.status} ${p.headers.get('content-type')}`);
  expect('a picture is a download a browser never runs, with no stored copy', p.headers.get('x-content-type-options') === 'nosniff' && p.headers.get('content-security-policy') === "default-src 'none'; sandbox" && p.headers.get('cache-control') === 'private, no-store', JSON.stringify([...p.headers]));
  p = await fetched(`/chat/pictures/${cp}/small`, guestCookie);
  expect('GET /chat/pictures/{cp}/small: its small form', p.status === 200 && p.bytes.equals(small), `${p.status}`);
  p = await fetched('/chat/pictures/cp_notthere');
  expect('a picture that is not there is not found', p.status === 404, `${p.status}`);
  // What the door refuses, each with its field.
  const refused = [
    ['a picture over 512 KiB', png(10, 10, [], 520 * 1024), small, 413, 'too_large', '/picture'],
    ['a small form over 320 px', pic, png(321, 10), 413, 'too_large', '/small'],
    ['a picture over 1,600 px', png(1601, 10), small, 413, 'too_large', '/picture'],
    ['location or device data', png(10, 10, [['tEXt', 'GPS\0north']]), small, 422, 'invalid', '/picture'],
    ['another type, whatever it is named', Buffer.from('GIF89a\x01\0\x01\0\0\0\0;', 'latin1'), small, 422, 'invalid', '/picture'],
    ['a small form missing', pic, null, 422, 'invalid', '/small'],
  ];
  // Each refused once its body is read, and answered whole.
  for (const [what, picture, sm, status, code, field] of refused) {
    r = await upload(picture, sm);
    expect(`an upload with ${what} is refused`, r.status === status && r.json?.error?.code === code && r.json?.error?.field === field, `${r.status} ${r.reset ?? ''} ${JSON.stringify(r.json)}`);
    conforms(`an upload with ${what} is an Error`, error, r.json);
  }
  // A form whose announced length passes the bound is refused on its headers alone: its body is
  // not read, and the connection may close before the answer is read, which counts as the refusal.
  r = await upload(png(10, 10, [], 600 * 1024), small);
  expect('an upload announced past the bound is refused on its headers', r.reset !== undefined || (r.status === 413 && r.json?.error?.code === 'too_large'), `${r.status} ${r.reset ?? ''} ${JSON.stringify(r.json)}`);
  if (r.reset === undefined) conforms('an upload announced past the bound is an Error', error, r.json);
  r = await call('POST', '/chat/pictures', pic, { raw: true, type: 'image/png' });
  expect('an upload that is no form is refused', r.status === 422 && r.json?.error?.code === 'invalid', `${r.status} ${JSON.stringify(r.json)}`);
  // Five unused for a person.
  for (let i = 0; i < 5; i++) {
    r = await upload(png(10, 10), png(10, 10));
    expect(`unused upload ${i + 1} of 5`, r.status === 201, `${r.status} ${JSON.stringify(r.json)}`);
  }
  r = await upload(png(10, 10), png(10, 10));
  expect('a sixth unused upload is refused', r.status === 429 && r.json?.error?.code === 'limit_reached' && r.json?.error?.limit === 'chat_uploads', `${r.status} ${JSON.stringify(r.json)}`);
  conforms('chat_uploads is an Error', error, r.json);
  // Refused before its body is read, a body of 500 KiB within the bound: answered once the rest
  // is read, whole, never a reset.
  r = await upload(png(10, 10, [], 500 * 1024), small);
  expect('a sixth unused upload with a body of 500 KiB is answered whole', r.status === 429 && r.json?.error?.code === 'limit_reached' && r.json?.error?.limit === 'chat_uploads', `${r.status} ${r.reset ?? ''} ${JSON.stringify(r.json)}`);
  conforms('chat_uploads with a large body is an Error', error, r.json);
  // Not to someone who is no longer a member, and gone with its message.
  r = await call('DELETE', `/chat/conversations/${cv}/members?member=${guest}`);
  p = await fetched(`/chat/pictures/${cp}`, guestCookie);
  expect('a picture is not found for someone who is no member', p.status === 404, `${p.status}`);
  r = await call('DELETE', `${msgs}/${message?.id}`);
  expect('a removed message keeps no picture', r.status === 200 && r.json?.message?.attachment === undefined, JSON.stringify(r.json));
  p = await fetched(`/chat/pictures/${cp}`);
  expect('a picture goes with its message', p.status === 404, `${p.status}`);
  r = await call('PUT', '/chat', { on: false });
}

// --- a person's own chat settings: theirs alone, answered while chat is off, and who else set a
// person's password in the record of changes
{
  const me = (await call('GET', '/session')).json.person.id;
  let r = await call('GET', `/people/${me}/chat`);
  conforms('GET /people/{id}/chat while chat is off', schema('ChatPersonSettings'), r.json);
  expect("a person's chat settings are answered while chat is off, Bubbles left out until they choose", r.status === 200 && r.json.show_marks === true && !('view' in r.json), `${r.status} ${JSON.stringify(r.json)}`);
  r = await call('PATCH', `/people/${me}/chat`, { show_marks: false, view: 'standard', channel: null });
  conforms('PATCH /people/{id}/chat', schema('ChatPersonSettings'), r.json);
  expect('the settings changed are answered, standard once chosen', r.status === 200 && r.json.show_marks === false && r.json.view === 'standard', JSON.stringify(r.json));
  r = await call('PATCH', `/people/${me}/chat`, { view: 'cards' });
  expect('a view that is none is invalid', r.status === 422 && r.json.error?.field === '/view', JSON.stringify(r.json));
  r = await call('PATCH', `/people/${me}/chat`, { show_marks: true, view: 'bubbles' });
  expect('bubbles is the view left out', r.status === 200 && JSON.stringify(r.json) === '{"show_marks":true}', JSON.stringify(r.json));
  const guest = (await call('GET', '/people')).json.find((p) => p.name === 'Guest')?.id;
  r = await call('GET', `/people/${guest}/chat`);
  expect("no administrator reads another's chat settings", r.status === 403 && r.json.error?.code === 'forbidden', JSON.stringify(r.json));
  conforms('forbidden is an Error', error, r.json);
  const t = await fetch(`${api}/people/${me}/chat`, { headers: { Authorization: `Bearer ${tokenSecret}` } });
  expect("a tool's token is refused on a person's chat settings", t.status === 403, `${t.status}`);
  r = await call('PATCH', `/people/${guest}`, { password: 'another long password' });
  expect("an administrator sets another's password", r.status === 200, `${r.status} ${JSON.stringify(r.json)}`);
  r = await call('GET', '/changes');
  const set = r.json.entries?.find((e) => e.what === 'person.password_set');
  conforms('the password set in the record of changes', schema('Change'), set);
  expect('who set whose password is recorded', set?.by === me && set?.subject?.id === guest, JSON.stringify(set));
}

// --- erasing, while chat is off too: an erase of the home's chat asked for 7 days ahead, answered
// as it is, seen and taken back; one's own messages erased as an operation; a tool's token refused
{
  let r = await call('GET', '/chat/erase');
  conforms('GET /chat/erase', schema('ChatErase'), r.json);
  expect('no erase is coming', r.status === 200 && JSON.stringify(r.json) === '{}', JSON.stringify(r.json));
  r = await call('POST', '/chat/erase');
  conforms('POST /chat/erase', schema('ChatErase'), r.json);
  const days = (Date.parse(r.json.at) - Date.parse(r.json.asked)) / 86400000;
  expect("the home's chat is erased 7 days after it is asked for", r.status === 200 && days === 7 && /^u_/.test(r.json.by ?? ''), JSON.stringify(r.json));
  const asked = JSON.stringify(r.json);
  r = await call('POST', '/chat/erase');
  expect('an erase asked for again is answered as it is', JSON.stringify(r.json) === asked, JSON.stringify(r.json));
  r = await call('GET', '/chat/erase');
  expect('a coming erase is answered', JSON.stringify(r.json) === asked, JSON.stringify(r.json));
  r = await call('DELETE', '/chat/erase');
  conforms('DELETE /chat/erase', schema('ChatErase'), r.json);
  expect('an erase taken back', r.status === 200 && JSON.stringify(r.json) === '{}', JSON.stringify(r.json));
  r = await call('DELETE', '/chat/mine');
  conforms('DELETE /chat/mine', schema('Operation'), r.json);
  expect("erasing one's own messages is an operation", r.status === 202 && r.json.kind === 'chat_erase_mine', JSON.stringify(r.json));
  const op = r.json.id;
  for (let i = 0; i < 100 && !['done', 'failed'].includes(r.json?.state); i++) {
    await sleep(50);
    r = await call('GET', `/operations/${op}`);
  }
  conforms('the erase as an operation', schema('Operation'), r.json);
  expect("one's own messages are erased", r.json?.state === 'done' && r.json?.progress === 100, JSON.stringify(r.json));
  const t = await fetch(`${api}/chat/mine`, { method: 'DELETE', headers: { 'X-Requested-With': 'homesm', Authorization: `Bearer ${tokenSecret}` } });
  expect("a tool's token is refused on erasing", t.status === 403, `${t.status}`);
}

// --- saving, while chat is off too: a conversation and all of one's own as a ZIP made as it streams,
// its messages as ChatMessages and as text; a conversation one is not in and a tool's token refused;
// removing a person with what becomes of their messages of chat
{
  let r = await call('GET', '/chat/conversations');
  const family = r.json.find((c) => c.kind === 'home')?.id;
  const save = async (path, headers = { Cookie: cookie }) => {
    const x = await fetch(`${api}${path}`, { headers: { 'X-Requested-With': 'homesm', ...headers } });
    const bytes = Buffer.from(await x.arrayBuffer());
    return { status: x.status, type: x.headers.get('content-type'), disposition: x.headers.get('content-disposition') ?? '', cache: x.headers.get('cache-control') ?? '', bytes };
  };
  // A ZIP's entries as a program reads them, by its central directory.
  const unzip = (b) => {
    const end = b.length - 22;
    if (end < 0 || b.readUInt32LE(end) !== 0x06054b50) return null;
    let at = b.readUInt32LE(end + 16);
    const out = {};
    for (let i = 0; i < b.readUInt16LE(end + 10); i++) {
      const [size, len, local] = [b.readUInt32LE(at + 20), b.readUInt16LE(at + 28), b.readUInt32LE(at + 42)];
      const name = b.subarray(at + 46, at + 46 + len).toString('utf8');
      const data = local + 30 + b.readUInt16LE(local + 26) + b.readUInt16LE(local + 28);
      out[name] = b.subarray(data, data + size);
      at += 46 + len;
    }
    return out;
  };
  let z = await save(`/chat/conversations/${family}/export`);
  expect('GET /chat/conversations/{cv}/export is a ZIP file to save', z.status === 200 && z.type === 'application/zip' && z.disposition.startsWith('attachment; filename="homesm-chat-') && z.cache === 'private, no-store', `${z.status} ${z.type} ${z.disposition} ${z.cache}`);
  const files = unzip(z.bytes) ?? {};
  const json = Object.keys(files).find((n) => n.endsWith('/messages.json'));
  const text = Object.keys(files).find((n) => n.endsWith('/messages.txt'));
  expect('it holds the conversation once as JSON and once as text', json && text && json.split('/')[0] === text.split('/')[0], JSON.stringify(Object.keys(files)));
  const saved = json ? JSON.parse(files[json].toString('utf8')) : null;
  conforms('its messages.json', schema('ChatMessages'), saved);
  expect('its messages are the conversation’s', saved?.conversation?.id === family && saved?.more === false, JSON.stringify(saved)?.slice(0, 300));
  z = await save('/chat/export');
  expect('GET /chat/export is one ZIP file of all of one’s own', z.status === 200 && z.type === 'application/zip' && unzip(z.bytes) !== null, `${z.status} ${z.type}`);
  r = await call('GET', '/chat/conversations/cv_notthere/export');
  expect('a conversation one is not in is not saved', r.status === 404 && r.json?.error?.code === 'not_member', JSON.stringify(r.json));
  conforms('not_member is an Error', error, r.json);
  z = await save('/chat/export', { Authorization: `Bearer ${tokenSecret}` });
  expect("a tool's token is refused on saving", z.status === 403, `${z.status}`);
  for (const path of [`/chat/conversations/${family}/export`, '/chat/export']) {
    for (const q of ['?panel=pn_kitchen', '?panel=']) {
      r = await call('GET', `${path}${q}`);
      expect(`nothing is saved at a wall panel: GET ${path}${q}`, r.status === 403 && r.json?.error?.code === 'forbidden', `${r.status} ${JSON.stringify(r.json)}`);
      conforms('the refusal is an Error', error, r.json);
    }
  }
  r = await call('POST', '/people', { name: 'Leaving', user: 'leaving', password: 'another long password', rights: { home: 'none' } });
  expect('someone to remove', r.status === 201, JSON.stringify(r.json));
  const leaving = r.json.id;
  r = await call('DELETE', `/people/${leaving}?chat_messages=both`);
  expect('what becomes of their messages is stay or go', r.status === 422 && r.json?.error?.field === '/chat_messages', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  r = await call('DELETE', `/people/${leaving}?chat_messages=go`);
  expect('DELETE /people/{id} with their messages going', r.status === 204, `${r.status} ${JSON.stringify(r.json)}`);
}

// --- chat on the event connection: the topics chats, chat_count and chat:<cv> with their states,
// a message as a change with its number, the overview and the badge, an alert on every connection of
// the person, a writing mark, a read mark and the clear it brings, a page in panel mode with no
// alert, overview, count or read mark and a panel of no home refused, being out, and a tool's token
// refused; then chat is off again
{
  const key = () => Array.from({ length: 32 }, () => Math.floor(Math.random() * 16).toString(16)).join('');
  let r = await call('PUT', '/chat', { on: true });
  const guest = (await call('GET', '/people')).json.find((p) => p.name === 'Guest')?.id;
  const g = await fetch(`${api}/session/sign-in`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'homesm' },
    body: JSON.stringify({ user: 'guest', password: 'another long password' }),
  });
  const guestCookie = (g.headers.get('set-cookie') ?? '').split(';')[0];
  expect('the guest signs in beside Amy', g.status === 200 && guestCookie !== '', `${g.status}`);
  r = await call('POST', '/chat/conversations', { kind: 'group', client_id: key(), name: 'Live', members: [{ kind: 'person', id: guest }] });
  const cv = r.json.id;
  const topic = `chat:${cv}`;
  const open = (headers, topics, query = '') =>
    new Promise((resolve) => {
      const box = { got: [] };
      box.ws = new WebSocket(`${base.replace(/^http/, 'ws')}/ws/v1/events${query}`, { headers });
      box.ws.onmessage = (e) => box.got.push(JSON.parse(e.data));
      box.ws.onopen = () => {
        box.ws.send(JSON.stringify({ op: 'sub', topics }));
        resolve(box);
      };
    });
  const wait = async (box, f, ms = 4000) => {
    const t0 = Date.now();
    while (Date.now() - t0 < ms) {
      const v = box.got.find(f);
      if (v) return v;
      await sleep(50);
    }
    return undefined;
  };
  const state = (t) => (e) => e.type === 'state' && e.topic === t;
  r = await call('POST', '/panels', { name: 'Kitchen wall' });
  const wallPanel = r.json?.id;
  const amy = await open({ Cookie: cookie }, [topic]);
  const page = await open({ Cookie: guestCookie }, [topic, 'chats', 'chat_count']);
  const phone = await open({ Cookie: guestCookie }, ['chats']);
  const wall = await open({ Cookie: guestCookie }, [topic, 'chats', 'chat_count'], `?panel=${wallPanel}`);
  const wrong = await open({ Cookie: guestCookie }, [topic], '?panel=pn_nosuch');
  conforms('the state of chat:<cv> at a wall panel', schema('ChatMessages'), (await wait(wall, state(topic)))?.data);
  const noOverview = await wait(wall, (e) => e.type === 'error' && e.topic === 'chats');
  const noCount = await wait(wall, (e) => e.type === 'error' && e.topic === 'chat_count');
  expect('a page in panel mode follows no overview and no count', noOverview?.error?.code === 'forbidden' && noCount?.error?.code === 'forbidden', JSON.stringify(wall.got));
  const wrongPanel = await wait(wrong, (e) => e.type === 'error' && e.topic === topic);
  expect('a panel of no home of the person reaches no topic of chat', wrongPanel?.error?.code === 'invalid', JSON.stringify(wrong.got));
  const st = await wait(page, state(topic));
  conforms('the state of chat:<cv>', schema('ChatMessages'), st?.data);
  conforms('the state of chats', schema('ChatOverview'), (await wait(page, state('chats')))?.data);
  conforms('the state of chat_count', schema('ChatCount'), (await wait(page, state('chat_count')))?.data);
  await wait(phone, state('chats'));
  await wait(amy, state(topic));
  r = await call('POST', `/chat/conversations/${cv}/messages`, { client_id: key(), parts: [{ kind: 'text', text: 'On the way' }] });
  const m = r.json.message;
  const epoch = r.json.epoch;
  const ch = await wait(page, (e) => e.type === 'changed' && e.topic === topic && e.data?.message?.id === m?.id);
  conforms('a change on chat:<cv>', schema('ChatChange'), ch?.data);
  expect('a message comes as a change with its number and the epoch', ch?.data?.seq === m?.rev && ch?.data?.epoch === epoch, JSON.stringify(ch));
  const sum = await wait(page, (e) => e.type === 'changed' && e.topic === 'chats' && e.data?.id === cv);
  conforms('a change on chats', schema('ChatSummary'), sum?.data);
  expect('the overview counts it unread', sum?.data?.unread === 1 && sum?.data?.last?.line === 'On the way', JSON.stringify(sum));
  const cnt = await wait(page, (e) => e.type === 'changed' && e.topic === 'chat_count');
  conforms('a change on chat_count', schema('ChatCount'), cnt?.data);
  const al = await wait(phone, (e) => e.type === 'chat_alert');
  conforms('chat_alert', schema('ChatAlert'), al?.data);
  expect('an alert names the home and carries the words', al?.data?.text === 'On the way' && al?.data?.why === 'all' && al?.data?.name === 'Live', JSON.stringify(al));
  const alOpen = await wait(page, (e) => e.type === 'chat_alert');
  expect('the alert reaches every connection of the person, the page that holds the conversation too', alOpen?.data?.message === m?.id, JSON.stringify(page.got.map((e) => e.type)));
  await wait(wall, (e) => e.type === 'changed' && e.topic === topic && e.data?.message?.id === m?.id);
  expect('no alert to a page in panel mode', !wall.got.some((e) => e.type === 'chat_alert'), JSON.stringify(wall.got.map((e) => e.type)));
  const rdWall = await fetch(`${api}/chat/conversations/${cv}/read?panel=${wallPanel}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'homesm', Cookie: guestCookie },
    body: JSON.stringify({ seq: m?.rev, epoch }),
  });
  const rdWallBody = await rdWall.json().catch(() => null);
  conforms('a read mark at a wall panel refused', error, rdWallBody);
  expect('a page in panel mode moves no read mark', rdWall.status === 403 && rdWallBody?.error?.code === 'forbidden', `${rdWall.status} ${JSON.stringify(rdWallBody)}`);
  amy.ws.send(JSON.stringify({ op: 'typing', conversation: cv }));
  const ty = await wait(page, (e) => e.type === 'typing');
  conforms('typing', schema('ChatTyping'), ty?.data);
  const rd0 = await fetch(`${api}/chat/conversations/${cv}/read`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'homesm', Cookie: guestCookie },
    body: JSON.stringify({ seq: m?.rev, epoch }),
  });
  expect("the guest's read mark", rd0.status === 204, `${rd0.status}`);
  const rd = await wait(amy, (e) => e.type === 'read');
  conforms('read', schema('ChatRead'), rd?.data);
  const cl = await wait(phone, (e) => e.type === 'chat_clear');
  conforms('chat_clear', schema('ChatClear'), cl?.data);
  expect('the clear settles the alerts up to the mark', cl?.data?.up_to === m?.rev && cl?.data?.conversation === cv, JSON.stringify(cl));
  r = await call('DELETE', `/chat/conversations/${cv}/members?member=${guest}`);
  const out = await wait(page, (e) => e.type === 'changed' && e.topic === topic && e.data?.out === true);
  conforms('being out', schema('ChatChange'), out?.data);
  expect('being out is the last thing on the topic', out !== undefined, JSON.stringify(page.got.slice(-4)));
  const tool = await open({ Authorization: `Bearer ${tokenSecret}` }, [topic, 'chats']);
  const refused = await wait(tool, (e) => e.type === 'error' && e.topic === 'chats');
  expect("a tool's token is forbidden on chat's topics", refused?.error?.code === 'forbidden', JSON.stringify(tool.got));
  expect('no clear to a page in panel mode', !wall.got.some((e) => e.type === 'chat_clear'), JSON.stringify(wall.got.map((e) => e.type)));
  for (const b of [amy, page, phone, tool, wall, wrong]) b.ws.close();
  r = await call('DELETE', `/panels/${wallPanel}`);
  r = await call('PUT', '/chat', { on: false });
}

// --- the event connection
const events = await new Promise((resolve) => {
  const got = [];
  const ws = new WebSocket(`${base.replace(/^http/, 'ws')}/ws/v1/events`, { headers: { Cookie: cookie } });
  ws.onopen = async () => {
    ws.send(JSON.stringify({ op: 'sub', topics: ['devices', `values:${lamp.id}`, 'operations'] }));
    await sleep(300);
    await call('POST', `/devices/${lamp.id}/command`, { part: 'main', capability: 'onoff', command: 'toggle' });
  };
  ws.onmessage = (e) => got.push(JSON.parse(e.data));
  setTimeout(() => {
    ws.close();
    resolve(got);
  }, 1500);
});
expect('the event connection sends the state of each topic', events.filter((e) => e.type === 'state').length === 3, JSON.stringify(events.map((e) => e.type)));
const changed = events.find((e) => e.type === 'changed' && e.topic === `values:${lamp.id}`);
expect('a change arrives on the value topic', !!changed);
if (changed) conforms('changed values are Readings', arrayOf('Reading'), changed.data);
const opEvent = events.find((e) => e.type === 'operation');
expect('the operation arrives', !!opEvent);
if (opEvent) conforms('an operation event is an Operation', schema('Operation'), opEvent.data);

// --- firmware updates: the simulated home's looked for, one installed with its progress on the
// event connection, one that fails, one stopped (docs/contracts/api.md, "Firmware updates")
{
  const summary = schema('FirmwareSummary');
  const device = schema('Device');
  r = await call('GET', '/firmware');
  conforms('GET /firmware', summary, r.json);
  expect('the simulated module updates firmware', r.json.modules?.includes('sim') && r.json.updates.length === 0, JSON.stringify(r.json));
  r = await call('GET', '/devices');
  const by = (m) => r.json.find((d) => d.module === 'sim' && d.module_device === m);
  const [fwLamp, kettle, motion] = [by('hall_lamp'), by('kitchen_kettle'), by('hall_motion')];
  expect('a device that can be updated says what it runs', fwLamp?.firmware && fwLamp.versions?.software === '1.2.3' && !fwLamp.firmware.update, JSON.stringify(fwLamp));
  expect('a device that cannot has no firmware', !by('living_ceiling')?.firmware, JSON.stringify(by('living_ceiling')));
  r = await call('POST', `/devices/${fwLamp.id}/firmware/update`, { version: '1.3.0' });
  expect('an update nobody found yet is refused', r.status === 409 && r.json.error?.code === 'conflict', JSON.stringify(r.json));
  conforms('409 has the error shape', error, r.json);
  r = await call('POST', '/firmware/check');
  expect('POST /firmware/check', r.status === 202 && r.json.kind === 'firmware_check', JSON.stringify(r.json));
  conforms('a check answers an Operation', schema('Operation'), r.json);
  const check = r.json.id;
  r = await call('POST', `/devices/${fwLamp.id}/firmware/check`);
  expect('a check of every device covers one device', r.status === 202 && r.json.id === check, JSON.stringify(r.json));
  for (let i = 0; i < 40; i++) {
    r = await call('GET', `/operations/${check}`);
    if (r.json.ended) break;
    await sleep(200);
  }
  expect('the check ends done', r.json.state === 'done' && r.json.progress === 100, JSON.stringify(r.json));
  r = await call('GET', '/firmware');
  conforms('GET /firmware after a check', summary, r.json);
  expect('the check found three updates', [fwLamp, kettle, motion].every((d) => r.json.updates.includes(d.id)) && r.json.checked, JSON.stringify(r.json));
  r = await call('GET', `/devices/${fwLamp.id}`);
  conforms('a device with an update', device, r.json);
  const offer = r.json.firmware?.update;
  expect('the update says what it is', offer?.version === '1.3.0' && offer.duration === 'PT25S' && offer.keep_powered === true && offer.size > 0 && r.json.firmware.checked_at, JSON.stringify(r.json.firmware));
  r = await call('POST', `/devices/${fwLamp.id}/firmware/update`, { version: '9.9.9' });
  expect('another version than the one offered is refused', r.status === 409, JSON.stringify(r.json));
  r = await call('POST', `/devices/${fwLamp.id}/firmware/update`, {});
  expect('an update names its version', r.status === 422, JSON.stringify(r.json));
  // Two at once, followed on the event connection: the lamp's works, the kettle's fails.
  const answers = [];
  const got = await new Promise((resolve) => {
    const seen = [];
    const ws = new WebSocket(`${base.replace(/^http/, 'ws')}/ws/v1/events`, { headers: { Cookie: cookie } });
    const end = () => {
      ws.close();
      resolve(seen);
    };
    const timer = setTimeout(end, 45_000);
    ws.onopen = async () => {
      ws.send(JSON.stringify({ op: 'sub', topics: ['devices', 'operations', 'activity'] }));
      await sleep(300);
      answers.push(await call('POST', `/devices/${fwLamp.id}/firmware/update`, { version: '1.3.0' }));
      answers.push(await call('POST', `/devices/${kettle.id}/firmware/update`, { version: '1.1.0' }));
      answers.push(await call('POST', `/devices/${fwLamp.id}/firmware/update`, { version: '1.3.0' }));
    };
    ws.onmessage = (e) => {
      const m = JSON.parse(e.data);
      seen.push(m);
      const last = (id) =>
        seen.some((x) => x.type === 'changed' && x.topic === 'devices' && x.data.some((d) => d.id === id && d.firmware?.last));
      if (last(fwLamp.id) && last(kettle.id)) {
        clearTimeout(timer);
        setTimeout(end, 300);
      }
    };
  });
  expect('an update starts', answers[0]?.status === 202 && answers[0].json.kind === 'firmware_update', JSON.stringify(answers[0]?.json));
  if (answers[0]?.json) conforms('an update answers an Operation', schema('Operation'), answers[0].json);
  expect('a second update of the same device is refused', answers[2]?.status === 409, JSON.stringify(answers[2]?.json));
  const lampStates = got
    .filter((m) => m.type === 'changed' && m.topic === 'devices')
    .flatMap((m) => m.data)
    .filter((d) => d.id === fwLamp.id);
  conformsEach('a device while it updates', device, lampStates);
  expect(
    'everyone who sees it sees the progress',
    lampStates.some((d) => d.firmware?.updating?.state === 'running' && d.firmware.updating.progress > 0 && d.firmware.updating.progress < 100),
    JSON.stringify(lampStates.map((d) => d.firmware)),
  );
  const ops = got.filter((m) => m.type === 'operation').map((m) => m.data);
  conformsEach('an update on the operation topic', schema('Operation'), ops);
  expect('the person who started it sees its operation end', ops.some((o) => o.id === answers[0]?.json?.id && o.state === 'done'), JSON.stringify(ops.map((o) => [o.kind, o.state])));
  r = await call('GET', `/devices/${fwLamp.id}`);
  expect('the lamp runs its new firmware', r.json.versions?.software === '1.3.0' && r.json.firmware?.last?.state === 'done' && r.json.firmware.last.from === '1.2.3' && !r.json.firmware.update, JSON.stringify(r.json.firmware));
  r = await call('GET', `/devices/${kettle.id}`);
  conforms('a device whose update failed', device, r.json);
  expect('the kettle keeps its firmware and the offer', r.json.versions?.software === '1.0.4' && r.json.firmware?.last?.state === 'failed' && r.json.firmware.last.error && r.json.firmware.update?.version === '1.1.0', JSON.stringify(r.json.firmware));
  r = await call('GET', `/history/activity?device=${fwLamp.id}&limit=50`);
  const entry = r.json.entries?.find((a) => a.what === 'firmware');
  expect('the update is in the activity log', entry?.data?.state === 'done' && entry.outcome === 'confirmed' && entry.value === '1.3.0', JSON.stringify(entry));
  if (entry) conforms('a firmware activity entry', schema('Activity'), entry);
  // A sleeping device waits to wake up, and is stopped meanwhile.
  r = await call('POST', `/devices/${motion.id}/firmware/update`, { version: '2.1.0' });
  expect('a sleeping device updates later', r.status === 202, JSON.stringify(r.json));
  const waiting = r.json.id;
  await sleep(500);
  r = await call('GET', `/devices/${motion.id}`);
  expect('it waits for the device to wake up', r.json.firmware?.updating?.state === 'queued', JSON.stringify(r.json.firmware));
  r = await call('POST', `/operations/${waiting}/cancel`);
  expect('a waiting update is stopped', r.status === 204, JSON.stringify(r.json));
  r = await call('GET', `/devices/${motion.id}`);
  expect('it says it was stopped', r.json.firmware?.last?.state === 'cancelled' && !r.json.firmware.updating, JSON.stringify(r.json.firmware));
  r = await call('GET', '/firmware');
  conforms('GET /firmware at the end', summary, r.json);
  expect('two updates are left to install', r.json.updates.length === 2 && r.json.updating.length === 0, JSON.stringify(r.json));
}

// --- a form's text of several lines (format multiline, docs/contracts/module-protocol.md, "Steps"):
// the core passes it as any string, its line ends as sent, and the module counts its length in
// Unicode characters, so that 4,096 characters beyond the first plane (8,192 UTF-16 units) are allowed
{
  const step = ajv.getSchema('https://home-sm.com/contracts/module-protocol.schema.json#/$defs/setup_step');
  const lines = async (text) => {
    let s = await call('POST', '/modules/sim/setup', { flow: 'lines' });
    conforms('the form with a text of several lines', step, s.json);
    const field = s.json.step?.form?.properties?.text;
    expect('its field is multiline, of at most 4,096 characters', field?.format === 'multiline' && field.maxLength === 4096, JSON.stringify(s.json.step));
    s = await call('POST', `/setup/${s.json.flow_id}/step`, { input: { text } });
    conforms('the answer to a text of several lines', step, s.json);
    return s.json.step;
  };
  let s = await lines('[Interface]\r\nAddress = 10.8.0.2/24\n\n[Peer]\n');
  expect('its line ends arrive as sent', s?.kind === 'done' && s.text === '4 lines and 43 characters, with the line ends CRLF and LF.', JSON.stringify(s));
  s = await lines('😀'.repeat(4095) + '\n');
  expect('4,096 characters arrive, counted as characters', s?.kind === 'done' && s.text === '1 line and 4096 characters, with the line ends LF.', JSON.stringify(s));
  s = await lines('😀'.repeat(4096) + '\n');
  expect('one more is refused with the same form', s?.kind === 'form' && /longer than 4,096/.test(s.text ?? ''), JSON.stringify(s));
  s = await lines('[Interface] Address = 10.8.0.2/24');
  expect('a text that lost its line ends is answered with a sentence', s?.kind === 'form' && /line ends were lost/.test(s.text ?? ''), JSON.stringify(s));
}

// --- firmware too old: a device found that cannot be added, and one made too old by the faults
// flow, shown with its values unavailable, its commands refused and listed in the summary, used
// again once new enough (docs/contracts/api.md, "Firmware too old")
{
  const step = ajv.getSchema('https://home-sm.com/contracts/module-protocol.schema.json#/$defs/setup_step');
  r = await call('POST', '/modules/sim/setup', { flow: 'lan' });
  conforms('the search of the home network', step, r.json);
  const found = r.json.step?.choices?.find((c) => c.firmware_required);
  expect('a device found too old says what it needs and runs', found?.firmware_required?.version === 'v2.0.0' && found.firmware_required.installed === 'v1.4.2', JSON.stringify(r.json.step));
  r = await call('POST', `/setup/${r.json.flow_id}/step`, { input: { choice: found?.id } });
  conforms('the answer to choosing it anyway', step, r.json);
  expect('choosing it anyway is an error step that names it', r.json.step?.kind === 'error' && r.json.step.firmware_required?.name === found?.title && !!r.json.step.firmware_required.model, JSON.stringify(r.json));
  const fault = async (choice, device) => {
    let f = await call('POST', '/modules/sim/setup', { flow: 'faults' });
    f = await call('POST', `/setup/${f.json.flow_id}/step`, { input: { choice } });
    return call('POST', `/setup/${f.json.flow_id}/step`, { input: { choice: device } });
  };
  const strip = devices.find((d) => d.module === 'sim' && d.module_device === 'living_strip');
  expect('the demo home has its LED strip', !!strip);
  const until = async (done) => {
    for (let i = 0; i < 25; i++) {
      r = await call('GET', `/devices/${strip.id}`);
      if (done(r.json)) return true;
      await sleep(200);
    }
    return false;
  };
  // Its name as it is now: an earlier check renames the first dimmable lamp, which may be this one.
  const nameBefore = (await call('GET', `/devices/${strip.id}`)).json.name;
  r = await fault('too_old', strip.module_device);
  expect('the faults flow makes its firmware too old', r.json.step?.kind === 'done', JSON.stringify(r.json));
  expect('it carries firmware_required', await until((d) => d.firmware_required?.version === 'v2.0.0'), JSON.stringify(r.json));
  conforms('a device too old', schema('Device'), r.json);
  expect('it keeps its id and name', r.json.id === strip.id && r.json.name === nameBefore, JSON.stringify(r.json));
  r = await call('GET', `/devices/${strip.id}/values`);
  expect('its values are unavailable', r.json.length > 0 && r.json.every((v) => v.quality === 'unavailable'), JSON.stringify(r.json));
  r = await call('POST', `/devices/${strip.id}/command`, { part: 'main', capability: 'onoff', command: 'turn_on' });
  expect('a command to it is refused', r.status === 409 && r.json.error?.code === 'firmware_too_old', JSON.stringify(r.json));
  conforms('409 firmware_too_old has the error shape', error, r.json);
  r = await call('GET', '/firmware');
  conforms('GET /firmware with a device too old', schema('FirmwareSummary'), r.json);
  expect('the summary lists it as too old', r.json.too_old?.includes(strip.id), JSON.stringify(r.json));
  r = await fault('new_enough', strip.module_device);
  expect('the faults flow makes it new enough', r.json.step?.kind === 'done', JSON.stringify(r.json));
  expect('it no longer carries firmware_required', await until((d) => !d.firmware_required), JSON.stringify(r.json));
  r = await call('POST', `/devices/${strip.id}/command`, { part: 'main', capability: 'onoff', command: 'turn_on' });
  expect('and is commanded again', r.status === 202, JSON.stringify(r.json));
  r = await call('GET', '/firmware');
  expect('the summary no longer lists it', !r.json.too_old?.includes(strip.id), JSON.stringify(r.json));
}

// --- HomeSM's own update: what runs, why nothing is offered, the channel, what is refused. The
// core of this check is started with no address for its updates (tools/api-contract.sh), so it
// never looks and nothing is fetched here (docs/contracts/api.md, "Updates of HomeSM itself")
{
  const update = schema('Update');
  r = await call('GET', '/system/update');
  conforms('GET /system/update', update, r.json);
  expect('the update says what runs and starts on stable', r.status === 200 && r.json.channel === 'stable' && !r.json.install, JSON.stringify(r.json));
  const off = r.json.problem?.code === 'off';
  if (off) expect('a home started with no address for its updates offers nothing and never looks', !r.json.available && !r.json.next_check && !r.json.checked, JSON.stringify(r.json));
  if (off) {
    r = await call('POST', '/system/update/check');
    conforms('POST /system/update/check', update, r.json);
    expect('looking without an address says why nothing is offered', r.status === 200 && r.json.problem?.code === 'off', JSON.stringify(r.json));
  }
  r = await call('PATCH', '/system/update', { channel: 'beta' });
  conforms('PATCH /system/update', update, r.json);
  expect('another channel is chosen', r.status === 200 && r.json.channel === 'beta', JSON.stringify(r.json));
  r = await call('PATCH', '/system/update', { channel: 'stable' });
  expect('and stable again', r.status === 200 && r.json.channel === 'stable', JSON.stringify(r.json));
  expect('HomeSM looks by itself until it is turned off', r.json.automatic === true, JSON.stringify(r.json));
  r = await call('PATCH', '/system/update', { automatic: false });
  conforms('PATCH /system/update', update, r.json);
  expect('the look by itself is turned off', r.status === 200 && r.json.automatic === false && !r.json.next_check && r.json.channel === 'stable', JSON.stringify(r.json));
  r = await call('PATCH', '/system/update', { automatic: true });
  expect('and on again', r.status === 200 && r.json.automatic === true, JSON.stringify(r.json));
  r = await call('PATCH', '/system/update', {});
  expect('a change of nothing is refused', r.status === 422, JSON.stringify(r.json));
  conforms('422 has the error shape', error, r.json);
  r = await call('PATCH', '/system/update', { channel: 'nightly' });
  expect('an unknown channel is refused', r.status === 422, JSON.stringify(r.json));
  r = await call('POST', '/system/update/install', { version: '99.0.0', build: '0000000' });
  expect('a version that is not on offer is not installed', r.status === 409 && r.json.error?.code === 'conflict', JSON.stringify(r.json));
  conforms('409 has the error shape', error, r.json);
}

// --- the home screen: layers of format 2, one of format 1 converted, cards of every type, bad ones refused, undo
{
  const screen = schema('Screen');
  const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  r = await call('GET', '/system/screen');
  conforms('GET /system/screen', screen, r.json);
  // A device in a place now, to hide there.
  r = await call('GET', '/devices');
  const placed = (r.json ?? []).find((d) => d.place && d.id !== lamp.id && !d.hidden && !d.part_of) ?? sensor;
  const old = {
    format: 1,
    favourites: [{ device: lamp.id }],
    room_order: ['p_kitchen', 'p_hall'],
    rooms: { p_hall: { order: [{ device: lamp.id }] }, [placed.place]: { hidden: [{ device: placed.id }] } },
    pages: [{ id: 'bedtime', name: 'Bedtime', tiles: [{ device: lamp.id }] }],
  };
  r = await call('PUT', '/people/u_amy/screen', old);
  expect('PUT /people/{id}/screen takes an arrangement of format 1, as a layer of format 2', r.status === 200 && r.json?.format === 2, JSON.stringify(r.json));
  conforms('PUT /people/{id}/screen answers a Screen', screen, r.json);
  const converted = r.json;
  expect(
    'the converted layer keeps the favourites, the hidden tile and the page',
    same(converted?.favourites, [lamp.id]) && converted?.places?.[placed.place]?.hide?.includes(placed.id) && converted?.pages?.[0]?.id === 'bedtime' && converted.pages[0].add?.length === 1,
    JSON.stringify({ placed: [placed.id, placed.place], converted }),
  );
  r = await call('GET', '/people/u_amy/screen');
  conforms('GET /people/{id}/screen', screen, r.json?.screen);
  conformsEach('GET /people/{id}/screen: a layer below', screen, (r.json?.layers ?? []).map((l) => l.screen));
  expect('the layer reads back as kept, with the home’s below it', r.json?.own === true && same(r.json.screen, converted) && r.json.layers?.[0]?.owner === 'home', JSON.stringify(r.json));
  const v = (capability, value) => ({ capability, value });
  // A picture for a page's background and a card, and a card someone made.
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', 'base64');
  r = await call('POST', '/screen/pictures', png, { raw: true, type: 'image/png' });
  expect('POST /screen/pictures', r.status === 201 && /^pic_[0-9a-z]{16}$/.test(r.json?.picture ?? ''), `${r.status} ${JSON.stringify(r.json)}`);
  const picture = r.json?.picture;
  r = await fetch(`${api}/screen/pictures/${picture}`, { headers: { Cookie: cookie } });
  staysOut('GET /screen/pictures/{picture}', r);
  expect('GET /screen/pictures/{picture} answers it as it was sent', r.status === 200 && r.headers.get('content-type') === 'image/png' && Buffer.from(await r.arrayBuffer()).equals(png), `${r.status}`);
  r = await call('POST', '/screen/pictures', '<svg xmlns="http://www.w3.org/2000/svg"/>', { raw: true, type: 'image/svg+xml' });
  expect('a drawing that may hold a script is no picture', r.status === 422, `${r.status} ${JSON.stringify(r.json)}`);
  const starter = readFileSync(new URL('../../ui/src/pages/settings/starter.card.html', import.meta.url), 'utf8');
  r = await call('POST', '/cards', starter, { raw: true, type: 'text/html' });
  expect('POST /cards takes the starter card', r.status === 200 && r.json?.item === 'my_home.my_first_card' && r.json.own === true, `${r.status} ${JSON.stringify(r.json)}`);
  conforms('POST /cards answers a MadeCard', schema('MadeCard'), r.json);
  const made = r.json;
  r = await call('GET', '/cards');
  conforms('GET /cards', arrayOf('MadeCard'), r.json);
  expect('the card added is in the list', r.json?.length === 1 && same(r.json[0], made), JSON.stringify(r.json));
  r = await call('GET', `/cards/${made?.item}/${made?.address}`);
  expect('GET /cards/{item}/{version} answers its page, held to load and send nothing', r.status === 200 && /default-src 'none'/.test(r.headers.get('content-security-policy') ?? '') && /sandbox/.test(r.headers.get('content-security-policy') ?? ''), `${r.status} ${r.headers.get('content-security-policy')}`);
  r = await call('POST', '/cards', '<!doctype html><p>No card.</p>', { raw: true, type: 'text/html' });
  expect('a page that is no card is refused', r.status === 422 && r.json?.error?.code === 'invalid', `${r.status} ${JSON.stringify(r.json)}`);
  conforms('a page that is no card is refused: the refusal is an Error', error, r.json);
  // Pages made by others come from the marketplace: none is here. One made of a page is checked for sharing.
  r = await call('GET', '/pages');
  conforms('GET /pages', arrayOf('SharedPage'), r.json);
  expect('no page made by others is here', same(r.json, []), JSON.stringify(r.json));
  const garden = readFileSync(new URL('../../contracts/examples/pages/garden.page.json', import.meta.url), 'utf8');
  r = await call('POST', '/marketplace/share', { kind: 'page', document: garden });
  conforms('POST /marketplace/share with a page answers a MarketShare', schema('MarketShare'), r.json);
  expect('a page is checked and laid out for sharing', r.status === 200 && same(r.json?.refused, []) && r.json?.file?.name === 'garden.page.json' && same(JSON.parse(r.json.file.text), JSON.parse(garden)), `${r.status} ${JSON.stringify(r.json)}`);
  const cards = [
    { type: 'text', size: 'full', options: { text: 'Hall', style: 'heading' } },
    { type: 'web', size: 'large', options: { url: 'https://example.org/' } },
    {
      type: 'picture',
      size: 'full',
      options: {
        picture,
        items: [
          { x: 12.5, y: 80, device: lamp.id, name: 'Hall light', icon: 'star' },
          { x: 50, y: 50, device: sensor.id, part: 'main', ...v('temperature_measurement', 'temperature') },
          { x: 90, y: 10, name: 'Bedtime', tap: { action: 'page', page: 'bedtime' } },
        ],
      },
    },
    { type: 'marketplace', size: 'wide', options: { item: 'my_home.my_first_card', devices: { room: [{ device: sensor.id }], lamp: [{ device: lamp.id }] }, settings: { words: 'Hall' } } },
    { type: 'room', options: { show: ['temperature', 'humidity', 'lights', 'open'] } },
    { type: 'group', place: 'p_hall', options: { kind: 'light' } },
    { type: 'graph', device: sensor.id, part: 'main', options: { ...v('temperature_measurement', 'temperature'), period: 'P3D' } },
    { type: 'gauge', size: 'small', device: sensor.id, part: 'main', options: { ...v('humidity_measurement', 'humidity'), min: 0, max: 100 } },
    { type: 'forecast', size: 'large', device: 'd_weather', options: { view: 'days', count: 5 } },
    { type: 'button', name: 'Good morning', options: { routine: 'good_morning' } },
    { type: 'media', device: 'd_speaker', options: { volume: true } },
    { type: 'thermostat', device: 'd_radiator', options: { modes: false } },
    { type: 'list', size: 'large', device: 'd_shopping', options: { items: 8 } },
    { type: 'text', size: 'wide', options: { text: 'The hall light follows motion after sunset.' } },
    { type: 'filter', place: 'p_hall', options: { kind: 'light', state: 'on' }, tap: { action: 'open' }, hold: { action: 'page', page: 'bedtime' } },
    { type: 'filter', size: 'wide', options: { state: 'battery', below: 15 }, when: { any: [{ mode: 'away' }, { all: [{ time: { from: '22:00', to: '06:00', days: ['fri', 'sat'] } }, { screen: 'panel' }] }] } },
    {
      type: 'graph',
      size: 'large',
      device: sensor.id,
      part: 'main',
      options: { ...v('temperature_measurement', 'temperature'), more: [{ device: sensor.id, part: 'main', ...v('temperature_measurement', 'temperature') }] },
      when: { any: [{ person: 'u_amy' }, { group: 'g_hosts' }] },
    },
    { type: 'energy', size: 'large' },
    { type: 'energy', device: lamp.id },
    { type: 'clock', size: 'wide' },
    { type: 'activity', options: { items: 5 } },
    { type: 'radar', size: 'large' },
    { type: 'map', size: 'wide' },
  ].map((c, i) => ({ id: `c_check${i}`, ...c }));
  const layer = {
    format: 2,
    favourites: [lamp.id, { id: 'c_fav1', type: 'button', options: { scene: 'film_night' } }, { id: 'c_fav2', type: 'thermostat', size: 'large', device: 'd_radiator' }],
    often_used: true,
    room_cards: false,
    look: { theme: 'ocean', accent: '#1769b5', mode: 'dark' },
    background: { picture, dim: 40, blur: true },
    badges: ['people', 'weather'],
    badges_when: { weather: { sun: 'up' } },
    rooms: { move: [{ id: 'p_kitchen' }], hide: ['p_attic'] },
    places: {
      p_hall: {
        when: { screen: 'wide' },
        status: ['open', 'lights', 'temperature'],
        add: cards,
        change: { [lamp.id]: { type: 'device', device: lamp.id, size: 'wide', name: 'Hall light', options: { show: [v('level', 'level')], controls: true }, tap: { action: 'run', scene: 'film_night' } } },
        hide: [sensor.id],
        move: [{ id: 'c_check0' }, { id: lamp.id, after: 'c_check0' }],
      },
    },
    pages: [{ id: 'bedtime', name: 'Bedtime', icon: 'moon', background: null, when: { time: { from: '20:00', to: '07:00' } }, add: [{ id: 'c_page1', type: 'device', device: lamp.id, size: 'large' }] }],
    page_order: { move: [{ id: 'bedtime' }] },
  };
  r = await call('PUT', '/people/u_amy/screen', layer);
  expect('a layer with cards of every type is saved', r.status === 200, JSON.stringify(r.json));
  conforms('a layer with cards is a Screen', screen, r.json);
  const change = r.headers.get('x-change');
  expect('saving the screen names its change', /^c_[0-9]+$/.test(change ?? ''), String(change));
  r = await call('GET', '/people/u_amy/screen');
  expect('the layer reads back as it was sent', same(r.json?.screen, layer), JSON.stringify(r.json?.screen));
  const refusedAt = async (what, doc, field) => {
    r = await call('PUT', '/people/u_amy/screen', doc);
    expect(what, r.status === 422 && r.json?.error?.field === field, `${r.status} ${JSON.stringify(r.json)}`);
    if (r.status === 422) conforms(`${what}: the refusal is an Error`, error, r.json);
  };
  const inHall = (c) => ({ format: 2, places: { p_hall: { add: [{ id: 'c_one', ...c }] } } });
  await refusedAt('a card of an unknown type is refused', inHall({ type: 'hologram' }), '/places/p_hall/add/0/type');
  await refusedAt('a camera’s card names its camera', inHall({ type: 'camera' }), '/places/p_hall/add/0/device');
  await refusedAt('a floor’s card is never small nor wide', inHall({ type: 'plan', size: 'wide' }), '/places/p_hall/add/0/size');
  await refusedAt('a theme that is not there is refused', { format: 2, look: { theme: 'plaid' } }, '/look/theme');
  await refusedAt('an accent is a colour', { format: 2, look: { accent: 'red' } }, '/look/accent');
  await refusedAt('a background names a picture by its id', { format: 2, background: { picture: 'photo.jpg' } }, '/background/picture');
  await refusedAt('a web page is http or https', inHall({ type: 'web', options: { url: 'javascript:alert(1)' } }), '/places/p_hall/add/0/options/url');
  await refusedAt('a thing on a picture stands on it', inHall({ type: 'picture', options: { picture, items: [{ x: 101, y: 0, device: lamp.id }] } }), '/places/p_hall/add/0/options/items/0/x');
  await refusedAt('a clock names nothing', inHall({ type: 'clock', device: lamp.id }), '/places/p_hall/add/0/device');
  await refusedAt('a rain radar is never small', inHall({ type: 'radar', size: 'small' }), '/places/p_hall/add/0/size');
  await refusedAt('a map is never small', inHall({ type: 'map', size: 'small' }), '/places/p_hall/add/0/size');
  await refusedAt('a graph without its part is refused', inHall({ type: 'graph', device: sensor.id, options: v('temperature_measurement', 'temperature') }), '/places/p_hall/add/0/part');
  await refusedAt('an option a card does not have is refused', inHall({ type: 'device', device: lamp.id, options: { colour: 'red' } }), '/places/p_hall/add/0/options/colour');
  await refusedAt('a gauge whose ends are the wrong way round is refused', inHall({ type: 'gauge', device: sensor.id, part: 'main', options: { ...v('humidity_measurement', 'humidity'), min: 80, max: 20 } }), '/places/p_hall/add/0/options/max');
  await refusedAt('an added card without its own id is refused', { format: 2, places: { p_hall: { add: [{ type: 'text', options: { text: 'x' } }] } } }, '/places/p_hall/add/0/id');
  await refusedAt('a device card twice is refused', { format: 2, places: { p_hall: { add: [{ id: 'c_a', type: 'device', device: lamp.id }, { id: 'c_b', type: 'device', device: lamp.id }] } } }, '/places/p_hall/add/1');
  await refusedAt('a device’s card changed to another device’s is refused', { format: 2, places: { p_hall: { change: { [lamp.id]: { type: 'device', device: sensor.id } } } } }, `/places/p_hall/change/${lamp.id}/device`);
  await refusedAt('a move after itself is refused', { format: 2, places: { p_hall: { move: [{ id: lamp.id, after: lamp.id }] } } }, '/places/p_hall/move/0/after');
  await refusedAt('a condition three levels deep is refused', inHall({ type: 'device', device: lamp.id, when: { all: [{ any: [{ all: [{ sun: 'up' }] }] }] } }), '/places/p_hall/add/0/when/all/0/any/0/all');
  await refusedAt(
    'a condition of six tests is refused',
    inHall({ type: 'device', device: lamp.id, when: { any: [{ sun: 'up' }, { sun: 'down' }, { mode: 'home' }, { mode: 'away' }, { all: [{ screen: 'phone' }, { screen: 'panel' }] }] } }),
    '/places/p_hall/add/0/when/any/4/all/1',
  );
  await refusedAt('a time whose ends are the same is refused', inHall({ type: 'device', device: lamp.id, when: { time: { from: '07:00', to: '07:00' } } }), '/places/p_hall/add/0/when/time/to');
  await refusedAt('a tap on a group is refused', inHall({ type: 'group', options: { kind: 'light' }, tap: { action: 'open' } }), '/places/p_hall/add/0/tap');
  await refusedAt('a tap that opens a page names it', inHall({ type: 'device', device: lamp.id, tap: { action: 'page' } }), '/places/p_hall/add/0/tap/page');
  await refusedAt('a filter takes a level only for batteries', inHall({ type: 'filter', options: { state: 'on', below: 20 } }), '/places/p_hall/add/0/options/below');
  await refusedAt('a graph shows 4 values at most', inHall({ type: 'graph', device: sensor.id, part: 'main', options: { ...v('temperature_measurement', 'temperature'), more: Array.from({ length: 4 }, () => ({ device: sensor.id, part: 'main', ...v('temperature_measurement', 'temperature') })) } }), '/places/p_hall/add/0/options/more');
  await refusedAt('a status line names its items once', { format: 2, places: { p_hall: { status: ['lights', 'lights'] } } }, '/places/p_hall/status/1');
  await refusedAt(
    'a page holds at most 100 cards in a layer',
    { format: 2, pages: [{ id: 'many', name: 'Many', add: Array.from({ length: 101 }, (_, i) => ({ id: `c_n${i}`, type: 'text', options: { text: 'x' } })) }] },
    '/pages/0/add',
  );
  r = await call('POST', `/changes/${change}/undo`);
  expect('undoing the layer', r.status === 200, JSON.stringify(r.json));
  r = await call('GET', '/people/u_amy/screen');
  expect('the converted layer is back', same(r.json?.screen, converted), JSON.stringify(r.json?.screen));
  r = await call('PUT', '/system/screen', layer);
  expect('PUT /system/screen with a layer', r.status === 200, JSON.stringify(r.json));
  r = await call('DELETE', '/people/u_amy/screen');
  expect('DELETE /people/{id}/screen', r.status === 204, `${r.status}`);
  r = await call('GET', '/people/u_amy/screen');
  expect(
    'without a layer of her own, hers is empty and the home’s is below',
    r.json?.own === false && same(r.json?.screen, { format: 2 }) && same(r.json?.layers?.[0]?.screen, layer),
    JSON.stringify(r.json),
  );
  r = await call('DELETE', '/cards/my_home.my_first_card');
  expect('DELETE /cards/{item}', r.status === 204, `${r.status}`);
  r = await call('GET', `/cards/${made?.item}/${made?.address}`);
  expect('a card removed is gone', r.status === 404, `${r.status}`);
  // A group's and a wall panel's layers, the group a person follows, a layout per kind of screen.
  const layers = schema('ScreenLayers');
  r = await call('PUT', '/people/groups/g_hosts/screen', { format: 2, favourites: [lamp.id], screens: { panel: { favourites: [] } } });
  expect('PUT /people/groups/{id}/screen', r.status === 200, JSON.stringify(r.json));
  conforms('PUT /people/groups/{id}/screen answers a Screen', screen, r.json);
  r = await call('GET', '/people/groups/g_hosts/screen');
  conforms('GET /people/groups/{id}/screen', layers, r.json);
  r = await call('GET', '/people/u_amy/screen');
  conforms('GET /people/{id}/screen with a group below', layers, r.json);
  expect('she follows the first of her groups with a layer', r.json?.group === 'g_hosts' && r.json.layers?.[1]?.owner === 'group:g_hosts', JSON.stringify(r.json));
  r = await call('PUT', '/people/u_amy/screen/group', { group: 'home' });
  conforms('PUT /people/{id}/screen/group', schema('ScreenFollows'), r.json);
  expect('an administrator chooses none', r.json?.group_choice === 'home' && r.json.group === undefined, JSON.stringify(r.json));
  r = await call('PUT', '/people/u_amy/screen/group', { group: null });
  expect('back to the first with a layer', r.json?.group === 'g_hosts', JSON.stringify(r.json));
  r = await call('DELETE', '/people/groups/g_hosts/screen');
  expect('DELETE /people/groups/{id}/screen', r.status === 204, `${r.status}`);
  r = await call('POST', '/panels', { name: 'Hallway', start: 'plan', clock: false });
  expect('POST /panels', r.status === 201, JSON.stringify(r.json));
  conforms('POST /panels answers a Panel', schema('Panel'), r.json);
  const panelId = r.json.id;
  r = await call('PATCH', `/panels/${panelId}`, { start: 'page', page: 'night' });
  conforms('PATCH /panels/{id}', schema('Panel'), r.json);
  r = await call('GET', '/panels');
  conforms('GET /panels', arrayOf('Panel'), r.json);
  // The photos the home's panels show.
  r = await call('POST', '/panels/photos', png, { raw: true, type: 'image/png' });
  expect('POST /panels/photos', r.status === 201, `${r.status} ${JSON.stringify(r.json)}`);
  conforms('POST /panels/photos answers a PanelPhoto', schema('PanelPhoto'), r.json);
  const photo = r.json?.id;
  r = await call('GET', '/panels/photos');
  conforms('GET /panels/photos', schema('PanelPhotos'), r.json);
  expect('the photo is among them', r.json?.photos?.some((x) => x.id === photo), JSON.stringify(r.json));
  r = await fetch(`${api}/panels/photos/${photo}`, { headers: { Cookie: cookie } });
  staysOut('GET /panels/photos/{photo}', r);
  expect('GET /panels/photos/{photo} answers it as it was sent', r.status === 200 && r.headers.get('content-type') === 'image/png' && Buffer.from(await r.arrayBuffer()).equals(png), `${r.status}`);
  r = await call('DELETE', `/panels/photos/${photo}`);
  expect('DELETE /panels/photos/{photo}', r.status === 204, `${r.status}`);
  r = await call('PUT', `/panels/${panelId}/pin`, { pin: '2468' });
  expect('PUT /panels/{id}/pin', r.status === 204, `${r.status}`);
  r = await call('POST', `/panels/${panelId}/leave`, { pin: '2468' });
  expect('POST /panels/{id}/leave with its PIN', r.status === 204, `${r.status}`);
  r = await call('POST', `/panels/${panelId}/leave`, { pin: '1111' });
  expect('a wrong PIN is refused', r.status === 422, `${r.status}`);
  r = await call('PUT', `/panels/${panelId}/screen`, { format: 2, status_lines: false });
  expect('PUT /panels/{id}/screen', r.status === 200, JSON.stringify(r.json));
  r = await call('GET', `/panels/${panelId}/screen`);
  conforms('GET /panels/{id}/screen', layers, r.json);
  r = await call('GET', `/changes?subject=${panelId}`);
  conformsEach('a change of a wall panel', schema('Change'), r.json.entries);
  r = await call('DELETE', `/panels/${panelId}`);
  expect('DELETE /panels/{id}', r.status === 204, `${r.status}`);
  const own = cookie;
  cookie = '';
  await call('POST', '/session/sign-in', { user: 'guest', password: 'another long password' });
  r = await call('PUT', '/people/u_amy/screen', layer);
  expect('nobody else arranges a person’s screen', r.status === 403, `${r.status}`);
  r = await call('PUT', '/system/screen', layer);
  expect('only an administrator arranges the home’s', r.status === 403, `${r.status}`);
  cookie = own;
  r = await call('PUT', '/system/screen', { format: 2 });
  // What a person uses most, by part of the day: theirs, or an administrator's to read.
  r = await call('GET', '/people/u_amy/often-used');
  conforms('GET /people/{id}/often-used', schema('OftenUsed'), r.json);
  expect('often used: the days counted and each part of the day', r.status === 200 && Number.isInteger(r.json?.days) && ['morning', 'afternoon', 'evening', 'night'].every((k) => Array.isArray(r.json?.[k])), JSON.stringify(r.json));
  r = await call('GET', '/people/u_nobody/often-used');
  expect('often used of nobody is not found', r.status === 404, `${r.status}`);
}

// --- rights
{
  const own = cookie;
  cookie = '';
  await call('POST', '/session/sign-in', { user: 'guest', password: 'another long password' });
  r = await call('GET', '/devices');
  expect('a guest sees only the kitchen', r.json.every((d) => d.place === 'p_kitchen'), JSON.stringify(r.json.map((d) => d.place)));
  r = await call('POST', `/devices/${lamp.id}/command`, { part: 'main', capability: 'onoff', command: 'turn_on' });
  expect('a guest cannot command the hall lamp', r.status === 404 || r.status === 403, `${r.status}`);
  r = await call('GET', '/system/interfaces');
  expect('a guest does not see the machine’s connections', r.status === 403, `${r.status}`);
  conforms('403 has the error shape', error, r.json);
  cookie = own;
  const t = await fetch(`${api}/places`, { headers: { Authorization: `Bearer ${tokenSecret}` } });
  expect('a token reads with its rights', t.status === 200);
  const t2 = await fetch(`${api}/places`, { method: 'POST', headers: { Authorization: `Bearer ${tokenSecret}`, 'Content-Type': 'application/json' }, body: JSON.stringify({ name: 'X', type: 'room', parent: 'p_home' }) });
  expect('a token that only sees cannot add a place', t2.status === 403, `${t2.status}`);
  const t3 = await fetch(`${api}/tokens`, { method: 'POST', headers: { Authorization: `Bearer ${tokenSecret}`, 'Content-Type': 'application/json' }, body: JSON.stringify({ name: 'Another', rights: { home: 'see' } }) });
  expect("a tool's token makes no token", t3.status === 403, `${t3.status}`);
}

// --- the second step, hours, the home network only and a single device
{
  const { createHmac } = await import('node:crypto');
  // TOTP of RFC 6238 as an authenticator app works it out: HMAC-SHA1, six digits, 30 s.
  const unbase32 = (s) => {
    const abc = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
    const out = [];
    let acc = 0;
    let bits = 0;
    for (const ch of s) {
      acc = ((acc << 5) | abc.indexOf(ch)) & 0xffff;
      bits += 5;
      if (bits >= 8) {
        bits -= 8;
        out.push((acc >> bits) & 255);
      }
    }
    return Buffer.from(out);
  };
  const totp = (key, t) => {
    const counter = Buffer.alloc(8);
    counter.writeBigUInt64BE(BigInt(Math.floor(t / 30000)));
    const h = createHmac('sha1', key).update(counter).digest();
    return String((h.readUInt32BE(h[19] & 15) & 0x7fffffff) % 1e6).padStart(6, '0');
  };
  const own = cookie;
  const bo = { user: 'bo', password: 'bo has a long password' };
  r = await call('POST', '/people', { name: 'Bo', ...bo, rights: { home: 'control' } });
  conforms('POST /people (Bo)', schema('Person'), r.json);
  expect('a new person has no second step', r.json.second_step_set === false, JSON.stringify(r.json));
  cookie = '';
  r = await call('POST', '/session/sign-in', bo);
  expect('Bo signs in', r.status === 200, JSON.stringify(r.json));
  r = await call('POST', '/people/u_bo/second-step', { current_password: 'not his password' });
  expect('setting up a second step needs the current password', r.status === 422 && r.json.error.field === '/current_password', JSON.stringify(r.json));
  r = await call('POST', '/people/u_bo/second-step', { current_password: bo.password });
  expect('POST /people/{id}/second-step', r.status === 201, JSON.stringify(r.json));
  conforms('it answers a SecondStepNew', schema('SecondStepNew'), r.json);
  expect('its address is for an authenticator app', r.json.address.startsWith('otpauth://totp/HomeSM:bo') && r.json.address.includes(`secret=${r.json.secret}`), r.json.address);
  const key = unbase32(r.json.secret);
  r = await call('POST', '/people/u_bo/second-step/confirm', { code: totp(key, Date.now() - 60_000) });
  expect('an old code does not confirm it', r.status === 422 && r.json.error.field === '/code', JSON.stringify(r.json));
  const confirmed = await call('POST', '/people/u_bo/second-step/confirm', { code: totp(key, Date.now()) });
  expect('the first code confirms it', confirmed.status === 200, JSON.stringify(confirmed.json));
  const recovery = confirmed.json?.recovery_codes ?? [];
  expect('ten recovery codes, shown once', recovery.length === 10 && recovery.every((c) => /^[0-9a-z]{4}-[0-9a-z]{4}-[0-9a-z]{4}$/.test(c)), JSON.stringify(recovery));
  r = await call('GET', '/session');
  expect('the person has a second step now', r.json.person.second_step_set === true, JSON.stringify(r.json));
  await call('POST', '/session/sign-out');
  r = await call('POST', '/session/sign-in', bo);
  expect('signing in asks for the code', r.status === 401 && r.json.error.code === 'second_step_needed' && r.json.error.field === '/code', JSON.stringify(r.json));
  conforms('401 second_step_needed has the error shape', error, r.json);
  r = await call('POST', '/session/sign-in', { ...bo, code: recovery[0] });
  conforms('a recovery code signs in', schema('Session'), r.json);
  r = await call('DELETE', '/people/u_bo/second-step');
  expect('turning off one\'s own needs the password', r.status === 422 && r.json.error.field === '/current_password', JSON.stringify(r.json));
  cookie = own;
  r = await call('DELETE', '/people/u_bo/second-step');
  expect('an administrator turns it off for someone who lost their phone', r.status === 204, JSON.stringify(r.json));
  r = await call('GET', '/changes?limit=1');
  expect('the record of changes has it', r.json.entries[0]?.what === 'person.second_step_off' && r.json.entries[0]?.by === 'u_amy', JSON.stringify(r.json.entries[0]));
  conforms('a person.second_step_off change', schema('Change'), r.json.entries[0]);

  // Hours that have not begun: from a day after tomorrow in UTC, which is
  // after today in the home's time zone.
  const later = new Date(Date.now() + 36 * 3600_000).toISOString().slice(0, 10);
  r = await call('PATCH', '/people/u_bo', { rights: { home: 'control', valid: { from: later, weekly: [{ days: ['tue'], from: '09:00', to: '12:00' }] } } });
  conforms('PATCH /people/{id} with hours', schema('Person'), r.json);
  r = await call('PATCH', '/people/u_bo', { rights: { home: 'control', valid: { weekly: [{ days: ['tue'], from: '09:00', to: '09:00' }] } } });
  expect('a period must end at another time', r.status === 422 && r.json.error.field === '/rights/valid/weekly/0/to', JSON.stringify(r.json));
  r = await call('PATCH', '/people/u_amy', { rights: { home: 'administer', protected_kinds: true, valid: { from: later } } });
  expect('the home keeps an administrator at all hours', r.status === 409, JSON.stringify(r.json));
  cookie = '';
  r = await call('POST', '/session/sign-in', bo);
  expect('outside the hours signing in is refused, saying when it opens', r.status === 403 && r.json.error.code === 'outside_hours' && typeof r.json.error.opens === 'string', JSON.stringify(r.json));
  conforms('403 outside_hours has the error shape', error, r.json);
  cookie = own;

  // The home network only and one device. This check runs on the machine
  // itself, so a header naming an address from away changes nothing.
  r = await call('PATCH', '/people/u_bo', { rights: { home: 'none', devices: { [lamp.id]: 'control' }, home_network_only: true } });
  conforms('PATCH /people/{id} with one device and the home network only', schema('Person'), r.json);
  cookie = '';
  r = await call('POST', '/session/sign-in', bo, { extra: { 'X-Forwarded-For': '203.0.113.9', Forwarded: 'for=203.0.113.9' } });
  expect('from this machine, whatever X-Forwarded-For says', r.status === 200, JSON.stringify(r.json));
  r = await call('GET', '/devices');
  expect('the one device is all Bo sees', r.json.length === 1 && r.json[0].id === lamp.id, JSON.stringify(r.json.map((d) => d.id)));
  r = await call('POST', `/devices/${lamp.id}/command`, { part: 'main', capability: 'onoff', command: 'turn_on' });
  expect('and he may use it', r.status === 202, JSON.stringify(r.json));
  r = await call('POST', '/tokens', { name: 'Display', rights: { home: 'none', home_network_only: true } });
  expect('a token has no network rule of its own', r.status === 422 && r.json.error.field === '/rights', JSON.stringify(r.json));
  await call('POST', '/session/sign-out');
  cookie = own;
}

// --- history
const from = new Date(Date.now() - 3600_000).toISOString();
r = await call('GET', `/history/samples?device=${lamp.id}&part=main&capability=level&value=level&from=${encodeURIComponent(from)}`);
conforms('GET /history/samples', schema('Series'), r.json);
expect('the series has the unwritten readings', r.json.points.length >= 1, JSON.stringify(r.json));
if (sensor) {
  r = await call('GET', `/history/samples?device=${sensor.id}&part=main&capability=temperature_measurement&value=temperature&from=${encodeURIComponent(from)}&resolution=5m`);
  conforms('GET /history/samples 5m', schema('Series'), r.json);
}
r = await call('GET', `/history/activity?device=${lamp.id}&limit=5`);
expect('GET /history/activity', r.status === 200 && Array.isArray(r.json.entries), JSON.stringify(r.json));
conformsEach('an activity entry', schema('Activity'), r.json.entries);
expect('the lamp has commands with causes', r.json.entries.some((a) => a.what === 'command' && a.cause && a.cause.by === 'person'));

// --- the energy switch: off in a new home, every energy request answered 409 energy_off, a guest may not turn it,
// an administrator turns it on, off and on again, recorded
{
  r = await call('GET', '/system');
  conforms('GET /system', schema('System'), r.json);
  expect('energy is off in a new home', r.json.energy_on === false, JSON.stringify(r.json.energy_on));
  for (const path of ['/energy', '/energy/headline', '/energy/always-on', '/energy/tariffs', '/energy/alerts', '/energy/roles', '/energy/hunt']) {
    r = await call('GET', path);
    expect(`GET ${path} with energy off is 409 energy_off`, r.status === 409 && r.json?.error?.code === 'energy_off', `${r.status} ${JSON.stringify(r.json)}`);
    conforms(`GET ${path} with energy off`, error, r.json);
  }
  const own = cookie;
  cookie = '';
  await call('POST', '/session/sign-in', { user: 'guest', password: 'another long password' });
  r = await call('GET', '/system');
  expect('a guest reads the switch', r.json.energy_on === false, JSON.stringify(r.json.energy_on));
  r = await call('PATCH', '/system', { energy_on: true });
  expect('a guest may not turn energy on', r.status === 403, `${r.status}`);
  conforms('403 has the error shape', error, r.json);
  cookie = own;
  r = await call('PATCH', '/system', { energy_on: true });
  conforms('PATCH /system with energy_on', schema('System'), r.json);
  expect('an administrator turns energy on', r.status === 200 && r.json.energy_on === true, JSON.stringify(r.json.energy_on));
  r = await call('GET', '/energy');
  conforms('GET /energy with energy on', schema('EnergyUse'), r.json);
  r = await call('PATCH', '/system', { energy_on: false });
  expect('turned off again', r.status === 200 && r.json.energy_on === false, JSON.stringify(r.json.energy_on));
  r = await call('GET', '/energy');
  expect('GET /energy with energy off again is 409 energy_off', r.status === 409 && r.json?.error?.code === 'energy_off', `${r.status}`);
  r = await call('PATCH', '/system', { energy_on: true });
  expect('turned on again', r.status === 200 && r.json.energy_on === true, JSON.stringify(r.json.energy_on));
  r = await call('GET', '/energy');
  conforms('GET /energy with energy on again', schema('EnergyUse'), r.json);
  r = await call('GET', '/changes?limit=10');
  const turned = (r.json.entries ?? []).filter((e) => e.what === 'energy.on' || e.what === 'energy.off');
  expect('turning energy on and off is recorded', turned.length >= 3 && turned.every((e) => e.subject.kind === 'energy' && e.subject.id === 'p_home'), JSON.stringify(r.json.entries));
  conformsEach('a change of the energy switch', schema('Change'), turned);
  r = await call('GET', `/changes/${turned[0].id}`);
  conforms('GET /changes/{id} of the energy switch', schema('Change'), r.json);
}

// --- energy: the home's price and daily charge, every period, one device, an estimate set and removed, nothing refused
{
  r = await call('PATCH', '/system', { energy: { price_per_kwh: 0.25, currency: 'EUR', daily_charge: 0.5 } });
  conforms('PATCH /system with a daily charge', schema('System'), r.json);
  expect('the daily charge is kept', r.json.energy?.daily_charge === 0.5, JSON.stringify(r.json.energy));
  r = await call('GET', '/energy');
  conforms('GET /energy', schema('EnergyUse'), r.json);
  expect('today has its daily charge', r.json.days_charged === 1 && r.json.fixed_cost === 0.5 && r.json.currency === 'EUR', JSON.stringify(r.json));
  expect('flags, when there are any, count hours of the day', r.json.flags === undefined || Object.values(r.json.flags).every((n) => Number.isInteger(n) && n >= 1 && n <= 25), JSON.stringify(r.json.flags));
  // The simulated home has no price device and no grid or home part: nothing refused, no hours counted
  // at the home's price for want of a device's, and no home's figures beside the parts.
  expect(
    "with the home's price alone nothing is refused or counted at it",
    r.json.price === 'fixed' && r.json.price_refused === undefined && r.json.fixed_price_hours === undefined && r.json.grid === undefined && r.json.rest === undefined,
    JSON.stringify(r.json),
  );
  for (const period of ['week', 'month', 'year']) {
    r = await call('GET', `/energy?period=${period}`);
    conforms(`GET /energy?period=${period}`, schema('EnergyUse'), r.json);
  }
  const day = new Date(Date.now() - 86400_000);
  r = await call('GET', `/energy?from=${encodeURIComponent(day.toISOString())}&to=${encodeURIComponent(new Date().toISOString())}`);
  conforms('GET /energy for a chosen period', schema('EnergyUse'), r.json);
  expect('the last 24 hours have each hour', Array.isArray(r.json?.hours) && r.json.hours.length >= 24 && r.json.hours.length <= 25, JSON.stringify(r.json?.hours?.length));
  r = await call('GET', '/energy?period=week');
  expect('a week has no hours', r.json?.hours === undefined, JSON.stringify(r.json?.hours?.length));
  r = await call('GET', '/energy?period=fortnight');
  expect('an unknown period is refused', r.status === 422 && r.json.error.field === '/period', JSON.stringify(r.json));
  conforms('422 has the error shape', error, r.json);
  const unmetered = (await call('GET', '/energy')).json.unmetered ?? [];
  const free = unmetered.find((u) => u.device === lamp.id) ?? unmetered[0];
  expect('a part with no meter can be estimated', !!free, '');
  if (free) {
    r = await call('PATCH', `/devices/${free.device}`, { parts: { [free.part]: { estimate: { watts: free.suggested_watts ?? 8 } } } });
    conforms('PATCH /devices/{id} with an estimate', schema('Device'), r.json);
    expect('the part has its estimate', r.json.parts?.find((p) => p.id === free.part)?.estimate?.watts === (free.suggested_watts ?? 8), JSON.stringify(r.json.parts));
    r = await call('GET', `/energy?device=${free.device}`);
    conforms('GET /energy for one device', schema('EnergyUse'), r.json);
    expect('one device has no fixed charges', r.json.fixed_cost === undefined && !r.json.unmetered.some((u) => u.part === free.part), JSON.stringify(r.json));
    r = await call('PATCH', `/devices/${free.device}`, { parts: { [free.part]: { estimate: null } } });
    expect('an estimate is removed with null', r.status === 200 && !r.json.parts?.find((p) => p.id === free.part)?.estimate, JSON.stringify(r.json.parts));
  }
  const metered = devices.find((d) => d.parts.some((p) => p.capabilities.some((c) => c.capability === 'energy_meter')));
  if (metered) {
    const part = metered.parts.find((p) => p.capabilities.some((c) => c.capability === 'energy_meter'));
    r = await call('PATCH', `/devices/${metered.id}`, { parts: { [part.id]: { estimate: { watts: 5 } } } });
    expect('a part that measures takes no estimate', r.status === 422 && r.json.error.field === `/parts/${part.id}/estimate`, JSON.stringify(r.json));
    r = await call('GET', `/history/samples?device=${metered.id}&part=${part.id}&capability=energy_meter&value=imported&from=${encodeURIComponent(day.toISOString())}&resolution=1h`);
    conforms('GET /history/samples 1h of an energy meter', schema('Series'), r.json);
    expect('a total\'s hour is [time, sum], with its flags after it when it has any', r.json.points.every((p) => typeof p[0] === 'number' && (p.length === 2 || (p.length === 3 && Array.isArray(p[2]) && p[2].length >= 1))), JSON.stringify(r.json.points.slice(0, 3)));
  }
}

// --- tariffs: the home's, set whole and read back, a time-of-use price in GET /energy, a fault at its pointer, the presets
{
  r = await call('GET', '/energy/tariffs');
  conforms('GET /energy/tariffs', schema('EnergyTariffs'), r.json);
  expect("the price PATCH /system set is the home's fixed tariff", r.json.own === true && r.json.media?.electricity?.tariffs?.[0]?.price?.kind === 'fixed', JSON.stringify(r.json));
  const tou = {
    currency: 'EUR',
    media: {
      electricity: {
        billing_day: 1,
        tariffs: [
          {
            valid_from: null,
            price: {
              kind: 'time_of_use',
              holidays_as_weekend: true,
              bands: [
                { days: 'weekdays', from: '06:30', to: '22:00', per_unit: 0.3 },
                { days: 'weekdays', from: '22:00', to: '06:30', per_unit: 0.1 },
                { days: 'weekend', from: '00:00', to: '24:00', per_unit: 0.1 },
              ],
            },
            standing_charge: { amount: 12, per: 'month' },
            capacity_fee: { per_kw: 3, basis: 'top3_hours_month' },
          },
        ],
      },
      electricity_export: { tariffs: [{ valid_from: null, price: { kind: 'share', share: 0.8 } }] },
      gas: { tariffs: [{ valid_from: '2026-01-01', price: { kind: 'fixed', per_unit: 0.09 }, calorific_value: 11.1 }] },
    },
  };
  r = await call('PUT', '/energy/tariffs', tou);
  conforms('PUT /energy/tariffs', schema('EnergyTariffs'), r.json);
  // The same members, in whatever order the answer gives them.
  const canon = (v) => JSON.stringify(v, (_k, x) => (x && typeof x === 'object' && !Array.isArray(x) ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) : x));
  expect('every medium is given back as set', ['electricity', 'electricity_export', 'gas'].every((m) => canon(r.json.media?.[m]) === canon(tou.media[m])), JSON.stringify(r.json));
  r = await call('GET', '/energy');
  conforms('GET /energy by time of use', schema('EnergyUse'), r.json);
  expect('priced by time of use, with the monthly fee', r.json.price === 'time_of_use' && r.json.days_charged === 1 && r.json.fixed_cost > 0, JSON.stringify(r.json));
  r = await call('GET', '/system');
  expect("a time-of-use tariff today shows no price in the summary", r.json.energy?.currency === 'EUR' && r.json.energy?.price_per_kwh === undefined, JSON.stringify(r.json.energy));
  r = await call('PATCH', '/system', { energy: { price_per_kwh: 0.25, currency: 'EUR' } });
  expect('the simple form is refused while today is time of use', r.status === 409, JSON.stringify(r.json));
  r = await call('PUT', '/energy/tariffs', { currency: 'EUR', media: { electricity: { tariffs: [{ valid_from: null, price: { kind: 'share', share: 0.5 } }] } } });
  expect('a share on import is refused at its pointer', r.status === 422 && r.json.error?.field === '/media/electricity/tariffs/0/price/kind', JSON.stringify(r.json));
  conforms('422 has the error shape', error, r.json);
  r = await call('DELETE', '/energy/tariffs');
  expect("the first home's tariffs are not taken away", r.status === 409, JSON.stringify(r.json));
  r = await call('GET', '/energy/tariffs/presets');
  expect('GET /energy/tariffs/presets', r.status === 200 && Array.isArray(r.json) && r.json.length === 15, JSON.stringify(r.json));
  conformsEach('a preset', schema('EnergyTariffPreset'), r.json);
  r = await call('PUT', '/energy/tariffs', { currency: 'EUR', media: { electricity: { tariffs: [{ valid_from: null, price: { kind: 'fixed', per_unit: 0.25 }, standing_charge: { amount: 0.5, per: 'day' } }] } } });
  expect('back to the fixed price', r.status === 200, JSON.stringify(r.json));
}

// --- automation: a rule checked, saved, triggered by the simulated motion sensor, traced
{
  // A motion sensor, not the presence radar (also of kind motion_sensor, with targets):
  // the events below are fired on this same device.
  const motion = devices.find((d) => d.kind === 'motion_sensor' && !d.parts.some((p) => p.capabilities.some((c) => c.capability === 'target_position')));
  expect('a motion sensor is there', !!motion);
  const rule = {
    format: 1, type: 'rule', id: 'contract_motion_light', name: 'Contract: light follows motion', enabled: true,
    mode: { kind: 'restart' },
    when: [{ id: 'motion', kind: 'value_changes', value: { device: motion.id, part: 'main', capability: 'occupancy', value: 'occupied' }, to: { bool: true } }],
    then: [{ id: 'on', do: 'command', target: { device: lamp.id, part: 'main' }, capability: 'level', command: 'set_level', args: { level: { number: 70, unit: 'percent' } } }],
  };
  const bad = structuredClone(rule);
  bad.then[0].args.level.number = 170;
  r = await call('POST', '/automation/check', bad);
  conforms('POST /automation/check', schema('Problems'), r.json);
  expect('the check marks the place of a value out of range', r.json.problems.some((p) => p.at === '/then/0/args/level/number'), JSON.stringify(r.json));
  r = await call('POST', '/automation/rules', bad);
  expect('a rule that fails the check is refused with 422', r.status === 422 && Array.isArray(r.json.problems), JSON.stringify(r.json));
  r = await call('POST', '/automation/rules', rule);
  expect('POST /automation/rules', r.status === 201, JSON.stringify(r.json));
  conforms('a saved rule is an AutomationEntry', schema('AutomationEntry'), r.json);
  r = await call('GET', '/automation/rules');
  conforms('GET /automation/rules', arrayOf('AutomationEntry'), r.json);
  await call('POST', `/devices/${lamp.id}/command`, { part: 'main', capability: 'onoff', command: 'turn_off' });
  r = await call('POST', '/modules/sim/setup', { flow: 'event' });
  const flow = r.json.flow_id;
  const which = r.json.step.choices.find((c) => c.title === motion.name) ?? r.json.step.choices.find((c) => c.id.includes('motion'));
  r = await call('POST', `/setup/${flow}/step`, { input: { choice: which.id } });
  const what = r.json.step.choices.find((c) => c.id === 'motion');
  r = await call('POST', `/setup/${flow}/step`, { input: { choice: what.id } });
  await sleep(1200);
  r = await call('GET', '/automation/rules/contract_motion_light/traces');
  conforms('GET .../traces', arrayOf('Trace'), r.json);
  expect('the rule ran when motion was detected', r.json.length >= 1, JSON.stringify(r.json));
  r = await call('GET', `/devices/${lamp.id}/values`);
  expect('the rule set the lamp to 70 %', r.json.some((x) => x.capability === 'level' && x.data === 70), JSON.stringify(r.json));
  r = await call('GET', `/history/activity?device=${lamp.id}&limit=5`);
  expect('the command names the rule as its cause', r.json.entries.some((a) => a.what === 'command' && a.cause && a.cause.by === 'rule' && a.cause.id === 'contract_motion_light'));
  r = await call('POST', '/automation/rules/contract_motion_light/run', { dry: true });
  conforms('a dry run answers an Operation', schema('Operation'), r.json);
  r = await call('POST', '/automation/rules/contract_motion_light/run', { dry: true, pretend_steps: [{ step: 'nothing_by_this_id', outcome: 'failed' }] });
  expect('a pretended outcome for a step the rule does not have is refused', r.status === 400 || r.status === 422, JSON.stringify(r.json));
  r = await call('GET', '/automation/health');
  expect('GET /automation/health', r.status === 200, JSON.stringify(r.json));
  conforms('the rule health answers a RuleHealth', schema('RuleHealth'), r.json);
  // Replayed against the last ten minutes: the motion above starts it, and nothing is sent.
  const since = new Date(Date.now() - 600_000).toISOString();
  r = await call('POST', '/automation/replay', { rule: 'contract_motion_light', from: since });
  expect('POST /automation/replay', r.status === 200, JSON.stringify(r.json));
  conforms('a replay answers a Replay', schema('Replay'), r.json);
  expect('the replay finds the run', r.json.runs?.some((t) => t.replay && t.steps.some((x) => x.result === 'dry' && /^would send level[.]set_level/.test(x.note ?? ''))), JSON.stringify(r.json));
  const draft = structuredClone(rule);
  draft.then[0].args.level.number = 30;
  r = await call('POST', '/automation/replay', { document: draft, from: since });
  conforms('a draft replayed answers a Replay', schema('Replay'), r.json);
  r = await call('POST', '/automation/replay', { document: bad, from: since });
  expect('a draft that fails the check is refused with 422', r.status === 422 && Array.isArray(r.json.problems), JSON.stringify(r.json));
  r = await call('DELETE', '/automation/rules/contract_motion_light');
  expect('DELETE /automation/rules/{id}', r.status === 204);
  const deleted = r.headers.get('x-change');
  r = await call('POST', `/changes/${deleted}/undo`);
  expect('a deleted rule comes back', r.status === 200 && r.json.what === 'rule.saved', JSON.stringify(r.json));
  r = await call('DELETE', '/automation/rules/contract_motion_light');
  expect('and goes again', r.status === 204);
}

// --- when rules run next: a rule at a time of day planned, one of its runs left out and taken back
{
  const at = new Date(Date.now() + 6 * 3_600_000);
  const rule = {
    format: 1, type: 'rule', id: 'contract_next', name: 'Contract: lamp later', enabled: true,
    when: [{ id: 't', kind: 'time', at: `${String(at.getUTCHours()).padStart(2, '0')}:00` }],
    then: [{ id: 'on', do: 'command', target: { device: lamp.id, part: 'main' }, capability: 'onoff', command: 'turn_on' }],
  };
  r = await call('POST', '/automation/rules', rule);
  expect('a rule at a time of day is saved', r.status === 201, JSON.stringify(r.json));
  r = await call('GET', '/automation/next?hours=48');
  conforms('GET /automation/next', schema('NextRuns'), r.json);
  const mine = (r.json.moments ?? []).filter((m) => m.rule === 'contract_next');
  expect('its two moments in 48 hours, naming the lamp', mine.length === 2 && mine.every((m) => m.trigger.kind === 'time' && m.devices.includes(lamp.id) && !m.skipped), JSON.stringify(r.json));
  r = await call('GET', '/automation/next?hours=49');
  expect('more than 48 hours is refused', r.status === 422 && r.json.error?.field === '/hours', JSON.stringify(r.json));
  const first = mine[0]?.at;
  r = await call('POST', '/automation/rules/contract_next/skip', { at: first });
  expect('POST .../skip leaves a run out', r.status === 201, JSON.stringify(r.json));
  conforms('a skip is a RuleSkip', schema('RuleSkip'), r.json);
  r = await call('POST', '/automation/rules/contract_next/skip', { at: first });
  expect('the same run again answers the skip as it is', r.status === 200, JSON.stringify(r.json));
  conforms('the skip as it is is a RuleSkip', schema('RuleSkip'), r.json);
  r = await call('POST', '/automation/rules/contract_next/skip', { at: '2026-01-01T01:00:00Z' });
  expect('a time the rule does not fire at is refused', r.status === 422 && r.json.error?.field === '/at', JSON.stringify(r.json));
  r = await call('GET', '/automation/next?hours=48');
  expect('the moment left out is marked', r.json.moments?.find((m) => m.rule === 'contract_next' && m.at === first)?.skipped === true, JSON.stringify(r.json));
  r = await call('DELETE', `/automation/rules/contract_next/skip?at=${encodeURIComponent(first)}`);
  expect('DELETE .../skip takes it back', r.status === 204, JSON.stringify(r.json));
  r = await call('DELETE', `/automation/rules/contract_next/skip?at=${encodeURIComponent(first)}`);
  expect('a skip that is not there is not found', r.status === 404, JSON.stringify(r.json));
  r = await call('DELETE', '/automation/rules/contract_next');
  expect('the rule goes', r.status === 204);
}

// --- quiet hours: set around now, a rule's commands to the lamp dimmed on their way out and its
// trace and history saying so; a person's own command and a scene they apply by hand untouched, the
// same scene applied by a rule dimmed; in the record of changes, undone
{
  const quiet = schema('QuietHours');
  r = await call('GET', '/quiet-hours');
  conforms('GET /quiet-hours', quiet, r.json);
  expect('quiet hours start switched off', r.json.on === false && r.json.in_effect === false, JSON.stringify(r.json));
  r = await call('PUT', '/quiet-hours', { on: true, from: '22:00', until: '22:00' });
  expect('quiet hours that end when they begin are refused', r.status === 422 && r.json.error?.field === '/until', JSON.stringify(r.json));
  r = await call('GET', '/system');
  const zone = r.json.time_zone;
  const hhmm = (t) => new Intl.DateTimeFormat('en-GB', { timeZone: zone, hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).format(new Date(t));
  r = await call('PUT', '/quiet-hours', { on: true, from: hhmm(Date.now() - 3_600_000), until: hhmm(Date.now() + 3_600_000), light_level: 25 });
  expect('PUT /quiet-hours', r.status === 200, JSON.stringify(r.json));
  conforms('PUT /quiet-hours answers QuietHours', quiet, r.json);
  expect('quiet hours around now are in effect', r.json.in_effect === true && typeof r.json.next_change === 'string', JSON.stringify(r.json));
  const set = r.headers.get('x-change');
  r = await call('GET', `/changes/${set}`);
  conforms('quiet hours set, as a change', schema('Change'), r.json);
  expect('quiet hours are in the record of changes', r.json.what === 'quiet_hours.changed' && r.json.subject?.kind === 'quiet_hours' && r.json.after?.on === true, JSON.stringify(r.json));
  const level = async () => (await call('GET', `/devices/${lamp.id}/values`)).json.find((x) => x.capability === 'level')?.data;
  // A person's own command is not changed.
  r = await call('POST', `/devices/${lamp.id}/command`, { part: 'main', capability: 'level', command: 'set_level', args: { level: 90 } });
  expect('a person sets the lamp during quiet hours', r.status === 202 && r.json.quiet_hours === undefined, JSON.stringify(r.json));
  await sleep(600);
  expect('a person gets the level they asked for', (await level()) === 90, String(await level()));
  await call('POST', `/devices/${lamp.id}/command`, { part: 'main', capability: 'onoff', command: 'turn_off' });
  await sleep(300);
  const rule = {
    format: 1, type: 'rule', id: 'contract_quiet', name: 'Contract: quiet hours', enabled: true,
    when: [{ id: 'hook', kind: 'webhook', webhook: 'w_contract_quiet_hours' }],
    then: [
      { id: 'on', do: 'command', target: { device: lamp.id, part: 'main' }, capability: 'onoff', command: 'turn_on' },
      { id: 'bright', do: 'command', target: { device: lamp.id, part: 'main' }, capability: 'level', command: 'set_level', args: { level: { number: 90, unit: 'percent' } } },
    ],
  };
  r = await call('POST', '/automation/rules', rule);
  expect('a rule for quiet hours is saved', r.status === 201, JSON.stringify(r.json));
  // Started by its trigger: a rule run now by a person would be their own command.
  r = await call('POST', '/webhooks/w_contract_quiet_hours', {});
  expect('the rule is started by its webhook', r.status === 202, JSON.stringify(r.json));
  await sleep(1500);
  expect('the rule\'s light is at the quiet level', (await level()) === 25, String(await level()));
  r = await call('GET', '/automation/rules/contract_quiet/traces');
  conforms('the traces of a rule held back by quiet hours', arrayOf('Trace'), r.json);
  const steps = r.json[0]?.steps ?? [];
  expect('the trace says the light came on dimmed', steps[0]?.operation?.quiet_hours?.sent === 25 && steps[0].operation.quiet_hours.asked === undefined, JSON.stringify(steps));
  expect('the trace says the level was capped', steps[1]?.operation?.quiet_hours?.asked === 90 && steps[1].operation.quiet_hours.sent === 25, JSON.stringify(steps));
  r = await call('GET', `/history/activity?device=${lamp.id}&limit=10`);
  conformsEach('an activity entry during quiet hours', schema('Activity'), r.json.entries);
  expect('the history says what quiet hours changed', r.json.entries.some((a) => a.what === 'command' && a.data?.quiet_hours?.value === 'level'), JSON.stringify(r.json.entries));
  r = await call('DELETE', '/automation/rules/contract_quiet');
  // A scene applied by hand is the person's own command; applied by a rule, it is held back.
  const scene = {
    format: 1, type: 'scene', id: 'contract_quiet_scene', name: 'Contract: bright',
    settings: [{ target: { device: lamp.id, part: 'main' }, capability: 'level', command: 'set_level', args: { level: { number: 80, unit: 'percent' } } }],
  };
  r = await call('POST', '/automation/scenes', scene);
  expect('a scene for quiet hours is saved', r.status === 201, JSON.stringify(r.json));
  r = await call('POST', '/automation/scenes/contract_quiet_scene/run', {});
  expect('the scene is applied by hand', r.status < 300, JSON.stringify(r.json));
  await sleep(1200);
  expect('a scene applied by hand during quiet hours is not dimmed', (await level()) === 80, String(await level()));
  r = await call('POST', '/automation/rules', {
    format: 1, type: 'rule', id: 'contract_quiet_scene_rule', name: 'Contract: the scene by a rule', enabled: true,
    when: [{ id: 'hook', kind: 'webhook', webhook: 'w_contract_quiet_scene' }],
    then: [{ id: 'scene', do: 'apply_scene', scene: 'contract_quiet_scene' }],
  });
  expect('a rule that applies the scene is saved', r.status === 201, JSON.stringify(r.json));
  await call('POST', '/webhooks/w_contract_quiet_scene', {});
  await sleep(1200);
  expect('the same scene applied by a rule is dimmed', (await level()) === 25, String(await level()));
  await call('DELETE', '/automation/rules/contract_quiet_scene_rule');
  await call('DELETE', '/automation/scenes/contract_quiet_scene');
  r = await call('POST', `/changes/${set}/undo`);
  expect('quiet hours set are undone', r.status === 200 && r.json.after?.on === false, JSON.stringify(r.json));
  r = await call('GET', '/quiet-hours');
  expect('quiet hours are off again', r.json.on === false, JSON.stringify(r.json));
}

// --- Adaptive Lighting: nothing follows at first; a white lamp chosen follows, comes on in the colour of
// the moment, a person's colour pauses it until it is turned off or resumed; in the record of changes, undone
{
  const al = schema('AdaptiveLighting');
  const white = devices.find((d) => d.module === 'sim' && d.kind === 'light' && d.parts[0].capabilities.some((c) => c.capability === 'color_temperature'));
  expect('a simulated white lamp is there', !!white);
  const part = white.parts[0].id;
  r = await call('GET', '/adaptive-lighting');
  conforms('GET /adaptive-lighting', al, r.json);
  expect('nothing follows at first', r.json.following.length === 0 && r.json.needs_location === false && typeof r.json.now?.kelvin === 'number', JSON.stringify(r.json));
  r = await call('PUT', '/adaptive-lighting', { warmest: 4000, coolest: 4050 });
  expect('a range under 100 K is refused', r.status === 422 && r.json.error?.field === '/coolest', JSON.stringify(r.json));
  r = await call('PUT', '/adaptive-lighting', { lights: [{ device: white.id, part }] });
  expect('PUT /adaptive-lighting', r.status === 200, JSON.stringify(r.json));
  conforms('PUT /adaptive-lighting answers AdaptiveLighting', al, r.json);
  const set = r.headers.get('x-change');
  const mine = r.json.following.find((l) => l.device === white.id);
  expect('the lamp follows with its colour temperature', mine?.with === 'color_temperature' && mine.follows.includes('color'), JSON.stringify(r.json.following));
  r = await call('GET', `/changes/${set}`);
  conforms('Adaptive Lighting set, as a change', schema('Change'), r.json);
  expect('Adaptive Lighting is in the record of changes', r.json.what === 'adaptive_lighting.changed' && r.json.subject?.kind === 'adaptive_lighting', JSON.stringify(r.json));
  r = await call('GET', `/devices/${white.id}/uses`);
  conforms('the uses of a lamp that follows', schema('DeviceUses'), r.json);
  expect('its uses name Adaptive Lighting', r.json.uses.some((u) => u.in.kind === 'adaptive_lighting' && u.at === '/lights/0'), JSON.stringify(r.json));
  const kelvin = async () => (await call('GET', `/devices/${white.id}/values`)).json.find((x) => x.capability === 'color_temperature')?.data;
  await call('POST', `/devices/${white.id}/command`, { part, capability: 'onoff', command: 'turn_off' });
  await sleep(300);
  await call('POST', `/devices/${white.id}/command`, { part, capability: 'onoff', command: 'turn_on' });
  await sleep(600);
  const given = Math.min(Math.max(mine.kelvin, 0), 10000);
  expect('the lamp comes on in the colour of the moment', Math.abs((await kelvin()) - given) <= 50, `${await kelvin()} ${given}`);
  // A colour of its own range, far from the moment's.
  const range = white.parts[0].capabilities.find((c) => c.capability === 'color_temperature')?.limits?.kelvin ?? {};
  const [lo, hi] = [range.min ?? 2700, range.max ?? 6000];
  r = await call('POST', `/devices/${white.id}/command`, { part, capability: 'color_temperature', command: 'set_color_temperature', args: { kelvin: given - lo > hi - given ? lo : hi } });
  expect('a person sets its colour', r.status === 202, JSON.stringify(r.json));
  r = await call('GET', '/adaptive-lighting');
  expect('the lamp is paused', r.json.following.find((l) => l.device === white.id)?.paused?.includes('color'), JSON.stringify(r.json.following));
  r = await call('POST', '/adaptive-lighting/resume', { device: white.id, part });
  conforms('POST /adaptive-lighting/resume', schema('AdaptiveLight'), r.json);
  expect('the pause is over', r.status === 200 && r.json.paused.length === 0, JSON.stringify(r.json));
  r = await call('POST', '/adaptive-lighting/resume', { device: lamp.id === white.id ? 'd_nothing' : lamp.id, part: 'main' });
  expect('a light that does not follow is not found', r.status === 404 || r.status === 422, JSON.stringify(r.json));
  r = await call('POST', `/changes/${set}/undo`);
  expect('Adaptive Lighting set is undone', r.status === 200, JSON.stringify(r.json));
  r = await call('GET', '/adaptive-lighting');
  expect('nothing follows again', r.json.lights.length === 0 && r.json.following.length === 0, JSON.stringify(r.json));
}

// --- Room Lighting: the hall's lamp run from its motion sensor; motion turns it on at the period's level
// with a run that says why, and its history names Room Lighting; a person's change holds it, released;
// in the record of changes, removed and undone
{
  const rl = schema('RoomLighting');
  const motion = devices.find((d) => d.module_device === 'hall_motion');
  expect('the simulated hall motion sensor is there', !!motion);
  r = await call('GET', '/room-lighting');
  conforms('GET /room-lighting', arrayOf('RoomLighting'), r.json);
  expect('no room runs its lights at first', r.json.length === 0, JSON.stringify(r.json));
  r = await call('PUT', '/room-lighting/p_hall', { lights: [], sensors: [{ device: motion.id, part: 'main' }] });
  expect('Room Lighting without lights is refused', r.status === 422 && r.json.error?.field === '/lights', JSON.stringify(r.json));
  await call('POST', `/devices/${lamp.id}/command`, { part: 'main', capability: 'onoff', command: 'turn_off' });
  await sleep(300);
  const hall = { lights: [{ device: lamp.id, part: 'main' }], sensors: [{ device: motion.id, part: 'main' }], periods: [{ name: 'day', from: '00:00', level: 70 }], hold: 'PT0S' };
  r = await call('PUT', '/room-lighting/p_hall', hall);
  expect('PUT /room-lighting/{id}', r.status === 200, JSON.stringify(r.json));
  conforms('PUT /room-lighting/{id} answers RoomLighting', rl, r.json);
  const set = r.headers.get('x-change');
  r = await call('GET', `/changes/${set}`);
  conforms('Room Lighting set, as a change', schema('Change'), r.json);
  expect('Room Lighting is in the record of changes', r.json.what === 'room_lighting.changed' && r.json.subject?.kind === 'room_lighting' && !r.json.before, JSON.stringify(r.json));
  r = await call('GET', `/devices/${motion.id}/uses`);
  expect("the sensor's uses name Room Lighting", r.json.uses.some((u) => u.in.kind === 'room_lighting' && u.at === '/sensors/0'), JSON.stringify(r.json));
  r = await call('POST', '/modules/sim/setup', { flow: 'event' });
  const flow = r.json.flow_id;
  const which = r.json.step.choices.find((c) => c.title === motion.name) ?? r.json.step.choices.find((c) => c.id.includes('motion'));
  r = await call('POST', `/setup/${flow}/step`, { input: { choice: which.id } });
  const what = r.json.step.choices.find((c) => c.id === 'motion');
  await call('POST', `/setup/${flow}/step`, { input: { choice: what.id } });
  await sleep(1200);
  r = await call('GET', '/room-lighting/p_hall/runs');
  conforms('GET /room-lighting/{id}/runs', arrayOf('RoomLightingRun'), r.json);
  const run = r.json[0];
  expect('motion turned the lamp on, with why', run?.what === 'turned_on' && run.because === 'motion' && run.sensor?.device === motion.id && run.level === 70, JSON.stringify(r.json));
  const values = (await call('GET', `/devices/${lamp.id}/values`)).json;
  expect('the lamp is on at the period\'s level', values.find((x) => x.capability === 'onoff')?.data === true && values.find((x) => x.capability === 'level')?.data === 70, JSON.stringify(values));
  r = await call('GET', `/history/activity?device=${lamp.id}&limit=10`);
  expect("the lamp's history names Room Lighting and its run", r.json.entries.some((a) => a.what === 'command' && a.cause?.id === 'room_lighting/p_hall' && a.cause.parent === run?.id), JSON.stringify(r.json.entries));
  r = await call('PUT', '/room-lighting/p_hall', { ...hall, hold: 'PT30M' });
  await call('POST', `/devices/${lamp.id}/command`, { part: 'main', capability: 'level', command: 'set_level', args: { level: 40 } });
  await sleep(300);
  r = await call('GET', '/room-lighting/p_hall');
  conforms('GET /room-lighting/{id}', rl, r.json);
  expect("a person's change holds it", typeof r.json.state.held_until === 'string' && r.json.last_run?.what === 'held' && r.json.last_run.because === 'by_hand', JSON.stringify(r.json));
  r = await call('POST', '/room-lighting/p_hall/release');
  conforms('POST /room-lighting/{id}/release', rl, r.json);
  expect('the hold is over', r.status === 200 && r.json.state.held_until === undefined, JSON.stringify(r.json));
  r = await call('DELETE', '/room-lighting/p_hall');
  expect('DELETE /room-lighting/{id}', r.status === 204);
  const removed = r.headers.get('x-change');
  r = await call('POST', `/changes/${removed}/undo`);
  expect('a removed Room Lighting comes back', r.status === 200 && r.json.what === 'room_lighting.changed', JSON.stringify(r.json));
  r = await call('GET', '/room-lighting/p_hall');
  expect('and is there again', r.status === 200 && r.json.lights.length === 1, JSON.stringify(r.json));
  r = await call('DELETE', '/room-lighting/p_hall');
  expect('and goes again', r.status === 204);
}

// --- a device replaced: a simulated plug breaks, a new one joins and takes its place for its rule; undone
{
  const old = devices.find((d) => d.module === 'sim' && d.kind === 'plug');
  expect('a simulated plug is there', !!old);
  const rule = {
    format: 1, type: 'rule', id: 'contract_plug_off', name: 'Contract: plug off at night', enabled: true,
    when: [{ id: 'late', kind: 'time', at: '23:30' }],
    then: [{ id: 'off', do: 'command', target: { device: old.id, part: 'main' }, capability: 'onoff', command: 'turn_off' }],
  };
  r = await call('POST', '/automation/rules', rule);
  expect('a rule for the plug is saved', r.status === 201, JSON.stringify(r.json));
  r = await call('POST', '/modules/sim/setup', { flow: 'faults' });
  r = await call('POST', `/setup/${r.json.flow_id}/step`, { input: { choice: 'replace' } });
  expect('the faults flow breaks a device', r.json.step?.kind === 'choice', JSON.stringify(r.json));
  r = await call('POST', `/setup/${r.json.flow_id}/step`, { input: { choice: old.module_device } });
  expect('a new one joins', r.json.step?.kind === 'done', JSON.stringify(r.json));
  let fresh;
  for (let i = 0; i < 25 && !fresh; i++) {
    r = await call('GET', '/devices');
    fresh = r.json.find((d) => d.module === 'sim' && d.module_device === `${old.module_device}_new`);
    if (!fresh) await sleep(200);
  }
  expect('the new plug is a device', !!fresh, JSON.stringify(r.json.map((d) => d.module_device)));
  r = await call('GET', `/devices/${old.id}/uses`);
  expect('GET /devices/{id}/uses', r.status === 200, JSON.stringify(r.json));
  conforms('the uses answer DeviceUses', schema('DeviceUses'), r.json);
  expect('the rule that names the plug is one of its uses', r.json.uses.some((u) => u.in.kind === 'rule' && u.in.id === 'contract_plug_off'), JSON.stringify(r.json.uses));
  r = await call('GET', `/devices/${old.id}/replace/check?with=${fresh.id}`);
  expect('GET /devices/{id}/replace/check', r.status === 200, JSON.stringify(r.json));
  conforms('the check answers a ReplaceCheck', schema('ReplaceCheck'), r.json);
  expect('the check proposes the same parts', r.json.proposed?.main === 'main', JSON.stringify(r.json.proposed));
  expect('the rule is a use the new plug covers', r.json.uses.some((u) => u.in.kind === 'rule' && u.in.id === 'contract_plug_off' && u.covered && u.by === 'main'), JSON.stringify(r.json.uses));
  r = await call('GET', `/devices/${old.id}/replace/check?with=${fresh.id}&parts=main:`);
  expect('with no successor the rule is not covered', r.json.uses.some((u) => u.in.id === 'contract_plug_off' && !u.covered && u.lacks === 'part'), JSON.stringify(r.json.uses));
  r = await call('POST', `/devices/${old.id}/replace`, { with: fresh.id, parts: { main: 'nope' } });
  expect('a mapping to a part the new one lacks is refused', r.status === 422 && r.json.error?.field === '/parts/main', JSON.stringify(r.json));
  r = await call('POST', `/devices/${old.id}/replace`, { with: fresh.id });
  expect('POST /devices/{id}/replace', r.status === 200, JSON.stringify(r.json));
  conforms('a replacement answers Replaced', schema('Replaced'), r.json);
  const replaced = r.headers.get('x-change');
  expect('the replacement names its change', /^c_[0-9]+$/.test(replaced ?? ''), String(replaced));
  expect('the module carried over what it keeps', r.json.carried_over?.state === 'done', JSON.stringify(r.json.carried_over));
  expect('the old plug was removed from the module', r.json.removal?.state === 'removed', JSON.stringify(r.json.removal));
  expect('the device keeps its id and name and has the new hardware', r.json.device?.id === old.id && r.json.device.name === old.name && r.json.device.module_device === fresh.module_device && r.json.device.replacements?.length === 1, JSON.stringify(r.json.device));
  r = await call('GET', `/devices/${fresh.id}`);
  expect('the id the new device had is gone', r.status === 404);
  r = await call('POST', `/devices/${old.id}/command`, { part: 'main', capability: 'onoff', command: 'turn_on' });
  expect('a command reaches the new hardware', r.status === 202, JSON.stringify(r.json));
  await sleep(600);
  r = await call('GET', `/operations/${r.json.id}`);
  expect('and the new plug confirms it', r.json.state === 'confirmed', JSON.stringify(r.json));
  r = await call('GET', `/history/activity?device=${old.id}&limit=10`);
  conformsEach('an activity entry after a replacement', schema('Activity'), r.json.entries);
  expect('the activity marks the replacement', r.json.entries.some((a) => a.what === 'replaced'), JSON.stringify(r.json));
  r = await call('GET', `/changes/${replaced}`);
  conforms('a replacement in the record of changes', schema('Change'), r.json);
  expect('its versions are the hardware', r.json.what === 'device.replaced' && r.json.before?.module_device === old.module_device && r.json.after?.module_device === fresh.module_device, JSON.stringify(r.json));
  r = await call('POST', `/changes/${replaced}/undo`);
  expect('the replacement is undone', r.status === 200 && r.json.undoes === replaced, JSON.stringify(r.json));
  r = await call('GET', `/devices/${fresh.id}`);
  expect('the new device has its own id again', r.status === 200 && r.json.module_device === fresh.module_device, JSON.stringify(r.json));
  r = await call('GET', `/devices/${old.id}`);
  expect('the old device has its old hardware again', r.json.module_device === old.module_device && !r.json.replacements, JSON.stringify(r.json));
  await call('DELETE', '/automation/rules/contract_plug_off');
  await call('DELETE', `/devices/${fresh.id}`);
}

// --- a device that does not answer: back without a report it keeps its last state; reconnected through its module
{
  const fault = async (choice, device) => {
    let f = await call('POST', '/modules/sim/setup', { flow: 'faults' });
    f = await call('POST', `/setup/${f.json.flow_id}/step`, { input: { choice } });
    return call('POST', `/setup/${f.json.flow_id}/step`, { input: { choice: device } });
  };
  const lamp = devices.find((d) => d.module === 'sim' && d.kind === 'light' && d.module_device !== 'hall_lamp');
  expect('a simulated lamp is there', !!lamp);
  r = await fault('offline', lamp.module_device);
  expect('the lamp goes offline', r.json.step?.kind === 'done', JSON.stringify(r.json));
  r = await fault('quiet', lamp.module_device);
  expect('and comes back without a report', r.json.step?.kind === 'done', JSON.stringify(r.json));
  await sleep(300);
  r = await call('GET', `/devices/${lamp.id}/values`);
  const on = r.json.find((v) => v.capability === 'onoff' && v.value === 'on');
  expect('its on/off is its last known state, stale', on?.quality === 'stale' && typeof on.data === 'boolean', JSON.stringify(on));
  r = await fault('offline', lamp.module_device);
  r = await call('GET', '/modules/sim');
  expect('the simulation offers a reconnect conversation', r.json.setup_flows.some((f) => f.id === 'reconnect' && f.purpose === 'reconnect'), JSON.stringify(r.json.setup_flows));
  r = await call('POST', `/devices/${lamp.id}/reconnect`);
  expect('POST /devices/{id}/reconnect', r.status === 200 && r.json.step?.kind === 'progress', JSON.stringify(r.json));
  conforms('its first step', ajv.getSchema('https://home-sm.com/contracts/module-protocol.schema.json#/$defs/setup_step'), r.json);
  const flow = r.json.flow_id;
  let back;
  for (let i = 0; i < 50 && !back; i++) {
    await sleep(200);
    r = await call('GET', `/devices/${lamp.id}`);
    back = r.json.availability === 'online';
  }
  expect('the lamp comes back during the conversation', back, JSON.stringify(r.json));
  await sleep(200);
  r = await call('POST', `/setup/${flow}/step`, { input: {} });
  expect('its end names the lamp', r.json.step?.kind === 'done' && r.json.step.device === lamp.module_device, JSON.stringify(r.json));
  r = await call('GET', `/history/activity?device=${lamp.id}&limit=10`);
  conformsEach('an activity entry after reconnecting', schema('Activity'), r.json.entries);
  expect('the activity says it was reconnected', r.json.entries.some((a) => a.what === 'reconnected'), JSON.stringify(r.json));
  const own = devices.find((d) => d.module === 'machine');
  if (own) {
    r = await call('POST', `/devices/${own.id}/reconnect`);
    expect('this machine is not reconnected', r.status === 422 && r.json.error?.code === 'invalid', JSON.stringify(r.json));
  }
}

// --- a notification also goes to a person's channel: a simulated chat, whose person presses the first button
{
  r = await call('POST', '/modules/sim/setup', { flow: 'add' });
  const flow = r.json.flow_id;
  r = await call('POST', `/setup/${flow}/step`, { input: { choice: 'message_channel' } });
  expect('the simulated module offers a message channel', r.json.step?.kind === 'form', JSON.stringify(r.json));
  r = await call('POST', `/setup/${flow}/step`, { input: { label: 'Family chat' } });
  expect('a simulated message channel is added', r.json.step?.kind === 'done', JSON.stringify(r.json));
  await sleep(500);
  r = await call('GET', '/devices');
  const chat = r.json.find((d) => d.kind === 'message_channel');
  expect('the channel is a device', !!chat, JSON.stringify(r.json.map((d) => d.kind)));
  r = await call('GET', '/people/u_amy/channels');
  conforms('GET /people/{id}/channels', schema('Channels'), r.json);
  expect('no channels at first', r.json.channels?.length === 0, JSON.stringify(r.json));
  r = await call('PUT', '/people/u_amy/channels', { channels: [{ device: lamp.id, part: 'main' }] });
  expect('a lamp is no channel', r.status === 422 && r.json.error.field === '/channels/0/part', JSON.stringify(r.json));
  r = await call('PUT', '/people/u_amy/channels', { channels: [{ device: chat.id, part: 'main' }] });
  conforms('PUT /people/{id}/channels', schema('Channels'), r.json);
  r = await call('GET', '/people/u_amy/channels');
  expect('the channel is kept', r.json.channels?.[0]?.device === chat.id, JSON.stringify(r.json));
  const ask = {
    format: 1, type: 'rule', id: 'contract_ask', name: 'Contract: ask', enabled: true, mode: { kind: 'restart' },
    when: [{ id: 'evening', kind: 'time', at: '21:00' }],
    then: [{ id: 'ask', do: 'notify', to: ['u_amy'], title: [{ text: 'Washing' }], message: [{ text: 'The washing is done.' }],
      actions: [{ label: 'Done', answer: 'done' }, { label: 'Later', answer: 'later' }], wait: 'PT1M' }],
  };
  r = await call('POST', '/automation/rules', ask);
  expect('a rule that asks is saved', r.status === 201, JSON.stringify(r.json));
  r = await call('POST', '/automation/rules/contract_ask/run', {});
  await sleep(1500);
  r = await call('GET', '/automation/rules/contract_ask/traces');
  const step = r.json?.[0]?.steps?.find((s) => s.id === 'ask');
  expect('the answer from the channel ends the wait', step?.result === 'answered', JSON.stringify(r.json?.[0]));
  r = await call('GET', '/notifications');
  conforms('GET /notifications', arrayOf('Notification'), r.json);
  expect('the notification is answered with the first button', r.json[0]?.answered === 'done', JSON.stringify(r.json[0]));
  r = await call('GET', `/history/activity?device=${chat.id}&limit=10`);
  conformsEach('an activity entry of the channel', schema('Activity'), r.json.entries);
  expect(
    'the channel got the message from the rule, with the notification as its reference',
    r.json.entries.some((a) => a.what === 'command' && a.cause?.by === 'rule' && String(a.data?.args?.reference).startsWith('n_') && a.data?.args?.button_1 === 'Done'),
    JSON.stringify(r.json.entries),
  );
  r = await call('PUT', '/people/u_amy/channels', { channels: [] });
  expect('the channels can be emptied', r.json.channels?.length === 0, JSON.stringify(r.json));
  await call('DELETE', '/automation/rules/contract_ask');
}

// --- a camera's still (docs/contracts/api.md, "A camera's still"): a simulated camera's, shared, in memory only
{
  r = await call('POST', '/modules/sim/setup', { flow: 'add' });
  const flow = r.json.flow_id;
  await call('POST', `/setup/${flow}/step`, { input: { choice: 'camera' } });
  r = await call('POST', `/setup/${flow}/step`, { input: { label: 'Yard' } });
  expect('a simulated camera is added', r.json.step?.kind === 'done', JSON.stringify(r.json));
  await sleep(500);
  r = await call('GET', '/devices');
  const camera = r.json.find((d) => d.kind === 'camera');
  expect('the camera is a device', !!camera, JSON.stringify(r.json.map((d) => d.kind)));
  const path = `/devices/${camera?.id}/still`;
  const got = async (query = '', headers = { Cookie: cookie }) => {
    const a = staysOut(`GET ${path}`, await fetch(`${api}${path}${query}`, { headers: { 'X-Requested-With': 'homesm', ...headers } }));
    const bytes = Buffer.from(await a.arrayBuffer());
    return { status: a.status, headers: a.headers, bytes, json: a.headers.get('content-type') === 'application/json' ? JSON.parse(bytes) : undefined };
  };
  let s = await got();
  expect('GET /devices/{id}/still: a JPEG', s.status === 200 && s.headers.get('content-type') === 'image/jpeg' && s.bytes.subarray(0, 3).equals(Buffer.from([0xff, 0xd8, 0xff])), `${s.status} ${s.bytes}`);
  const taken = s.headers.get('x-still-taken');
  expect('with when it was taken, its age and that the camera answers', Math.abs(Date.now() - Date.parse(taken)) < 10_000 && s.headers.get('age') === '0' && s.headers.get('x-still-answering') === 'true', JSON.stringify([...s.headers]));
  expect('a still is one a browser never runs, with no stored copy', s.headers.get('x-content-type-options') === 'nosniff' && s.headers.get('content-security-policy') === "default-src 'none'; sandbox" && s.headers.get('cache-control') === 'private, no-store', JSON.stringify([...s.headers]));
  s = await got('?new=true');
  expect('one younger than 3 s is given again, asked for a new one too', s.headers.get('x-still-taken') === taken, s.headers.get('x-still-taken'));
  s = await got('?part=garage');
  expect('a part that takes none', s.status === 422 && s.json?.error?.code === 'unsupported_command', JSON.stringify(s.json));
  conforms('a part that takes none is an Error', error, s.json);
  s = await got('?panel=pn_notthere');
  expect('a wall panel that is none shows none', s.status === 403 && s.json?.error?.code === 'forbidden', JSON.stringify(s.json));
  s = await got('?every=5');
  expect('a word the still does not know is refused', s.status === 400 || s.status === 422, `${s.status} ${JSON.stringify(s.json)}`);
  r = await call('POST', '/tokens', { name: 'A tool for stills', rights: { home: 'see' } });
  s = await got('', { Authorization: `Bearer ${r.json.secret}` });
  expect('a tool gets no still', s.status === 403 && s.json?.error?.code === 'forbidden', JSON.stringify(s.json));
  await call('DELETE', `/tokens/${r.json.id}`);
  r = await call('GET', `/devices/${lamp.id}/still`);
  expect('a lamp takes none', r.status === 422 && r.json.error.code === 'unsupported_command', JSON.stringify(r.json));
  r = await call('GET', `/history/activity?device=${camera?.id}&limit=50`);
  expect('no still is in the activity log', !JSON.stringify(r.json).includes('snapshot'), JSON.stringify(r.json));
  r = await call('PUT', '/people/u_amy/screen', { format: 2, places: { p_hall: { add: [{ id: 'c_yard', type: 'camera', device: camera?.id, size: 'large' }, { id: 'c_floor', type: 'plan', place: 'p_hall' }] } } });
  expect('a camera’s card and a floor’s are saved', r.status === 200, JSON.stringify(r.json));
  conforms('a layer with a camera’s card and a floor’s', schema('Screen'), r.json);
  await call('DELETE', '/people/u_amy/screen');
}

// --- an AI assistant over MCP (docs/contracts/mcp.md)
r = await call('POST', '/tokens/assistants', { name: 'Contract assistant', level: 'control' });
expect('POST /tokens/assistants', r.status === 201 && typeof r.json.secret === 'string' && r.json.endpoint === '/mcp/v1', JSON.stringify(r.json));
conforms('POST /tokens/assistants answers a Token', schema('Token'), r.json);
const assistant = r.json;
r = await call('POST', '/tokens/assistants', { name: 'Too much', level: 'administer' });
expect('a connection reads or controls, nothing more', r.status === 422 && error(r.json), JSON.stringify(r.json));
r = await call('GET', '/tokens');
conforms('GET /tokens with a connection for an AI assistant', arrayOf('Token'), r.json);
const mcp = async (method, params) => {
  const meta = { 'io.modelcontextprotocol/protocolVersion': '2026-07-28', 'io.modelcontextprotocol/clientCapabilities': {} };
  const headers = {
    Authorization: `Bearer ${assistant.secret}`, 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream',
    'MCP-Protocol-Version': '2026-07-28', 'Mcp-Method': method, ...(params.name ? { 'Mcp-Name': params.name } : {}),
  };
  const res = staysOut(`MCP ${method}`, await fetch(`${base}/mcp/v1`, { method: 'POST', headers, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params: { ...params, _meta: meta } }) }));
  return { status: res.status, json: await res.json().catch(() => null) };
};
r = await mcp('tools/list', {});
expect('MCP tools/list', r.status === 200 && r.json?.result?.tools?.length === 21, JSON.stringify(r.json));
r = await mcp('tools/call', { name: 'send_command', arguments: { device: lamp.id, part: 'main', capability: 'onoff', command: 'turn_on' } });
expect('MCP send_command', r.status === 200 && r.json?.result?.isError === false, JSON.stringify(r.json));
// Drafts: checked, stored switched off and marked, run only dry, used by no
// person's document, changed and withdrawn by the assistant, approved by a
// person's save.
{
  const tool = async (name, args) => (await mcp('tools/call', { name, arguments: args })).json?.result;
  let t = await tool('read_presence', {});
  expect('MCP read_presence says who is home', t?.isError === false && Array.isArray(t.structuredContent.people), JSON.stringify(t)?.slice(0, 300));
  if (t?.structuredContent) conforms('MCP read_presence is a Household', schema('Household'), t.structuredContent);
  t = await tool('read_list', { kind: 'shopping' });
  expect('MCP read_list reads the main shopping list and names it', t?.isError === false && t.content[0].text.includes("the home's main shopping list") && t.structuredContent.list?.kind === 'shopping', JSON.stringify(t)?.slice(0, 300));
  if (t?.structuredContent?.list) conforms('MCP read_list answers a List', schema('List'), t.structuredContent.list);
  t = await tool('read_rule_format', {});
  expect('MCP read_rule_format names the home', t?.isError === false && t.content[0].text.includes(`[${lamp.id}]`) && t.structuredContent.format === 1, JSON.stringify(t)?.slice(0, 300));
  const lampOn = { id: 'on', do: 'command', target: { device: lamp.id, part: 'main' }, capability: 'onoff', command: 'turn_on' };
  const drafted = { format: 1, type: 'routine', id: 'contract_drafted', name: 'Contract: drafted lamp', steps: [lampOn] };
  t = await tool('draft_automation', { document: { ...drafted, steps: [{ ...lampOn, command: 'explode' }] }, why: 'Contract check' });
  expect('MCP draft_automation answers every problem', t?.isError === true && t.structuredContent.error.problems?.some((p) => p.at === '/steps/0/command'), JSON.stringify(t));
  t = await tool('draft_automation', { document: drafted, why: 'Contract check: the lamp on' });
  expect('MCP draft_automation stores a draft', t?.isError === false && t.structuredContent.draft?.connection === assistant.id, JSON.stringify(t));
  r = await call('GET', '/automation/routines/contract_drafted');
  conforms('a draft is an AutomationEntry', schema('AutomationEntry'), r.json);
  expect('a draft is marked with the assistant and why', r.json.state?.draft?.assistant === 'Contract assistant' && r.json.state.draft.why === 'Contract check: the lamp on', JSON.stringify(r.json));
  r = await call('POST', '/automation/routines/contract_drafted/run', {});
  expect('a draft runs only dry', r.status === 409 && error(r.json), JSON.stringify(r.json));
  r = await call('POST', '/automation/routines/contract_drafted/run', { dry: true });
  expect('a draft runs dry', r.status === 202, JSON.stringify(r.json));
  const usesDraft = {
    format: 1, type: 'rule', id: 'contract_uses_draft', name: 'Contract: uses a draft', enabled: true,
    when: [{ id: 'night', kind: 'time', at: '03:00' }], then: [{ id: 'run', do: 'run_routine', routine: 'contract_drafted' }],
  };
  r = await call('POST', '/automation/rules', usesDraft);
  expect('a person’s rule may not use a draft', r.status === 422 && r.json.problems?.some((p) => p.at === '/then/0/routine'), JSON.stringify(r.json));
  t = await tool('change_draft', { type: 'routine', id: 'contract_drafted', document: { ...drafted, name: 'Contract: drafted lamp, changed' } });
  expect('MCP change_draft', t?.isError === false && t.structuredContent.name === 'Contract: drafted lamp, changed', JSON.stringify(t));
  t = await tool('draft_automation', { document: { ...drafted, id: 'contract_withdrawn' }, why: 'Contract check: withdrawn' });
  t = await tool('list_drafts', {});
  expect('MCP list_drafts', t?.structuredContent?.drafts?.length === 2, JSON.stringify(t));
  t = await tool('withdraw_draft', { type: 'routine', id: 'contract_withdrawn' });
  expect('MCP withdraw_draft', t?.isError === false, JSON.stringify(t));
  r = await call('GET', '/automation/routines/contract_withdrawn');
  expect('a withdrawn draft is gone', r.status === 404, JSON.stringify(r.json));
  r = await call('PUT', '/automation/routines/contract_drafted', { ...drafted, name: 'Contract: approved lamp' });
  expect('a person’s save approves a draft', r.status === 200 && r.json.state && !r.json.state.draft, JSON.stringify(r.json));
  conforms('an approved draft is an AutomationEntry', schema('AutomationEntry'), r.json);
  t = await tool('withdraw_draft', { type: 'routine', id: 'contract_drafted' });
  expect('an approved draft is no longer the assistant’s', t?.isError === true && t.structuredContent.error.code === 'forbidden', JSON.stringify(t));
  r = await call('POST', '/automation/rules', usesDraft);
  expect('a rule may use the approved routine', r.status === 201, JSON.stringify(r.json));
  await call('DELETE', '/automation/rules/contract_uses_draft');
  r = await call('DELETE', '/automation/routines/contract_drafted');
  expect('DELETE an approved draft', r.status === 204, JSON.stringify(r.json));
  // A page of the home screen: it waits for the connection's person, who adds it with their own layer and deletes the draft.
  t = await tool('read_page_format', {});
  expect('MCP read_page_format names the home', t?.isError === false && t.content[0].text.includes(`[${lamp.id}]`) && t.structuredContent.format === 1, JSON.stringify(t)?.slice(0, 300));
  const page = { format: 1, type: 'page', id: 'contract_page', name: 'Contract page', icon: 'star', cards: [{ type: 'device', device: lamp.id }, { type: 'clock' }] };
  t = await tool('draft_page', { document: { ...page, cards: [{ type: 'device', device: 'd_nowhere' }, { type: 'web', options: { url: 'https://example.org/' } }] }, why: 'Contract check' });
  expect('MCP draft_page answers the problems of every card', t?.isError === true && ['/cards/0/device', '/cards/1/type'].every((at) => t.structuredContent.error.problems?.some((p) => p.at === at)), JSON.stringify(t));
  t = await tool('draft_page', { document: page, why: 'Contract check: the lamp and the time' });
  expect('MCP draft_page stores a draft', t?.isError === false && t.structuredContent.draft?.connection === assistant.id, JSON.stringify(t));
  t = await tool('change_draft', { type: 'page', id: 'contract_page', document: { ...page, name: 'Contract page, changed' } });
  expect('MCP change_draft changes a page', t?.isError === false && t.structuredContent.name === 'Contract page, changed', JSON.stringify(t));
  t = await tool('list_drafts', {});
  expect('MCP list_drafts lists a page with its document', t?.structuredContent?.drafts?.some((d) => d.type === 'page' && d.document?.cards?.length === 2), JSON.stringify(t));
  r = await call('GET', '/screen/drafts');
  conforms('GET /screen/drafts', arrayOf('PageDraft'), r.json);
  expect('a drafted page says who drafted it and why', r.json.length === 1 && r.json[0].assistant === 'Contract assistant' && r.json[0].why === 'Contract check: the lamp and the time', JSON.stringify(r.json));
  r = await call('GET', '/people/u_amy/screen');
  conforms('a screen with a drafted page waiting is a ScreenLayers', schema('ScreenLayers'), r.json);
  expect('a person’s screen says that a page waits', r.json.drafts === 1, JSON.stringify(r.json));
  r = await call('DELETE', '/screen/drafts/contract_page');
  expect('DELETE /screen/drafts/{id}', r.status === 204, JSON.stringify(r.json));
  r = await call('DELETE', '/screen/drafts/contract_page');
  expect('DELETE a drafted page that is gone', r.status === 404 && error(r.json), JSON.stringify(r.json));
}
await sleep(300);
r = await call('GET', `/history/activity?device=${lamp.id}&limit=5`);
expect(
  'the command names the person and the connection as its cause',
  r.json.entries.some((a) => a.what === 'command' && a.cause?.by === 'person' && a.cause.parent === assistant.id && a.data?.assistant === 'Contract assistant'),
  JSON.stringify(r.json.entries),
);
r = await fetch(`${api}/session`, { headers: { Authorization: `Bearer ${assistant.secret}` } });
expect('the API refuses a connection for an AI assistant', r.status === 401);
r = await call('DELETE', `/tokens/${assistant.id}`);
expect('a connection for an AI assistant ends', r.status === 204);
r = await mcp('tools/list', {});
expect('an ended connection is refused', r.status === 401, JSON.stringify(r.json));

// --- AI assistants from away (docs/contracts/mcp.md, "From anywhere"): the setting, the
// connections, and, against a core on this machine, the sign-in of an assistant with OAuth,
// every answer checked against contracts/schemas/oauth.schema.json. A request from away is one
// whose connection begins with a PROXY line that names a public address, as a relay's tunnel
// passes a visitor on; the core reads that line only from its own machine.
import net from 'node:net';
import { createHash, randomBytes } from 'node:crypto';
{
  r = await call('GET', '/assistants');
  conforms('GET /assistants', schema('Assistants'), r.json);
  expect('assistants may not connect from away until an administrator lets them', r.status === 200 && r.json.away === false, JSON.stringify(r.json));
  r = await call('POST', '/assistants/authorize', { request: { client_id: 'oc_none' } });
  expect('at home the page that asks does not exist', r.status === 404 && error(r.json), JSON.stringify(r.json));
  r = await fetch(`${base}/.well-known/oauth-authorization-server`);
  expect('at home there is no OAuth', r.status === 404);
  r = await call('PATCH', '/assistants', { away: 'yes' });
  expect('the setting is on or off', r.status === 422 && error(r.json), JSON.stringify(r.json));
  r = await call('PATCH', '/assistants', { away: true });
  conforms('PATCH /assistants', schema('Assistants'), r.json);
  expect('an administrator lets assistants connect from away', r.status === 200 && r.json.away === true, JSON.stringify(r.json));

  const here = new URL(base);
  if (['127.0.0.1', 'localhost'].includes(here.hostname)) {
    const port = Number(here.port || 80);
    const fromAway = (method, path, { headers = {}, body } = {}) =>
      new Promise((resolve, reject) => {
        const socket = net.connect(port, here.hostname, () => {
          const head = [
            `${method} ${path} HTTP/1.1`,
            `Host: ${here.host}`,
            'Connection: close',
            ...Object.entries(headers).map(([k, v]) => `${k}: ${v}`),
            ...(body === undefined ? [] : [`Content-Length: ${Buffer.byteLength(body)}`]),
            '',
            '',
          ].join('\r\n');
          socket.write(`PROXY TCP4 203.0.113.7 127.0.0.1 40000 ${port}\r\n${head}${body ?? ''}`);
        });
        const chunks = [];
        socket.on('data', (d) => chunks.push(d));
        socket.on('error', reject);
        socket.on('end', () => {
          const raw = Buffer.concat(chunks).toString('utf8');
          const cut = raw.indexOf('\r\n\r\n');
          const [first, ...lines] = raw.slice(0, cut).split('\r\n');
          const headers = Object.fromEntries(lines.map((l) => [l.slice(0, l.indexOf(':')).toLowerCase(), l.slice(l.indexOf(':') + 1).trim()]));
          let text = raw.slice(cut + 4);
          if (headers['transfer-encoding'] === 'chunked') {
            let out = '';
            for (let rest = text; ; ) {
              const eol = rest.indexOf('\r\n');
              const size = parseInt(rest.slice(0, eol), 16);
              if (!size) break;
              out += rest.slice(eol + 2, eol + 2 + size);
              rest = rest.slice(eol + 2 + size + 2);
            }
            text = out;
          }
          let json = null;
          try {
            json = text ? JSON.parse(text) : null;
          } catch {
            json = text;
          }
          resolve({ status: Number(first.split(' ')[1]), headers, json });
        });
      });
    const oauth = (name) => ajv.getSchema(`https://home-sm.com/contracts/oauth.schema.json#/$defs/${name}`);
    const asJson = { 'Content-Type': 'application/json' };
    const form = (fields) => ({ headers: { 'Content-Type': 'application/x-www-form-urlencoded' }, body: new URLSearchParams(fields).toString() });
    const toolsList = (token) =>
      fromAway('POST', '/mcp/v1', {
        headers: { ...asJson, Authorization: `Bearer ${token}`, 'MCP-Protocol-Version': '2026-07-28', 'Mcp-Method': 'tools/list' },
        body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list', params: { _meta: { 'io.modelcontextprotocol/protocolVersion': '2026-07-28', 'io.modelcontextprotocol/clientCapabilities': {} } } }),
      });

    let a = await fromAway('POST', '/mcp/v1', { headers: asJson, body: '{}' });
    const metadata = /^Bearer resource_metadata="(http:\/\/[^"]+\/\.well-known\/oauth-protected-resource\/mcp\/v1)"$/.exec(a.headers['www-authenticate'] ?? '');
    expect('from away, no token: a 401 that names the resource metadata', a.status === 401 && !!metadata, JSON.stringify(a.headers));
    a = await fromAway('GET', '/.well-known/oauth-protected-resource/mcp/v1');
    conforms('the resource metadata (RFC 9728)', oauth('resource_metadata'), a.json);
    expect('it names the address the client used', a.json?.resource === `${base}/mcp/v1` && metadata?.[1] === `${base}/.well-known/oauth-protected-resource/mcp/v1`, JSON.stringify(a.json));
    a = await fromAway('GET', '/.well-known/oauth-authorization-server');
    conforms('the authorization server metadata (RFC 8414)', oauth('server_metadata'), a.json);
    const issuer = a.json?.issuer;
    expect('the home is its own issuer', issuer === base, JSON.stringify(a.json));
    const redirect = 'https://client.example/callback';
    a = await fromAway('POST', '/oauth/register', { headers: asJson, body: JSON.stringify({ client_name: 'Contract client', redirect_uris: [redirect], token_endpoint_auth_method: 'none' }) });
    expect('POST /oauth/register', a.status === 201, JSON.stringify(a.json));
    conforms('a registration is answered without a secret', oauth('registered'), a.json);
    const client = a.json?.client_id;
    a = await fromAway('POST', '/oauth/register', { headers: asJson, body: JSON.stringify({ redirect_uris: ['http://client.example/callback'] }) });
    expect('a redirect address over plain http is refused', a.status === 400 && a.json?.error === 'invalid_redirect_uri', JSON.stringify(a.json));
    conforms('a refusal is an OAuth error', oauth('error'), a.json);

    const verifier = randomBytes(48).toString('base64url');
    const request = {
      response_type: 'code', client_id: client, redirect_uri: redirect, code_challenge: createHash('sha256').update(verifier).digest('base64url'),
      code_challenge_method: 'S256', resource: `${issuer}/mcp/v1`, scope: 'see control', state: 'contract',
    };
    const page = (decision, change = {}) =>
      fromAway('POST', '/api/v1/assistants/authorize', {
        headers: { ...asJson, Cookie: cookie, 'X-Requested-With': 'homesm' },
        body: JSON.stringify({ request: { ...request, ...change }, ...(decision ? { decision } : {}) }),
      });
    a = await page();
    conforms('the page learns who asks', schema('AssistantAuthorization'), a.json);
    expect('the client by its registration', a.status === 200 && a.json.client?.name === 'Contract client' && a.json.client.host === 'client.example' && a.json.levels?.join() === 'see,control', JSON.stringify(a.json));
    a = await page('control', { redirect_uri: 'https://evil.example/callback' });
    expect('a redirect address that is not the client’s is never sent on', a.status === 422 && a.json?.error?.code === 'redirect_refused' && error(a.json), JSON.stringify(a.json));
    a = await page('control', { resource: 'https://other.example/mcp/v1' });
    expect('a wrong resource is said on the page, and the browser is not sent on to a client that registered itself', a.status === 422 && a.json?.error?.code === 'invalid' && a.json.error.field === '/request/resource' && a.json.redirect === undefined && error(a.json), JSON.stringify(a.json));
    a = await page('deny');
    expect('Cancel tells the client', a.status === 200 && new URL(a.json.redirect ?? 'http://none.invalid/').searchParams.get('error') === 'access_denied', JSON.stringify(a.json));
    a = await page('control');
    conforms('the person allows it', schema('AssistantAuthorization'), a.json);
    const back = new URL(a.json.redirect ?? 'http://none.invalid/');
    const code = back.searchParams.get('code');
    expect('the browser goes to the client with the code, its state and the home’s address', `${back.origin}${back.pathname}` === redirect && !!code && back.searchParams.get('state') === 'contract' && back.searchParams.get('iss') === issuer, a.json.redirect);
    a = await fromAway('POST', '/oauth/token', form({ grant_type: 'authorization_code', code, client_id: client, code_verifier: verifier, redirect_uri: redirect, resource: request.resource }));
    expect('POST /oauth/token exchanges the code', a.status === 200 && a.headers['cache-control'] === 'no-store', JSON.stringify(a.json));
    conforms('the tokens', oauth('tokens'), a.json);
    const tokens = a.json;
    a = await toolsList(tokens?.access_token);
    expect('an MCP call from away with the access token', a.status === 200 && a.json?.result?.tools?.length === 21, JSON.stringify(a.json)?.slice(0, 300));
    r = await call('GET', '/assistants');
    conforms('GET /assistants with a connection made from away', schema('Assistants'), r.json);
    const made = r.json.connections.find((c) => c.away);
    expect('it is listed as from away, with the host that vouches for it', made?.name === 'Contract client' && made.host === 'client.example' && made.level === 'control' && !!made.ends, JSON.stringify(r.json));
    a = await fromAway('POST', '/oauth/token', form({ grant_type: 'refresh_token', refresh_token: tokens?.refresh_token, client_id: client }));
    conforms('a refresh answers new tokens', oauth('tokens'), a.json);
    expect('both are new', a.status === 200 && a.json.access_token !== tokens.access_token && a.json.refresh_token !== tokens.refresh_token, JSON.stringify(a.json));
    a = await toolsList(tokens?.access_token);
    expect('the access token before the refresh no longer serves', a.status === 401 && (a.headers['www-authenticate'] ?? '').includes('invalid_token'), JSON.stringify(a.headers));
    r = await call('DELETE', `/assistants/${made?.id}`);
    expect('DELETE /assistants/{id} withdraws it', r.status === 204, JSON.stringify(r.json));
    a = await fromAway('POST', '/oauth/token', form({ grant_type: 'refresh_token', refresh_token: tokens?.refresh_token, client_id: client }));
    expect('nothing of a withdrawn connection serves', a.status === 400 && a.json?.error === 'invalid_grant', JSON.stringify(a.json));
    conforms('invalid_grant is an OAuth error', oauth('error'), a.json);
    a = await fromAway('POST', '/oauth/revoke', form({ token: tokens?.refresh_token }));
    expect('POST /oauth/revoke answers the same as ever', a.status === 200, JSON.stringify(a.json));
  }
  r = await call('PATCH', '/assistants', { away: false });
  expect('and stops it again', r.status === 200 && r.json.away === false, JSON.stringify(r.json));
}

// --- the description editor's conversation with the described-devices module
{
  const step = ajv.getSchema('https://home-sm.com/contracts/module-protocol.schema.json#/$defs/setup_step');
  r = await call('PATCH', '/modules/described', { enabled: true });
  conforms('PATCH /modules/described', schema('Module'), r.json);
  for (let i = 0; i < 50; i++) {
    r = await call('GET', '/modules/described');
    if (r.json.state === 'running') break;
    await sleep(200);
  }
  expect('the described-devices module runs', r.json.state === 'running', JSON.stringify(r.json));
  expect('it offers the describe conversation', (r.json.setup_flows ?? []).some((f) => f.id === 'describe'), JSON.stringify(r.json));
  r = await call('POST', '/modules/described/setup', { flow: 'describe' });
  conforms('POST /modules/described/setup (describe)', step, r.json);
  const flow = r.json.flow_id;
  expect('the list offers the built-in descriptions', r.json.step?.choices?.some((c) => c.id === 'built-in:tasmota.plug_with_energy_http'), JSON.stringify(r.json));
  r = await call('POST', `/setup/${flow}/step`, { input: { choice: 'built-in:tasmota.plug_with_energy_http' } });
  conforms('a description opened as text', step, r.json);
  const text = r.json.step?.form?.properties?.document?.default ?? '';
  expect('the form holds the description', text.includes('id: tasmota.plug_with_energy_http'), JSON.stringify(r.json));
  r = await call('POST', `/setup/${flow}/step`, { input: { document: text.replace('kind: plug', 'kind: toaster') } });
  conforms('a description with a mistake', step, r.json);
  expect('the mistake is named', r.json.step?.kind === 'error' && r.json.step.text.includes('unknown kind toaster'), JSON.stringify(r.json));
  r = await call('POST', `/setup/${flow}/step`, { input: {} });
  r = await call('POST', `/setup/${flow}/step`, { input: { document: text } });
  conforms('a correct description', step, r.json);
  expect('a correct description can be tried and saved', ['try', 'save'].every((c) => r.json.step?.choices?.some((x) => x.id === c)), JSON.stringify(r.json));
  r = await call('PATCH', '/modules/described', { enabled: false });
  expect('the described-devices module is turned off again', r.status === 200, JSON.stringify(r.json));
}

// --- a set-up step's QR code, drawn by the core as an SVG picture
r = await call('POST', '/qr', { text: 'tuyaSmart--qrLogin?token=AYk3hD2bS8CqWm' });
expect(
  'POST /qr answers an SVG picture',
  r.status === 200 && r.headers.get('content-type') === 'image/svg+xml' && /^<svg [^>]*viewBox="0 0 37 37"/.test(String(r.json)),
  `${r.status} ${r.headers.get('content-type')}`,
);
expect('a QR code is not kept by the browser', r.headers.get('cache-control') === 'no-store');
r = await call('POST', '/qr', { text: 'x'.repeat(501) });
expect('a text too long for a QR code is refused', r.status === 422, JSON.stringify(r.json));
conforms('422 has the error shape', error, r.json);

// --- the CalDAV address a phone's calendar program is given (not linked: the address asked at)
r = await call('GET', '/calendar/dav');
conforms('GET /calendar/dav', schema('CalendarDav'), r.json);
expect('the CalDAV address is where the request came, ending in /dav/', r.json.url === `${base}/dav/` && r.json.remote === false, JSON.stringify(r.json));

// --- several homes (Multihome): the switch, the Homes page, the home at a glance, a code, the links
// (docs/contracts/api.md, "Several homes"); linking two cores is tested with two (crates/homesm/tests/multihome.rs)
r = await call('GET', '/system/summary');
conforms('GET /system/summary', schema('HomeSummary'), r.json);
r = await call('GET', '/session');
const me = r.json.person.id;
expect('without Multihome the session says nothing of it', r.json.multihome === undefined, JSON.stringify(r.json));
r = await call('GET', '/homes');
expect('the Homes page needs Multihome on', r.status === 403 && r.json.error.code === 'multihome_off', JSON.stringify(r.json));
conforms('403 multihome_off has the error shape', error, r.json);
r = await call('GET', '/modules/homes');
expect('without a link the module of other homes does not run', r.json.enabled === false && r.json.state === 'stopped', JSON.stringify(r.json));
r = await call('GET', `/people/${me}/multihome`);
conforms('GET /people/{id}/multihome', schema('Multihome'), r.json);
r = await call('PUT', `/people/${me}/multihome`, { on: true });
conforms('PUT /people/{id}/multihome', schema('Multihome'), r.json);
expect('Multihome is on', r.json.on === true);
r = await call('GET', '/session');
conforms('GET /session with Multihome', schema('Session'), r.json);
expect('the session says so', r.json.multihome === true);
r = await call('GET', '/homes');
conforms('GET /homes', ajv.compile({ type: 'object', required: ['homes', 'limit'], properties: { homes: { type: 'array', items: { $ref: 'openapi#/components/schemas/HomeCard' } }, limit: { type: 'integer' } } }), r.json);
expect('this home alone', r.json.homes.length === 1 && r.json.homes[0].here === true, JSON.stringify(r.json));
r = await call('POST', '/homes/codes', {});
conforms('POST /homes/codes', schema('HomeCode'), r.json);
expect('a code for the administrator', r.status === 201 && r.json.person === me, JSON.stringify(r.json));
r = await call('POST', '/homes/join', { code: 'zzzz-zzzz-zzzz', home: { id: 'h_contractcheck', name: 'Elsewhere' } });
expect('a wrong code is refused', r.status === 422 && r.json.error.field === '/code', JSON.stringify(r.json));
conforms('422 has the error shape', error, r.json);
r = await call('POST', '/homes', { address: 'https://192.168.1.20:8080', code: 'abcd-efgh-jkmn' });
expect('an address is plain HTTP', r.status === 422 && r.json.error.field === '/address', JSON.stringify(r.json));
r = await call('POST', '/homes', { address: 'http://127.0.0.1:9', code: 'abcd-efgh-jkmn' });
expect('a home that does not answer', r.status === 502 && r.json.error.code === 'home_unreachable', JSON.stringify(r.json));
conforms('502 home_unreachable has the error shape', error, r.json);
r = await call('GET', '/homes/granted');
conforms('GET /homes/granted', arrayOf('GrantedLink'), r.json);
r = await call('GET', '/homes/l_nosuchlink0');
expect('a link this person does not hold', r.status === 404, JSON.stringify(r.json));
r = await call('PUT', `/people/${me}/multihome`, { on: false });
expect('Multihome is off again', r.json.on === false);

// --- the installation: a household, a building for a while, a household again
{
  r = await call('GET', '/installation');
  conforms('GET /installation', schema('Installation'), r.json);
  expect('an installation is a household until a building is chosen', r.json.use === 'household' && !r.json.installation, JSON.stringify(r.json));
  r = await call('GET', '/installation/people');
  expect('a household has no building pages', r.status === 403 && r.json.error?.code === 'installation_only', JSON.stringify(r.json));
  conforms('403 installation_only has the error shape', error, r.json);
  r = await call('PATCH', '/installation', { use: 'building', kinds: { p_home: 'common' } });
  conforms('PATCH /installation to a building', schema('Installation'), r.json);
  expect('a building, run by its administrator', r.json.use === 'building' && r.json.installation === 'administer' && r.json.homes[0].kind === 'common', JSON.stringify(r.json));
  r = await call('POST', '/installation/homes', { name: 'Contract flat', kind: 'residence' });
  conforms('POST /installation/homes in a building', schema('InstallationHome'), r.json);
  expect('a new flat is vacant', r.status === 201 && r.json.occupied === false && r.json.open === true, JSON.stringify(r.json));
  expect('a flat has its limits', r.json.limits?.devices === 100 && r.json.limits?.values === 1000 && r.json.values === 0, JSON.stringify(r.json));
  const flat = r.json.id;
  r = await call('PATCH', `/installation/homes/${flat}`, { limits: { devices: 200 } });
  conforms('PATCH /installation/homes/{id} raises its limits', schema('InstallationHome'), r.json);
  expect('a flat\'s limit raised', r.json.limits?.devices === 200 && r.json.limits?.values === 1000, JSON.stringify(r.json));
  r = await call('PATCH', `/installation/homes/${flat}`, { limits: { values: 6000 } });
  expect('within the installation\'s', r.status === 422, JSON.stringify(r.json));
  r = await call('POST', '/installation/grants', { home: 'p_home', to: flat, device: lamp.id, right: 'control' });
  conforms('POST /installation/grants', schema('Grant'), r.json);
  expect('the common areas share the lamp', r.status === 201, JSON.stringify(r.json));
  const grant = r.json.id;
  r = await call('GET', '/installation/grants');
  conforms('GET /installation/grants', arrayOf('Grant'), r.json);
  r = await call('GET', `/homes/${flat}/api/devices`);
  conforms('a flat lists what is shared with it', arrayOf('Device'), r.json);
  expect('the shared lamp, with its share', r.json.some((d) => d.id === lamp.id && d.shared?.right === 'control' && !d.place), JSON.stringify(r.json));
  // The flat's command to it is in the flat's log, and the building's, caused by the building there.
  r = await call('POST', `/homes/${flat}/api/devices/${lamp.id}/command`, { part: 'main', capability: 'onoff', command: 'turn_on' });
  expect('the flat commands the shared lamp', r.status === 202, JSON.stringify(r.json));
  await sleep(300);
  r = await call('GET', `/homes/${flat}/api/history/activity?device=${lamp.id}&limit=20`);
  conforms('the flat\'s log of a shared device', arrayOf('Activity'), r.json.entries);
  expect('the flat\'s own command alone', r.json.entries.length >= 1 && r.json.entries.every((a) => a.what === 'command' && a.data?.asked_in === flat), JSON.stringify(r.json.entries.slice(0, 3)));
  r = await call('GET', `/history/activity?device=${lamp.id}&limit=20`);
  conforms('the common areas\' log', arrayOf('Activity'), r.json.entries);
  expect('the flat\'s command, caused by the building', r.json.entries.some((a) => a.data?.asked_in === flat && a.cause?.by === 'building'), JSON.stringify(r.json.entries.slice(0, 3)));
  r = await call('DELETE', `/installation/grants/${grant}`);
  expect('a grant withdrawn', r.status === 204, `${r.status}`);
  r = await call('GET', '/installation/people');
  conforms('GET /installation/people', arrayOf('InstallationPerson'), r.json);
  r = await call('GET', '/installation/devices');
  conforms('GET /installation/devices', arrayOf('InstallationDevice'), r.json);
  // A home starts with energy off (energy/switch.rs): the flat has no Energy device (energy/device.rs) until energy is
  // turned on there, by an administrator of the installation through the flat's own path.
  let energyDevices = r.json.filter((d) => d.kind === 'home_energy');
  expect('every device with its home, none of energy in the flat', r.json.length >= 1 && r.json.every((d) => d.kind === 'home_energy' || d.home === 'p_home') && !energyDevices.some((d) => d.home === flat), JSON.stringify(r.json.filter((d) => d.kind !== 'home_energy' && d.home !== 'p_home')));
  r = await call('PATCH', `/homes/${flat}/api/system`, { energy_on: true });
  expect('energy turned on in the flat', r.status === 200 && r.json.energy_on === true, JSON.stringify(r.json));
  r = await call('GET', '/installation/devices');
  energyDevices = r.json.filter((d) => d.kind === 'home_energy');
  expect('the flat has its Energy device once energy is on there', new Set(energyDevices.map((d) => d.home)).size === energyDevices.length && energyDevices.some((d) => d.home === flat), JSON.stringify(energyDevices));
  r = await call('PATCH', `/installation/devices/${lamp.id}`, { fixture: true });
  expect('a fixture is a flat\'s', r.status === 422, JSON.stringify(r.json));
  // Moving in with an invitation, and out again.
  r = await call('POST', `/installation/homes/${flat}/invitations`, { name: 'Contract resident' });
  conforms('POST /installation/homes/{id}/invitations', schema('Invitation'), r.json);
  expect('an invitation shows its code once', r.status === 201 && /^[0-9a-z]{4}-[0-9a-z]{4}-[0-9a-z]{4}$/.test(r.json.code ?? ''), JSON.stringify(r.json));
  const code = r.json.code;
  r = await call('GET', `/installation/homes/${flat}/invitations`);
  conforms('GET /installation/homes/{id}/invitations', arrayOf('Invitation'), r.json);
  expect('waiting, without its code', r.json.length === 1 && !r.json[0].code, JSON.stringify(r.json));
  const building = cookie;
  cookie = '';
  r = await call('POST', '/invitations/accept', { code: 'zzzz-zzzz-zzzz', user: 'resident', password: 'a long enough password' });
  expect('a wrong code', r.status === 422 && r.json.error?.field === '/code', JSON.stringify(r.json));
  r = await call('POST', '/invitations/accept', { code, user: 'resident', password: 'a long enough password' });
  conforms('POST /invitations/accept', schema('Session'), r.json);
  expect('the resident runs the flat', r.status === 201 && r.json.home === flat && r.json.rights?.home === 'administer', JSON.stringify(r.json));
  r = await call('GET', '/set-aside');
  conforms('GET /set-aside', arrayOf('SetAside'), r.json);
  r = await call('GET', '/move-out');
  conforms('GET /move-out', schema('MoveOut'), r.json);
  expect('the check names who leaves', r.json.people?.length === 1 && r.json.people[0].stays === false, JSON.stringify(r.json));
  r = await call('GET', '/export');
  conforms('GET /export', schema('HomeExport'), r.json);
  cookie = building;
  r = await call('GET', `/homes/${flat}/api/devices`);
  expect('an occupied flat is closed to the building', r.status === 404, `${r.status}`);
  r = await call('POST', `/installation/homes/${flat}/move-out`, { at: new Date(Date.now() + 86400000).toISOString() });
  conforms('POST /installation/homes/{id}/move-out at a time', schema('MoveOut'), r.json);
  expect('a move-out waits for its time', !!r.json.at, JSON.stringify(r.json));
  r = await call('DELETE', `/installation/homes/${flat}/move-out`);
  expect('a move-out withdrawn', r.status === 204, `${r.status}`);
  r = await call('POST', `/installation/homes/${flat}/move-out`, {});
  conforms('POST /installation/homes/{id}/move-out now', schema('Operation'), r.json);
  expect('a move-out runs now', r.status === 202 && r.json.kind === 'move_out', JSON.stringify(r.json));
  for (let i = 0; i < 50; i++) {
    const o = await call('GET', '/installation');
    if (o.json.homes.find((h) => h.id === flat)?.occupied === false) break;
    await sleep(100);
  }
  r = await call('GET', '/installation');
  expect('the flat is vacant again', r.json.homes.find((h) => h.id === flat)?.occupied === false, JSON.stringify(r.json));
  r = await call('PATCH', `/installation/homes/${flat}`, { paused: true });
  conforms('PATCH /installation/homes/{id} pauses its rules', schema('InstallationHome'), r.json);
  expect('the pause says who and when', !!r.json.paused?.at && !!r.json.paused?.by, JSON.stringify(r.json));
  r = await call('GET', '/session');
  conforms('GET /session in a building', schema('Session'), r.json);
  expect('the session says it is a building', r.json.use === 'building' && r.json.installation === 'administer', JSON.stringify(r.json));
  r = await call('PATCH', '/installation', { use: 'household' });
  expect('a building with two homes stays one', r.status === 409, JSON.stringify(r.json));
  r = await call('DELETE', `/installation/homes/${flat}`);
  expect('a vacant flat is removed', r.status === 204, `${r.status}`);
  r = await call('PATCH', '/installation', { use: 'household' });
  conforms('PATCH /installation back to a household', schema('Installation'), r.json);
  expect('a household again', r.json.use === 'household', JSON.stringify(r.json));
  r = await call('GET', '/session');
  expect('its administrator administers it again', r.json.rights?.home === 'administer' && !r.json.use, JSON.stringify(r.json));
}

// --- moving a home: its package, the check of bringing it in, removing a home that moved away
// (docs/contracts/api.md, "Moving a home"). Bringing a home in and restoring one restart the core:
// they are tested with cores of their own (crates/homesm-core/src/moving/tests.rs).
{
  r = await call('POST', '/installation/homes', { name: 'Contract cottage' });
  expect('a home to move', r.status === 201, JSON.stringify(r.json));
  const cottage = r.json.id;
  r = await call('POST', `/homes/${cottage}/api/places`, { name: 'Porch', type: 'room', parent: cottage });
  expect('a room in it', r.status === 201, JSON.stringify(r.json));
  r = await call('PATCH', `/installation/homes/${cottage}`, { time_zone: 'Europe/London', location: { latitude: 50.12, longitude: -5.53 } });
  expect('a time zone of its own', r.status === 200, JSON.stringify(r.json));
  r = await call('GET', `/homes/${cottage}/api/package?history=true`);
  expect('GET /package', r.status === 200 && r.headers.get('content-type') === 'application/x-ndjson', `${r.status} ${r.headers.get('content-type')}`);
  const text = String(r.json);
  const lines = text.trim().split('\n').map((l) => JSON.parse(l));
  const line = schema('HomePackageLine');
  conformsEach("a package's line", line, lines, (l) => Object.keys(l)[0]);
  expect(
    'a package begins with its head and ends with its count',
    lines[0].package?.format === 2 && lines[0].package.home.id === cottage && lines.at(-1).end?.lines === lines.length - 1,
    text.slice(0, 300),
  );
  expect('a package carries the home’s own time zone and location', lines[0].package?.home?.time_zone === 'Europe/London' && lines[0].package.home.location?.latitude === 50.12, text.slice(0, 300));
  expect('a package holds no secret', !/password|argon2|"rights"|second_step|"token"/.test(text), text.slice(0, 300));
  r = await call('POST', '/installation/import', text, { raw: true, type: 'application/x-ndjson' });
  conforms('POST /installation/import', schema('HomeImport'), r.json);
  expect('the check says what comes in and where it may go', r.status === 201 && r.json.into.includes('new') && r.json.places === 2 && r.json.name_taken === true && r.json.home.time_zone === 'Europe/London', JSON.stringify(r.json));
  r = await call('GET', '/installation/import');
  conforms('GET /installation/import', schema('HomeImport'), r.json);
  r = await call('POST', '/installation/import', 'not a package', { raw: true, type: 'application/x-ndjson' });
  expect('what is not a package is refused', r.status === 422 && error(r.json), JSON.stringify(r.json));
  r = await call('DELETE', '/installation/import');
  expect('DELETE /installation/import', r.status === 204, `${r.status}`);
  r = await call('GET', '/installation/import');
  expect('no package waits', r.status === 404, `${r.status}`);
  r = await call('GET', '/installation/homes/p_home/move-away');
  expect('the first home is not moved away', r.status === 409 && error(r.json), JSON.stringify(r.json));
  r = await call('GET', `/installation/homes/${cottage}/move-away`);
  conforms('GET /installation/homes/{id}/move-away', schema('MoveAway'), r.json);
  expect('a home that keeps no chat file says so', r.json.chat === false, JSON.stringify(r.json));
  r = await call('POST', `/installation/homes/${cottage}/move-away`);
  conforms('POST /installation/homes/{id}/move-away', schema('Operation'), r.json);
  expect('moving away runs', r.status === 202 && r.json.kind === 'move_away', JSON.stringify(r.json));
  for (let i = 0; i < 50; i++) {
    const o = await call('GET', '/installation');
    if (!o.json.homes.some((h) => h.id === cottage)) break;
    await sleep(100);
  }
  r = await call('GET', '/installation');
  expect('the home moved away is gone', !r.json.homes.some((h) => h.id === cottage), JSON.stringify(r.json));
}

// --- a home's own time zone and location: nothing of it with one home; another home's own, its System, the record of changes, back to the installation's
{
  r = await call('GET', '/installation');
  expect('one home has no time zone of its own to show', r.json.homes.length === 1 && !('time_zone' in r.json.homes[0]) && !('effective' in r.json.homes[0]), JSON.stringify(r.json));
  r = await call('GET', '/system');
  expect('nor does its System', r.json.own_time_zone === undefined && r.json.own_location === undefined, JSON.stringify(r.json));
  const zone = r.json.time_zone;
  r = await call('PATCH', '/installation/homes/p_home', { time_zone: 'Asia/Tokyo' });
  expect("the first home's are the installation's", r.status === 422 && r.json.error?.field === '/time_zone', JSON.stringify(r.json));
  conforms('422 has the error shape', error, r.json);
  r = await call('POST', '/installation/homes', { name: 'Contract cottage' });
  conforms('POST /installation/homes, a second home', schema('InstallationHome'), r.json);
  const cottage = r.json.id;
  expect("a new home uses the installation's", r.json.time_zone === null && r.json.location === null && r.json.effective?.time_zone === zone, JSON.stringify(r.json));
  r = await call('PATCH', `/installation/homes/${cottage}`, { time_zone: 'Europe/London', location: { latitude: 50.12, longitude: -5.53 } });
  conforms('PATCH /installation/homes/{id} with its own time zone and location', schema('InstallationHome'), r.json);
  expect('its own are in effect', r.json.time_zone === 'Europe/London' && r.json.effective?.time_zone === 'Europe/London' && r.json.effective?.location?.longitude === -5.53, JSON.stringify(r.json));
  r = await call('GET', '/installation');
  conforms('GET /installation with a home of its own time', schema('Installation'), r.json);
  r = await call('GET', `/homes/${cottage}/api/system`);
  conforms('GET /system of a home with its own time', schema('System'), r.json);
  expect('its System has its zone, location and sun', r.json.time_zone === 'Europe/London' && r.json.own_time_zone === true && r.json.own_location === true && typeof r.json.sun?.up === 'boolean', JSON.stringify(r.json));
  r = await call('GET', '/system');
  expect("the first home's System is as it was", r.json.time_zone === zone && r.json.own_time_zone === undefined, JSON.stringify(r.json));
  r = await call('PATCH', `/installation/homes/${cottage}`, { time_zone: 'Mars/Olympus' });
  expect('an unknown zone is refused', r.status === 422 && r.json.error?.field === '/time_zone', JSON.stringify(r.json));
  r = await call('GET', '/changes');
  const ch = r.json.entries?.find((c) => c.what === 'home.changed');
  expect('the record of changes holds it', ch?.subject?.kind === 'home' && ch?.undo === 'possible', JSON.stringify(ch));
  r = await call('GET', `/changes/${ch?.id}`);
  conforms("GET /changes/{id} of a home's time", schema('Change'), r.json);
  expect('with its versions', r.json.after?.time_zone === 'Europe/London' && r.json.before?.format === 1, JSON.stringify(r.json));
  for (const [body, field] of [[{ time_zone: 'Asia/Tokyo' }, '/time_zone'], [{ location: { latitude: 40.71, longitude: -74.01 } }, '/location']]) {
    r = await call('PATCH', `/homes/${cottage}/api/system`, body);
    expect(`PATCH /system in another home than the first leaves the installation's ${field.slice(1)} alone`, r.status === 422 && r.json.error?.code === 'invalid' && r.json.error?.field === field, JSON.stringify(r.json));
    conforms('422 has the error shape', error, r.json);
  }
  r = await call('GET', '/system');
  expect("the installation's time zone did not move", r.json.time_zone === zone, JSON.stringify(r.json));
  r = await call('PATCH', `/homes/${cottage}/api/installation/homes/${cottage}`, { time_zone: 'America/New_York', location: { latitude: 40.71, longitude: -74.01 } });
  conforms("PATCH /installation/homes/{id} from that home's Settings › Home", schema('InstallationHome'), r.json);
  expect('its own, through its own path', r.json.time_zone === 'America/New_York' && r.json.effective?.location?.latitude === 40.71, JSON.stringify(r.json));
  r = await call('PATCH', `/installation/homes/${cottage}`, { time_zone: null, location: null });
  conforms("PATCH /installation/homes/{id} back to the installation's", schema('InstallationHome'), r.json);
  expect("back to the installation's", r.json.time_zone === null && r.json.location === null && r.json.effective?.time_zone === zone, JSON.stringify(r.json));
  r = await call('DELETE', `/installation/homes/${cottage}`);
  expect('the cottage is removed', r.status === 204, `${r.status}`);
  r = await call('GET', '/installation');
  expect('one home again, as it was', r.json.homes.length === 1 && !('time_zone' in r.json.homes[0]), JSON.stringify(r.json));
}

// --- the marketplace (docs/contracts/api.md, "The marketplace"): it has a list or says why it has
// none; nothing is installed that no catalogue lists
{
  r = await call('GET', '/marketplace');
  conforms('GET /marketplace', schema('Marketplace'), r.json);
  expect('the marketplace has a list or says why it has none', ['ready', 'unreachable', 'refused'].includes(r.json.state), JSON.stringify(r.json).slice(0, 300));
  r = await call('POST', '/marketplace/items/homesm.no_such_item/install', { version: '1.0.0' });
  expect(
    'an item no held catalogue lists is not installed',
    (r.status === 503 && r.json.error.code === 'catalogue_unavailable') || (r.status === 404 && r.json.error.code === 'not_found'),
    JSON.stringify(r.json),
  );
  r = await call('DELETE', '/marketplace/items/homesm.no_such_item');
  expect('an item that is not installed is not removed', r.status === 404 && r.json.error.code === 'not_found', JSON.stringify(r.json));
}

// --- catalogue, backups
r = await call('GET', '/catalogue');
conforms('GET /catalogue', schema('Catalogue'), r.json);
r = await call('POST', '/system/backups');
conforms('POST /system/backups', schema('Operation'), r.json);
await sleep(1500);
r = await call('GET', '/system/backups');
expect('a backup is listed', r.status === 200 && r.json.length >= 1, JSON.stringify(r.json));
if (r.json.length) conforms('a backup', schema('Backup'), r.json[0]);
// One home of it, to restore (docs/contracts/api.md, "Restoring one home from a backup").
if (r.json.length) {
  const id = r.json[0].id;
  r = await call('GET', `/system/backups/${id}/homes`);
  conforms('GET /system/backups/{id}/homes', schema('BackupHomes'), r.json);
  expect('a backup of this installation, with its homes', r.json.installation === 'same' && r.json.homes.some((h) => h.id === 'p_home' && h.here), JSON.stringify(r.json));
  r = await call('GET', `/system/backups/${id}/homes/p_home`);
  conforms('GET /system/backups/{id}/homes/{home}', schema('HomeRestore'), r.json);
  expect('restoring the first home is checked', r.json.here === true && r.json.fixtures_only === false, JSON.stringify(r.json));
  expect('a chat file the home keeps stays as it is', r.json.chat === 'kept', JSON.stringify(r.json));
  const whole = await fetch(`${api}/system/backups/${id}`, { headers: { Cookie: cookie } }).then((x) => x.arrayBuffer()).then((b) => Buffer.from(b));
  expect('the backup holds the home’s chat file', whole.includes(Buffer.from('chat/p_home/chat.db')), 'chat/p_home/chat.db is not in it');
  const tar = await fetch(`${api}/system/backups/${id}`, { headers: { Cookie: cookie } }).then((x) => x.arrayBuffer());
  r = await call('POST', '/system/backups/uploaded', Buffer.from(tar), { raw: true, type: 'application/x-tar' });
  conforms('POST /system/backups/uploaded', schema('BackupHomes'), r.json);
  expect('a backup sent is kept as uploaded', r.status === 201 && r.json.backup === 'uploaded', JSON.stringify(r.json));
  r = await call('GET', '/system/backups/uploaded/homes/p_home');
  conforms('GET /system/backups/uploaded/homes/{home}', schema('HomeRestore'), r.json);
}

// --- chat does not move: a home that keeps a chat file is neither moved away nor removed until its
// chat is erased, with its 7 days (docs/contracts/api.md, "Chat kept in HomeSM", "Moving"); the last
// of the checks of homes, since the home stays
{
  r = await call('POST', '/installation/homes', { name: 'Chat cottage' });
  const chatty = r.json.id;
  r = await call('PUT', `/homes/${chatty}/api/chat`, { on: true });
  expect('chat on in another home', r.status === 200 && r.json.on === true, JSON.stringify(r.json));
  r = await call('GET', `/installation/homes/${chatty}/move-away`);
  conforms('GET /installation/homes/{id}/move-away of a home that keeps chat', schema('MoveAway'), r.json);
  expect('the check says the home keeps a chat file', r.json.chat === true, JSON.stringify(r.json));
  r = await call('POST', `/installation/homes/${chatty}/move-away`);
  expect('a home that keeps chat is not moved away', r.status === 409 && r.json?.error?.code === 'conflict', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  r = await call('DELETE', `/installation/homes/${chatty}`);
  expect('a home that keeps chat is not removed', r.status === 409 && r.json?.error?.code === 'conflict', `${r.status} ${JSON.stringify(r.json)}`);
  expect('the refusal names chat (field /chat)', r.json?.error?.field === '/chat', JSON.stringify(r.json));
  conforms('the refusal is an Error', error, r.json);
  r = await call('GET', '/installation');
  expect('it is still a home', r.json.homes.some((h) => h.id === chatty), JSON.stringify(r.json));
}

// --- sign-out
r = await call('POST', '/session/sign-out');
expect('POST /session/sign-out', r.status === 204);
r = await call('GET', '/session');
expect('signed out', r.status === 401);

expect(`each of the ${answers} answers read tells search engines to stay out (X-Robots-Tag: ${ROBOTS})`, letIn.size === 0, `${letIn.size} did not, among them ${[...letIn].slice(0, 10).join(', ')}`);

if (problems.length) {
  console.error(`API contract check: ${problems.length} of ${checks} checks failed`);
  for (const p of problems) console.error(`  - ${p}`);
  process.exit(1);
}
console.log(`API contract check: ${checks} checks: OK`);
