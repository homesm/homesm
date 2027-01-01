// Energy as a switch of each home (docs/contracts/api.md, "Energy is a
// switch"; energy/off.tsx): while it is off, the Energy page is one card
// that says what Energy does, with Turn on for an administrator of the home
// (`PATCH /system` with `energy_on`) and for anyone else that an
// administrator can turn it on, and reads nothing under /energy; the home
// screen's energy card is hidden, there while the screen is arranged saying
// that energy is off; a rule whose entry says `energy_off` says why it does
// not fire; Settings › Energy has the switch; devices that just arrived and
// count something for the home's energy offer to turn it on; and a request
// the core answers `409 energy_off` turns the page to energy off, said as
// such, never as an error, and so does the topic `energy` refused with it.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Route, Router, Switch } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, load, refused, requests, settle, sockets } from './harness.mjs';

// The chart and the flow picture are drawn at their box's width; the test's page has none.
globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};

let live, system, format, screen, errors, client, EnergyPage, CardCell, AutomationPage, EnergySetupSection, Arrivals;
const part = (id, caps) => ({ id, capabilities: caps.map((capability) => ({ capability })) });
const plug = { id: 'd_plug', name: 'Fridge plug', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'power_measurement', 'energy_meter'])] };
const lamp = { id: 'd_lamp', name: 'Hall lamp', module: 'zigbee', kind: 'light', parts: [part('main', ['onoff'])] };
const admin = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
const member = { person: { id: 'u_bo', name: 'Bo' }, rights: { home: 'configure' } };
const home = { name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'] };
const iso = (ms) => new Date(ms).toISOString();
const DAY = Date.parse('2026-11-24T00:00:00Z');
/** An answer of `GET /energy`. */
const use = {
  from: iso(DAY),
  to: iso(DAY + 24 * 3600e3),
  currency: 'EUR',
  price: 'fixed',
  measured_wh: 4000,
  estimated_wh: 0,
  energy_cost: 1.2,
  cost: 1.2,
  days: [{ start: iso(DAY), measured_wh: 4000, estimated_wh: 0, cost: 1.2 }],
  parts: [{ device: 'd_plug', part: 'main', wh: 4000, cost: 1.2, estimated: false }],
  unmetered: [],
};

/** The core: `PATCH /system` answers the home with what it set; `/energy` its answer, or `energyAnswer` in its place; anything else empty. */
let energyAnswer = null;
function core() {
  answers((method, path, body) => {
    if (method === 'PATCH' && path === '/system') return { ...system.system.peek(), ...body };
    if (path.startsWith('/energy')) return energyAnswer ?? (/^\/energy(\?|$)/.test(path) ? use : refused(500, 'internal'));
    if (path === '/devices') return live.devices.value;
    if (path === '/places' || path === '/people') return [];
    if (path === '/automation/health') return { documents: [] };
    return {};
  });
}
/** Every request under /energy since the test began. */
const energyAsks = () => requests.filter((r) => r.path.startsWith('/energy')).map((r) => `${r.method} ${r.path}`);

const drawn = [];
async function shown(vnode, path = '/') {
  const loc = memoryLocation({ path, record: true });
  const at = await draw(h(Router, { hook: loc.hook }, vnode));
  drawn.push(at);
  await settle(300);
  return at;
}
/** The Energy page at a route, as the app's two routes draw it. */
const energyPage = (path = '/energy') => shown(h(Switch, null, h(Route, { path: '/energy', component: EnergyPage }), h(Route, { path: '/energy/:tab', component: EnergyPage })), path);
const button = (at, text) => at.all((n) => n.localName === 'button' && (n.textContent === text || n.attributes['aria-label'] === text))[0];
const alerts = (at) => at.all((n) => n.attributes.role === 'alert');
const tablist = (at) => at.all((n) => n.attributes.role === 'tablist')[0];
const energyOn = (on) => system.setSystem({ ...home, energy_on: on, energy: { price_per_kwh: 0.3, currency: 'EUR' } });

const WHAT = 'Energy shows what your home uses and what it costs';
const ASK = 'An administrator of the home can turn it on.';
const WHY = 'It reads the home’s energy figures, and energy is off in this home: it does not fire until energy is turned on.';

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  screen = await load('/src/home/screen.ts');
  errors = await load('/src/state/errors.ts');
  client = await load('/src/api/client.ts');
  system.people.value = [];
  ({ EnergyPage } = await load('/src/pages/Energy.tsx'));
  ({ CardCell } = await load('/src/home/Card.tsx'));
  ({ AutomationPage } = await load('/src/pages/Automation.tsx'));
  ({ EnergySetupSection } = await load('/src/pages/settings/EnergySetup.tsx'));
  ({ Arrivals } = await load('/src/pages/add/Arrivals.tsx'));
  // The parts loaded when first shown, loaded here once so that each test draws them at once.
  await load('/src/home/cards/energy.tsx');
  await load('/src/energy/off.tsx');
});
afterEach(() => {
  drawn.splice(0).forEach((at) => render(null, at));
  screen.arranging.value = false;
});
after(done);
beforeEach(() => {
  energyOn(false);
  system.session.value = admin;
  format.unitTable.value = {
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
    watt: { symbol: 'W', quantity: 'power', factor: 1, offset: 0 },
  };
  live.devices.value = [plug, lamp];
  energyAnswer = null;
  requests.length = 0;
  core();
});

