// The home's Energy device and its ready-made alerts (docs/development/ui.md, "Energy"): the alerts card
// with a switch each, protective or nudge said in words, a nudge switched by anyone for themselves with the
// price it asks for, a protective one by someone who may configure the home, a part left on from a picker of
// the parts that draw power; "Make it a rule" as an ordinary rule over the Energy device's value, from the card,
// the notification's link and the Always on card; the alerts strip's Warning for an energy alert, opening the
// Energy page; and the Energy device counted in no energy of its own.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, requests, settle } from './harness.mjs';

let live, system, hunches;

const part = (id, caps, more = {}) => ({ id, capabilities: caps.map((capability) => ({ capability })), ...more });
const energy = { id: 'd_energy', name: 'Energy', module: 'energy', kind: 'home_energy', place: 'p_home', parts: [part('main', ['home_energy'])] };
const iron = { id: 'd_iron', name: 'Iron', module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'power_measurement'])] };
const lamp = { id: 'd_lamp', name: 'Lamp', module: 'zigbee', kind: 'light', parts: [part('main', ['onoff'], { estimate: { watts: 60 } })] };
const door = { id: 'd_door', name: 'Door', module: 'zigbee', kind: 'contact_sensor', parts: [part('main', ['contact'])] };

/** An answer of `GET /energy/alerts`, with what a test says of it. */
const alerts = (more = {}) => ({
  device: 'd_energy',
  alerts: [
    { id: 'meter_silent', kind: 'meter_silent', protective: true, on: false, limits: { minutes: 60 }, people: null, mine: false },
    { id: 'price_above', kind: 'price_above', protective: false, on: false, limits: { price: null }, people: null, mine: false },
    { id: 'left_on:d_iron:main', kind: 'left_on', protective: true, on: true, limits: { watts: 50, minutes: 180 }, people: null, mine: true, device: 'd_iron', part: 'main', reaches: ['u_amy', 'u_bea'] },
    { id: 'far_above_usual', kind: 'far_above_usual', protective: false, on: false, limits: { percent: 50 }, people: null, mine: false },
  ],
  active: [],
  ...more,
});

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  hunches = await load('/src/state/hunches.ts');
});
after(done);

const as = (rights) => {
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights };
};

beforeEach(() => {
  as({ home: 'administer' });
  system.setSystem({ name: 'Home', energy_on: true, version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'], energy: { price_per_kwh: 0.25, currency: 'EUR' } });
  live.devices.value = [energy, iron, lamp, door];
  hunches.fromHunch.value = null;
});

async function card(answer = alerts()) {
  answers((method, path, body) => {
    if (path === '/energy/alerts') return answer;
    if (method === 'PUT') return answer;
    if (path === '/people') return [];
    return {};
  });
  requests.length = 0;
  const { AlertsCard } = await load('/src/pages/energy/Alerts.tsx');
  const at = await draw(h(AlertsCard, { ctx: {} }));
  await settle();
  return at;
}

const switchOf = (at, title) => at.all((n) => n.is('switch-row') && n.textContent.startsWith(title))[0]?.all((n) => n.attributes.role === 'switch')[0];

test('each alert with its switch, its limits, protective or nudge in words', async () => {
  const at = await card();
  const all = at.textContent;
  assert.ok(all.includes('Meter not heard') && all.includes('Not heard for an hour, then 60 min more'), all);
  assert.ok(all.includes('Price above a level') && all.includes('Asks for a price when turned on') && all.includes('Nudge: only who turns it on'), all);
  assert.ok(all.includes('Iron left on') && all.includes('More than 50 W for over 180 min') && all.includes('Protective: everyone who lives here'), all);
  // A protective alert's switch: the home's, with its limits and people kept.
  switchOf(at, 'Meter not heard').click();
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'PUT'), { method: 'PUT', path: '/energy/alerts/meter_silent', body: { on: true, limits: { minutes: 60 }, people: null } });
});

test('a nudge is anyone’s for themselves, and asks for its price first', async () => {
  as({ home: 'control' });
  const at = await card();
  assert.ok(!at.textContent.includes('Make it a rule'), 'rules are for who may configure the home');
  assert.equal(switchOf(at, 'Meter not heard').getAttribute('disabled') !== null, true, 'a protective one is not theirs to switch');
  switchOf(at, 'Price above a level').click();
  await settle();
  assert.equal(requests.filter((r) => r.method === 'PUT').length, 0, 'the price first');
  const price = at.all((n) => n.localName === 'form')[0].all((n) => n.localName === 'input')[0];
  price.value = '0,35';
  price.fire('input');
  await settle(10);
  at.all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'PUT'), { method: 'PUT', path: '/energy/alerts/price_above/mine', body: { on: true, limits: { price: 0.35 } } });
});