test('with energy off, the Energy page is one card that says what Energy does, with Turn on for an administrator, and reads nothing of energy', async () => {
  for (const path of ['/energy', '/energy/electricity', '/energy/now']) {
    const at = await energyPage(path);
    assert.match(at.textContent, /Energy is off/);
    assert.ok(at.textContent.includes(WHAT), 'what Energy does');
    assert.ok(button(at, 'Turn on'), 'Turn on, for an administrator');
    assert.equal(at.all((n) => n.localName === 'section' && n.is('card')).length, 1, 'one card');
    assert.equal(tablist(at), undefined, 'no tabs');
    assert.deepEqual(alerts(at), [], 'never an error');
  }
  assert.deepEqual(energyAsks(), [], 'nothing under /energy is read');
});

test('for anyone else, no button: that an administrator can turn it on', async () => {
  system.session.value = member;
  const at = await energyPage();
  assert.ok(at.textContent.includes(WHAT));
  assert.equal(button(at, 'Turn on'), undefined);
  assert.ok(at.textContent.includes(ASK));
  assert.deepEqual(energyAsks(), []);
});

test('Turn on sends PATCH /system with energy_on, and the page then shows Energy and reads its figures', async () => {
  const at = await energyPage();
  button(at, 'Turn on').click();
  await settle(400);
  assert.deepEqual(
    requests.filter((r) => r.method === 'PATCH').map((r) => [r.path, r.body]),
    [['/system', { energy_on: true }]],
  );
  assert.equal(system.energyOn.value, true, 'the page follows the System the core answered');
  assert.doesNotMatch(at.textContent, /Energy is off/);
  assert.ok(tablist(at), 'the tabs');
  assert.ok(energyAsks().some((r) => /^GET \/energy\?/.test(r)), energyAsks().join(' '));
});

test("the home screen's energy card is hidden while energy is off, there while arranging saying so, and reads nothing; with energy on it shows", async () => {
  const placed = { key: 'energy', card: { type: 'energy' } };
  let at = await shown(h(CardCell, { placed, where: { favourites: true } }));
  assert.equal(at.childNodes.length, 0, 'hidden');
  screen.arranging.value = true;
  await settle(200);
  assert.match(at.textContent, /Energy is off/, 'there while arranging, saying so');
  assert.ok(at.all((n) => n.is('is-unmet')).length, 'marked as a card that does not show now');
  screen.arranging.value = false;
  await settle(100);
  assert.deepEqual(energyAsks(), [], 'nothing under /energy is read');
  energyOn(true);
  at = await shown(h(CardCell, { placed, where: { favourites: true } }));
  assert.ok(at.all((n) => n.is('card-energy')).length, 'the energy card');
  assert.doesNotMatch(at.textContent, /Energy is off/);
  assert.ok(energyAsks().length > 0, 'its figures are read');
});