test('a part left on is picked among the parts that draw power', async () => {
  const at = await card(alerts({ alerts: alerts().alerts.slice(0, 2) }));
  const select = at.all((n) => n.localName === 'select')[0];
  const offered = select.all((n) => n.localName === 'option').map((o) => o.attributes.value).filter(Boolean);
  assert.deepEqual(offered, ['left_on:d_iron:main', 'left_on:d_lamp:main'], 'the plug that measures and the lamp with an estimate; not the door, nor the Energy device');
  select.value = 'left_on:d_lamp:main';
  select.fire('change');
  await settle(10);
  at.all((n) => n.localName === 'button' && n.textContent === 'Watch it')[0].click();
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'PUT'), { method: 'PUT', path: '/energy/alerts/left_on%3Ad_lamp%3Amain', body: { on: true } });
});

test('water running: its name, its limit in words and its rule over the Energy device’s minutes', async () => {
  const { AlertsCard } = await load('/src/pages/energy/Alerts.tsx');
  const water = { id: 'water_running', kind: 'water_running', protective: true, on: true, limits: { minutes: 30 }, people: null, mine: false, reaches: ['u_amy', 'u_bea'] };
  answers((method, path) => (path === '/energy/alerts' ? alerts({ alerts: [...alerts().alerts, water] }) : {}));
  const at = await draw(h(AlertsCard, { ctx: {} }));
  await settle();
  assert.ok(at.textContent.includes('Water running') && at.textContent.includes('Running for more than 30 min'), at.textContent);
  const { alertRule } = await load('/src/pages/energy/rules.ts');
  const rule = alertRule(water, 'd_energy', 'u_amy', []);
  assert.deepEqual(rule.when[0].expr.args, [{ value: { device: 'd_energy', part: 'main', capability: 'home_energy', value: 'water_continuous_minutes' } }, { number: 30 }]);
  assert.deepEqual(rule.then[0].to, ['u_amy', 'u_bea'], 'protective: the people it reaches now');
  assert.equal(rule.name, 'Water running');
});

test('Make it a rule: an ordinary rule of the same check with a notify step', async () => {
  const { alertRule, alwaysOnRule } = await load('/src/pages/energy/rules.ts');
  const a = alerts().alerts;
  const left = alertRule(a[2], 'd_energy', 'u_amy', [energy, iron, lamp]);
  assert.deepEqual(left.when, [
    { id: 'when', kind: 'becomes_true', expr: { op: 'gt', args: [{ value: { device: 'd_iron', part: 'main', capability: 'power_measurement', value: 'power' } }, { number: 50, unit: 'watt' }] }, for: 'PT180M' },
  ]);
  assert.deepEqual(left.then[0].to, ['u_amy', 'u_bea'], 'protective: the people it reaches now, never everyone');
  assert.equal(left.name, 'Iron left on');
  const lampRule = alertRule({ ...a[2], id: 'left_on:d_lamp:main', device: 'd_lamp' }, 'd_energy', 'u_amy', [energy, iron, lamp]);
  assert.deepEqual(lampRule.when[0], { id: 'when', kind: 'value_changes', value: { device: 'd_lamp', part: 'main', capability: 'onoff', value: 'on' }, to: { bool: true }, for: 'PT180M' });
  const meter = alertRule(a[0], 'd_energy', 'u_amy', []);
  assert.deepEqual(meter.when[0].expr.args, [{ value: { device: 'd_energy', part: 'main', capability: 'home_energy', value: 'meters_silent' } }, { number: 0 }]);
  assert.equal(alertRule(a[1], 'd_energy', 'u_amy', []), null, 'no price, no rule');
  const price = alertRule({ ...a[1], my_limits: { price: 0.35 } }, 'd_energy', 'u_amy', []);
  assert.deepEqual(price.when[0].expr.args[1], { number: 0.35, unit: 'money_per_kilowatt_hour' });
  assert.deepEqual(price.then[0].to, ['u_amy'], 'a nudge: the person');
  const on = alwaysOnRule('d_energy', 'u_amy', 84);
  assert.deepEqual(on.when[0].expr.args, [{ value: { device: 'd_energy', part: 'main', capability: 'home_energy', value: 'always_on' } }, { number: 110, unit: 'watt' }]);
  assert.equal(on.name, 'Always on above 110 W');
});

test('a notification’s Make it a rule opens the editor with that alert’s rule', async () => {
  const went = [];
  const [push, replace] = [history.pushState, history.replaceState];
  history.pushState = (_s, _t, path) => went.push(['push', path]);
  history.replaceState = (_s, _t, path) => went.push(['replace', path]);
  location.search = '?rule=left_on%3Ad_iron%3Amain';
  await card();
  location.search = '';
  [history.pushState, history.replaceState] = [push, replace];
  const from = hunches.fromHunch.value;
  assert.ok(from, 'a rule waits for the editor');
  assert.equal(from.id, '', 'no hunch to answer');
  assert.equal(from.doc.when[0].expr.args[1].number, 50);
  assert.deepEqual(went, [['replace', '/automation/rules/new']], 'in place of the notification’s address, so Back does not open it again');
});

test('the alerts strip: an energy alert as a Warning that opens the Energy page', async () => {
  answers((method, path) =>
    path === '/energy/alerts' ? alerts({ active: [{ alert: 'left_on:d_iron:main', since: new Date().toISOString(), cause: { device: 'd_iron', part: 'main', value: 120 } }] }) : {},
  );
  live.reading('d_energy', 'main', 'home_energy', 'active_alerts').value = { device: 'd_energy', part: 'main', capability: 'home_energy', value: 'active_alerts', data: 1, quality: 'fresh', at: new Date().toISOString() };
  const status = await load('/src/home/Status.tsx');
  assert.equal(status.alerts.value.energy, 1);
  const { Alerts } = await load('/src/home/Alerts.tsx');
  const strip = await draw(h(Alerts, {}));
  await settle();
  const item = strip.all((n) => n.is('alert-item') && n.textContent.includes('Iron left on'))[0];
  assert.ok(item, strip.textContent);
  assert.ok(item.is('is-warning'));
  assert.equal(item.attributes.href, '/energy');
  live.reading('d_energy', 'main', 'home_energy', 'active_alerts').value = { device: 'd_energy', part: 'main', capability: 'home_energy', value: 'active_alerts', data: 0, quality: 'fresh', at: new Date().toISOString() };
  assert.equal(status.alerts.value.energy, 0);
});

test('the Energy device counts no energy of its own', async () => {
  const model = await load('/src/home/model.ts');
  assert.ok(model.NOT_OWN.includes('energy'));
  assert.ok(!model.showsEnergy(energy));
  const { estimable, constantable } = await load('/src/pages/energyParts.ts');
  const odd = { ...energy, parts: [part('main', ['onoff'])] };
  assert.ok(!estimable(odd, odd.parts[0]) && !constantable(odd, odd.parts[0]));
});

test('an administrator sets a nudge’s people and price for the home, not their own switch', async () => {
  system.people.value = [{ id: 'u_amy', name: 'Amy' }, { id: 'u_bea', name: 'Bea' }];
  const at = await card();
  const row = at.all((n) => n.is('stack-sm') && n.textContent.startsWith('Price above a level'))[0];
  row.all((n) => n.localName === 'button' && n.textContent === 'Limits and people')[0].click();
  await settle(10);
  const form = row.all((n) => n.localName === 'form')[0];
  const price = form.all((n) => n.localName === 'input' && n.attributes.type !== 'checkbox')[0];
  price.value = '0.4';
  price.fire('input');
  await settle(10);
  // The default off, then Bea.
  form.all((n) => n.localName === 'input' && n.attributes.type === 'checkbox')[0].fire('change');
  await settle(10);
  const bea = row.all((n) => n.localName === 'label' && n.textContent === 'Bea')[0];
  bea.all((n) => n.localName === 'input')[0].fire('change');
  await settle(10);
  requests.length = 0;
  row.all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  const puts = requests.filter((r) => r.method === 'PUT');
  assert.deepEqual(puts, [{ method: 'PUT', path: '/energy/alerts/price_above', body: { on: true, people: ['u_bea'], limits: { price: 0.4 } } }]);
});

test('far above usual: its words and its rule over the Energy device’s above usual', async () => {
  const at = await card();
  assert.ok(at.textContent.includes('Far above usual') && at.textContent.includes('At least 50 % above a usual day by now, from 10:00'), at.textContent);
  const { alertRule } = await load('/src/pages/energy/rules.ts');
  const far = alertRule(alerts().alerts[3], 'd_energy', 'u_amy', []);
  assert.deepEqual(far.when[0].expr.args, [{ value: { device: 'd_energy', part: 'main', capability: 'home_energy', value: 'above_usual' } }, { number: 50, unit: 'percent' }]);
  assert.deepEqual(far.then[0].to, ['u_amy']);
});