test('a rule whose entry says energy_off says why it does not fire; another says nothing of it', async () => {
  const rule = (id, name, state) => ({ document: { format: 1, type: 'rule', id, name, enabled: true, when: [], then: [] }, state: { running: 0, ...state } });
  answers((method, path) => {
    if (path === '/automation/rules') return [rule('r_sun', 'Surplus to the boiler', { energy_off: true }), rule('r_hall', 'Hall light', {})];
    if (path === '/automation/health') return { documents: [] };
    if (path === '/people') return [];
    return {};
  });
  const at = await shown(h(AutomationPage, { params: { type: 'rules' } }), '/automation/rules');
  const items = at.all((n) => n.localName === 'li' && n.is('auto-item'));
  assert.equal(items.length, 2);
  const sun = items.find((n) => n.textContent.includes('Surplus to the boiler'));
  const hall = items.find((n) => n.textContent.includes('Hall light'));
  assert.ok(sun.textContent.includes(WHY), sun.textContent);
  assert.ok(!hall.textContent.includes(WHY));
});

test('Settings › Energy: with energy off, what Energy does and Turn on, nothing read; with it on, the switch for an administrator alone', async () => {
  let at = await shown(h(EnergySetupSection, {}), '/settings/energy');
  assert.ok(at.textContent.includes(WHAT));
  assert.ok(button(at, 'Turn on'));
  assert.deepEqual(energyAsks(), [], 'nothing under /energy is read');
  render(null, drawn.pop());
  energyOn(true);
  at = await shown(h(EnergySetupSection, {}), '/settings/energy');
  assert.ok(at.textContent.includes('Energy is on'), 'the switch');
  assert.ok(at.textContent.includes('your energy data is kept'), 'with what turning it off means');
  assert.ok(energyAsks().includes('GET /energy/roles'), 'and the rest of the section');
  render(null, drawn.pop());
  system.session.value = member;
  at = await shown(h(EnergySetupSection, {}), '/settings/energy');
  assert.ok(!at.textContent.includes('Energy is on'), 'no switch for someone who is not an administrator');
});

test('devices that just arrived and count something for the energy offer to turn it on while it is off; a lamp alone does not', async () => {
  const meter = { ...plug, id: 'd_meter', name: 'Washer plug', module: 'zigbee' };
  live.devices.value = [meter, lamp];
  let at = await shown(h(Arrivals, { module: 'zigbee' }), '/add');
  assert.ok(at.textContent.includes('Energy is off in this home. Turned on, it shows what the home uses and what it costs.'));
  assert.ok(button(at, 'Turn on'));
  render(null, drawn.pop());
  live.devices.value = [lamp];
  at = await shown(h(Arrivals, { module: 'zigbee' }), '/add');
  assert.ok(!at.textContent.includes('Energy is off'), 'a lamp counts nothing');
  render(null, drawn.pop());
  live.devices.value = [meter];
  energyOn(true);
  at = await shown(h(Arrivals, { module: 'zigbee' }), '/add');
  assert.ok(!at.textContent.includes('Energy is off'), 'nothing to offer with energy on');
  assert.deepEqual(requests.filter((r) => r.method !== 'GET'), [], 'nothing changes without a tap');
});

test('a request answered 409 energy_off turns the page to energy off, said as such, never as an error', async () => {
  energyOn(true);
  energyAnswer = refused(409, 'energy_off');
  const at = await energyPage();
  await settle(300);
  assert.equal(system.energyOn.value, false, 'the page follows what the core said');
  assert.match(at.textContent, /Energy is off/);
  assert.deepEqual(alerts(at), [], 'never an error');
  assert.equal(errors.errorText(new client.ApiError(409, 'energy_off')), 'Energy is off in this home.', 'the one text where an error would be said');
});

test('the topic energy refused with energy_off turns the page to energy off too; taken again once energy is on, it is asked for anew', async () => {
  energyOn(true);
  await load('/src/energy/Now.tsx');
  live.startEvents();
  sockets.at(-1).open();
  const socket = sockets.at(-1);
  let at = await energyPage('/energy/now');
  const subs = () => socket.got.filter((m) => m.op === 'sub' && m.topics.includes('energy')).length;
  assert.equal(subs(), 1, 'the topic is taken');
  socket.say({ type: 'error', topic: 'energy', error: { code: 'energy_off', message: 'energy_off' } });
  await settle(200);
  assert.equal(system.energyOn.value, false, 'the page follows what the core said');
  assert.match(at.textContent, /Energy is off/);
  assert.deepEqual(alerts(at), []);
  render(null, drawn.pop());
  energyOn(true);
  at = await energyPage('/energy/now');
  assert.equal(subs(), 2, 'asked for anew');
  assert.equal(live.refused.value.has('energy'), false, 'the refusal from before no longer holds');
  live.stopEvents();
});