test('the headline: an energy alert that reached the person takes the sentence', async () => {
  const { alertLine, sentence } = await load('/src/pages/energy/Headline.tsx');
  const h = { day: '2026-11-28T00:00:00Z', weekday: 6, until: new Date().toISOString(), measured_wh: 1200, estimated_wh: 0, usual: null, third: { kind: 'always_on' } };
  assert.equal(alertLine(h), null);
  const since = new Date().toISOString();
  const line = alertLine({ ...h, alert: { alert: 'left_on:d_iron:main', kind: 'left_on', since, cause: { device: 'd_iron', part: 'main', value: 120 } } });
  assert.ok(line.startsWith('Alert since ') && line.endsWith(': Iron left on.'), line);
  assert.ok(alertLine({ ...h, alert: { alert: 'price_above', kind: 'price_above', since, cause: {} } }).endsWith('electricity is above your price.'));
  assert.ok(sentence(h).length > 0);
});

test('the Energy device’s page offers no Replace, Move or room, and its settings no Remove', async () => {
  const page = await load('/src/pages/Device.tsx');
  const radar = { ...energy, id: 'd_radar', module: 'radar', kind: 'weather' };
  for (const d of [energy, radar]) {
    assert.ok(page.stays(d), `${d.module} stays in its home and in no room, so neither Move nor a room picker`);
    assert.ok(!page.replaceable(d), `${d.module} has no hardware to replace`);
  }
  assert.ok(!page.stays(iron) && page.replaceable(iron));
  // Remove: the settings' actions are those of the machine HomeSM runs on (none).
  const src = (await import('node:fs')).readFileSync(new URL('../src/pages/Device.tsx', import.meta.url), 'utf8');
  assert.ok(src.includes("device.module === 'machine' || device.module === 'energy' ? ("), 'no Remove for the Energy device');
});

test('the capacity peak, a phase overloaded and solar below forecast, their words and their rules', async () => {
  const { AlertsCard } = await load('/src/pages/energy/Alerts.tsx');
  const cap = { id: 'capacity_peak', kind: 'capacity_peak', protective: false, on: false, limits: {}, people: null, mine: false };
  const phase = { id: 'phase_overload', kind: 'phase_overload', protective: true, on: true, limits: { percent: 100, minutes: 2 }, people: null, mine: true, reaches: ['u_amy', 'u_bea'] };
  const solar = { id: 'solar_below_forecast', kind: 'solar_below_forecast', protective: false, on: true, limits: { share: 0.5, minutes: 60 }, people: null, mine: true, my_limits: { share: 0.3 } };
  answers((method, path) => (path === '/energy/alerts' ? alerts({ alerts: [...alerts().alerts, cap, phase, solar] }) : path === '/people' ? [] : {}));
  const at = await draw(h(AlertsCard, { ctx: {} }));
  await settle();
  for (const words of ['Before a new power peak', 'When this hour heads above what keeps the capacity fee', 'Phase overloaded', 'A phase at 100 % of the main fuse for 2 min', 'Solar below forecast', 'Below 30 % of the forecast for 60 min']) {
    assert.ok(at.textContent.includes(words), `${words} in ${at.textContent}`);
  }
  const { alertRule } = await load('/src/pages/energy/rules.ts');
  const v = (value) => ({ value: { device: 'd_energy', part: 'main', capability: 'home_energy', value } });
  const c = alertRule(cap, 'd_energy', 'u_amy', []);
  assert.deepEqual(c.when[0].expr, { op: 'gt', args: [v('capacity_projected'), v('capacity_threshold')] }, 'the projection against its threshold, never the kW billed');
  assert.deepEqual(c.then[0].to, ['u_amy'], 'a nudge: the person');
  const p = alertRule(phase, 'd_energy', 'u_amy', []);
  assert.deepEqual(p.when[0].expr, { op: 'ge', args: [v('phase_load'), { number: 100, unit: 'percent' }] });
  assert.equal(p.when[0].for, 'PT2M');
  assert.deepEqual(p.then[0].to, ['u_amy', 'u_bea']);
  const s = alertRule(solar, 'd_energy', 'u_amy', []);
  assert.deepEqual(s.when[0].expr, { op: 'lt', args: [v('solar_vs_forecast'), { number: 30, unit: 'percent' }] }, 'the person’s own share');
  assert.equal(s.when[0].for, 'PT60M');
});
