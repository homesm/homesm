// Calibration by switching on a device's energy card (docs/development/ui.md,
// "Energy"): offered only to someone who may configure the device, in a home
// whose meter the core names; the warning before anything is sent, with
// Cancel; Start posts the part; the step it is at with Stop, which sends the
// stop; the job read again until it ends; "Use 46 W" sending the estimate
// with the usual PATCH; a dimmed lamp's note; each refusal in words, never
// the core's message; "calibration by Amy" as a switch's cause; every text
// in every language.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, everyLanguage, load, refused, requests, settle } from './harness.mjs';

const read = (path) => JSON.parse(readFileSync(new URL(path, import.meta.url), 'utf8'));
let system, live, format, cal, card, causes, en;

const lamp = { id: 'd_lamp', name: 'Hall lamp', module: 'zigbee', kind: 'light', place: 'p_hall', parts: [{ id: 'main', capabilities: [{ capability: 'onoff' }] }] };
const meter = { device: 'd_meter', part: 'main' };
const job = (more) => ({ id: 'cal_k3m9q2rt7x', device: 'd_lamp', part: 'main', by: 'u_amy', state: 'running', step: 1, started: '2026-11-28T18:00:00Z', ends: '2026-11-28T18:02:06Z', was_on: true, measured_w: [], meters: [meter], ...more });
const done46 = job({ state: 'done', step: 3, measured_w: [42.1, 46.0, 47.2], watts: 46, estimate_w: 46, noise_w: 4.1 });
const use = (more) => ({ from: '2026-11-28T00:00:00Z', to: '2026-11-29T00:00:00Z', as_of: '2026-11-28T18:00:00Z', measured_wh: 0, estimated_wh: 0, days: [], parts: [], unmetered: [], ...more });

before(async () => {
  system = await load('/src/state/system.ts');
  live = await load('/src/state/live.ts');
  format = await load('/src/text/format.ts');
  cal = await load('/src/energy/Calibrate.tsx');
  card = await load('/src/pages/EnergyCard.tsx');
  causes = await load('/src/pages/causes.ts');
  en = (await load('/src/text/en.ts')).default;
  const unit = (symbol, quantity, factor) => ({ symbol, quantity, factor, offset: 0 });
  format.unitTable.value = { watt: unit('W', 'power', 1), kilowatt: unit('kW', 'power', 1000), watt_hour: unit('Wh', 'energy', 1), kilowatt_hour: unit('kWh', 'energy', 1000) };
  cal.every.ms = 20;
});
after(done);

const configurer = () => (system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } });
const member = () => (system.session.value = { person: { id: 'u_mia', name: 'Mia' }, rights: { home: 'control' } });
beforeEach(() => {
  configurer();
  live.devices.value = [lamp];
  requests.length = 0;
});

/** The core: the home's calibrations as `list`, then what `then` answers. */
function core(list, then = () => ({})) {
  answers((method, path, body) => (method === 'GET' && path === '/energy/calibrate' ? list : then(method, path, body)));
}
const buttons = (root, text) => root.all((n) => n.localName === 'button' && n.textContent === text);
const press = async (root, text) => {
  const b = buttons(root, text);
  assert.equal(b.length, 1, `one "${text}" in: ${root.textContent}`);
  b[0].click();
  await settle();
};
const drawn = async () => draw(h(cal.Calibrate, { device: lamp, part: lamp.parts[0], onSaved() {} }));

test('nothing in a home without a meter the core names', async () => {
  core({ meters: [], jobs: [] });
  const root = await drawn();
  assert.equal(root.textContent, '');
});

test('the warning comes before anything is sent, and Cancel sends nothing', async () => {
  core({ meters: [meter], jobs: [] });
  const root = await drawn();
  requests.length = 0;
  await press(root, 'Measure it by switching');
  assert.ok(root.textContent.includes('This turns Hall lamp off and on three times in about 2 minutes. Anyone in the room will see it.'), root.textContent);
  assert.deepEqual(requests, [], 'nothing sent yet');
  await press(root, 'Cancel');
  assert.deepEqual(requests, []);
  assert.equal(buttons(root, 'Measure it by switching').length, 1);
});

test('Start posts the part, then says the step it is at, with Stop', async () => {
  core({ meters: [meter], jobs: [] }, (method, path) => (method === 'POST' && path === '/energy/calibrate' ? job() : method === 'GET' ? job() : {}));
  // Not read again while this test looks.
  cal.every.ms = 60_000;
  const root = await drawn();
  await press(root, 'Measure it by switching');
  await press(root, 'Start');
  assert.deepEqual(
    requests.filter((r) => r.method === 'POST'),
    [{ method: 'POST', path: '/energy/calibrate', body: { device: 'd_lamp', part: 'main' } }],
  );
  assert.ok(root.textContent.includes('Measuring: step 1 of 3'), root.textContent);
  assert.equal(buttons(root, 'Stop').length, 1);
  cal.every.ms = 20;
});

test('progress is read again while it runs, and the result is said with the steps', async () => {
  let reads = 0;
  core({ meters: [meter], jobs: [job()] }, (method, path) => (method === 'GET' && path === '/energy/calibrate/cal_k3m9q2rt7x' ? (++reads === 1 ? job({ step: 2, measured_w: [42.1] }) : done46) : {}));
  const root = await draw(h(cal.Calibrate, { device: lamp, part: lamp.parts[0], onSaved() {} }));
  // Drawn at step 1, then step 2, then done.
  for (let i = 0; i < 50 && !root.textContent.includes('Measured'); i++) await settle(20);
  assert.ok(reads >= 2, `read again: ${reads}`);
  assert.ok(root.textContent.includes('Measured 46 W (42, 46, 47)'), root.textContent);
  assert.equal(buttons(root, 'Use 46 W').length, 1);
  assert.equal(buttons(root, 'Measure again').length, 1);
});

test('Use 46 W sends the estimate with the usual PATCH', async () => {
  core({ meters: [meter], jobs: [done46] }, (method, path) => (method === 'PATCH' && path === '/devices/d_lamp' ? { ...lamp, parts: [{ ...lamp.parts[0], estimate: { watts: 46 } }] } : {}));
  let saved = 0;
  const root = await draw(h(cal.Calibrate, { device: lamp, part: lamp.parts[0], onSaved: () => saved++ }));
  await press(root, 'Use 46 W');
  assert.deepEqual(requests.at(-1), { method: 'PATCH', path: '/devices/d_lamp', body: { parts: { main: { estimate: { watts: 46 } } } } });
  assert.equal(saved, 1);
  assert.equal(buttons(root, 'Use 46 W').length, 0, 'the result goes once it is used');
});

test('a dimmed lamp says it was measured at its brightness, and offers the figure at full brightness', async () => {
  core({ meters: [meter], jobs: [job({ state: 'done', step: 3, level: 50, measured_w: [20, 20.2, 19.9], watts: 20, estimate_w: 40 })] });
  const root = await drawn();
  assert.ok(root.textContent.includes('Measured 20 W (20, 20, 20)'), root.textContent);
  assert.ok(root.textContent.includes('Measured at 50% brightness: about 40 W at full brightness.'), root.textContent);
  assert.equal(buttons(root, 'Use 40 W').length, 1);
});

test('Stop sends the stop and says the lamp is put back', async () => {
  core({ meters: [meter], jobs: [job()] }, (method, path) => {
    if (method === 'DELETE' && path === '/energy/calibrate/cal_k3m9q2rt7x') return job();
    if (method === 'GET' && path === '/energy/calibrate/cal_k3m9q2rt7x') return job();
    return {};
  });
  cal.every.ms = 60_000;
  const root = await drawn();
  await press(root, 'Stop');
  assert.ok(requests.some((r) => r.method === 'DELETE' && r.path === '/energy/calibrate/cal_k3m9q2rt7x'));
  assert.ok(root.textContent.includes('Stopping: Hall lamp is being put back.'), root.textContent);
  cal.every.ms = 20;
});

test('each refusal and end in words of the card, never the core’s message', async () => {
  const cases = [
    [{ state: 'refused', reason: 'noisy', step: 3, measured_w: [9.8, 6.1, 12.4], watts: 9.8, noise_w: 31.5 }, 'The home’s power moved by up to 31.5 W while it was measured, against a step of 9.8 W. Try again when less is going on.'],
    [{ state: 'refused', reason: 'meter_slow' }, 'The home’s meter reports its power too seldom for this: it needs 2 readings in 15 seconds at least.'],
    [{ state: 'refused', reason: 'too_small', step: 3, measured_w: [1.2, 1.4, 1.1], watts: 1.2 }, 'The step was 1.2 W: too small to measure on the home’s meter.'],
    [{ state: 'refused', reason: 'unclear', step: 3, measured_w: [42, -3, -8], watts: -3 }, 'The steps disagree (42 W, -3 W, -8 W): something else in the home changed meanwhile.'],
    [{ state: 'interrupted', reason: 'changed' }, 'Hall lamp was switched while it was measured, so the measuring stopped and left it as it is.'],
    [{ state: 'interrupted', reason: 'stopped' }, 'Stopped: Hall lamp is as it was.'],
    [{ state: 'failed', reason: 'no_answer' }, 'Hall lamp did not report that it switched, so the measuring stopped.'],
    [{ state: 'failed', reason: 'command_failed', message: 'the module zigbee is not running' }, 'Hall lamp could not be switched, so nothing was measured.'],
  ];
  for (const [more, text] of cases) {
    core({ meters: [meter], jobs: [job(more)] });
    const root = await drawn();
    assert.ok(root.textContent.replace('−', '-').replaceAll('−', '-').includes(text), `${more.reason}: ${root.textContent}`);
    assert.ok(!root.textContent.includes('module zigbee'), 'never the core’s message');
    assert.equal(buttons(root, 'Use 46 W').length + buttons(root, 'Use 9.8 W').length, 0, 'nothing offered');
    assert.equal(buttons(root, 'Measure again').length, 1);
  }
  // A start the core refuses: another device is being measured, or the home has no meter.
  for (const [answer, text] of [
    [refused(409, 'conflict'), 'Another device is being measured now.'],
    [refused(422, 'invalid', '/device'), 'The home has no meter of its power to measure it on.'],
    [refused(422, 'invalid', '/part'), 'Hall lamp cannot be measured this way.'],
  ]) {
    core({ meters: [meter], jobs: [] }, (method) => (method === 'POST' ? answer : {}));
    const root = await drawn();
    await press(root, 'Measure it by switching');
    await press(root, 'Start');
    assert.ok(root.textContent.includes(text), root.textContent);
  }
});

test('the energy card offers it only to someone who may configure the device', async () => {
  answers((method, path) => (path === '/energy/calibrate' ? { meters: [meter], jobs: [] } : path.startsWith('/energy') ? use() : {}));
  const root = await draw(h(card.EnergyCard, { device: lamp }));
  await settle(200);
  assert.equal(buttons(root, 'Measure it by switching').length, 1, root.textContent);
  member();
  requests.length = 0;
  const other = await draw(h(card.EnergyCard, { device: lamp }));
  await settle(200);
  assert.equal(buttons(other, 'Measure it by switching').length, 0, other.textContent);
  assert.ok(!requests.some((r) => r.path === '/energy/calibrate'), 'not even asked');
});

test('a switch of a calibration says “calibration by Amy” where it happened', () => {
  system.people.value = [{ id: 'u_amy', name: 'Amy' }];
  assert.deepEqual(causes.causeText({ by: 'person', id: 'u_amy', parent: 'cal_k3m9q2rt7x' }), { text: 'calibration by Amy' });
  assert.deepEqual(causes.causeText({ by: 'person', id: 'u_amy' }), { text: 'by Amy' });
});

test('a running job the core no longer knows (a restart) ends on screen as interrupted, and is offered again', async () => {
  let reads = 0;
  core({ meters: [meter], jobs: [job({ step: 2 })] }, (method, path) => (method === 'GET' && path === '/energy/calibrate/cal_k3m9q2rt7x' ? (reads++, refused(404, 'not_found')) : {}));
  const root = await drawn();
  for (let i = 0; i < 50 && !root.textContent.includes('interrupted'); i++) await settle(20);
  assert.ok(root.textContent.includes('The measuring was interrupted; nothing more is switched.'), root.textContent);
  assert.ok(!root.textContent.includes('Measuring:'), 'never stuck on Measuring');
  assert.equal(buttons(root, 'Stop').length, 0);
  const n = reads;
  await settle(150);
  assert.equal(reads, n, 'read no more');
  await press(root, 'Measure again');
  assert.ok(root.textContent.includes('This turns Hall lamp off and on three times'), root.textContent);
  assert.ok(!root.textContent.includes('interrupted'), 'the old end goes with the new offer');
});

test('reads that fail go on until the job’s end and a margin, then stop and say so, with Try again', async () => {
  let reads = 0;
  let answer = refused(500, 'internal');
  const at = (ms) => new Date(Date.now() + ms).toISOString();
  let soonReads = 0;
  const reading = (method, path) => (method !== 'GET' ? {} : path === '/energy/calibrate/cal_k3m9q2rt7x' ? (reads++, answer) : path === '/energy/calibrate/cal_soon' ? (soonReads++, refused(500, 'internal')) : {});
  // Its end 10 s inside the margin: still read, still measuring.
  core({ meters: [meter], jobs: [job({ id: 'cal_soon', step: 2, ends: at(-(cal.MARGIN_MS - 10_000)) })] }, reading);
  const soon = await drawn();
  for (let i = 0; i < 50 && soonReads < 3; i++) await settle(20);
  assert.ok(soonReads >= 3, `read again: ${soonReads}`);
  assert.ok(soon.textContent.includes('Measuring: step 2 of 3'), soon.textContent);
  assert.equal(buttons(soon, 'Try again').length, 0);
  // Past its end and the margin: said, and read no more.
  core({ meters: [meter], jobs: [job({ step: 2, ends: at(-(cal.MARGIN_MS + 1_000)) })] }, reading);
  const root = await drawn();
  for (let i = 0; i < 50 && !root.textContent.includes('could not be loaded'); i++) await settle(20);
  assert.ok(root.textContent.includes('The measuring could not be loaded.'), root.textContent);
  assert.ok(!root.textContent.includes('Measuring:'), 'never stuck on Measuring');
  const n = reads;
  await settle(150);
  assert.equal(reads, n, 'read no more');
  // Try again reads it once more: here it has ended with its result.
  answer = done46;
  await press(root, 'Try again');
  assert.ok(root.textContent.includes('Measured 46 W (42, 46, 47)'), root.textContent);
  // Try again when the core no longer knows it: interrupted.
  answer = refused(500, 'internal');
  const other = await drawn();
  for (let i = 0; i < 50 && !other.textContent.includes('could not be loaded'); i++) await settle(20);
  answer = refused(404, 'not_found');
  await press(other, 'Try again');
  assert.ok(other.textContent.includes('The measuring was interrupted; nothing more is switched.'), other.textContent);
});

test('a Stop that fails is said in words, and Stop is offered again', async () => {
  let stops = 0;
  core({ meters: [meter], jobs: [job()] }, (method, path) => {
    if (method === 'DELETE' && path === '/energy/calibrate/cal_k3m9q2rt7x') return ++stops === 1 ? refused(500, 'internal') : job();
    if (method === 'GET') return job();
    return {};
  });
  cal.every.ms = 60_000;
  const root = await drawn();
  await press(root, 'Stop');
  assert.ok(root.textContent.includes('The measuring could not be stopped.'), root.textContent);
  assert.ok(!root.textContent.includes('Stopping:'), root.textContent);
  await press(root, 'Stop');
  assert.equal(stops, 2);
  assert.ok(root.textContent.includes('Stopping: Hall lamp is being put back.'), root.textContent);
  assert.ok(!root.textContent.includes('could not be stopped'), root.textContent);
  cal.every.ms = 20;
});

test('a part whose switch back was not heard (not_back): Check it, in the warning tone', async () => {
  for (const [was_on, text] of [
    [true, 'Check Hall lamp: it may still be off.'],
    [false, 'Check Hall lamp: it may still be on.'],
  ]) {
    core({ meters: [meter], jobs: [job({ state: 'failed', reason: 'not_back', step: 2, was_on, measured_w: [42.1] })] });
    const root = await drawn();
    const p = root.all((n) => n.localName === 'p' && n.textContent === text)[0];
    assert.ok(p, root.textContent);
    assert.ok(p.is('attention'), 'the warning tone');
    assert.equal(p.getAttribute('role'), 'alert');
    assert.equal(buttons(root, 'Measure again').length, 1);
  }
});

test('“as it was” and “switched back” are said only of a job that says it stopped', () => {
  for (const reason of ['meter_slow', 'unclear', 'too_small', 'noisy', 'changed', 'stopped', 'no_answer', 'command_failed', 'not_back', undefined]) {
    const text = cal.endText(job({ state: 'refused', reason, step: 3, measured_w: [1, 2, 3], watts: 2 }), 'Hall lamp');
    assert.equal(/as it was|switched it back|switched back|put back/.test(text), reason === 'stopped', `${reason}: ${text}`);
  }
  assert.ok(!/as it was/.test(en['energy.calibrate_stopping']), 'while it stops, nothing is promised');
});

const strip = {
  id: 'd_strip',
  name: 'Strip',
  module: 'zigbee',
  kind: 'switch',
  place: 'p_hall',
  parts: [
    { id: 'l1', name: 'Left', capabilities: [{ capability: 'onoff' }] },
    { id: 'l2', name: 'Right', capabilities: [{ capability: 'onoff' }] },
  ],
};

test('a device with several parts names the part on its button', async () => {
  live.devices.value = [lamp, strip];
  const ended = job({ device: 'd_strip', part: 'l1', state: 'done', step: 3, measured_w: [42.1, 46.0, 47.2], watts: 46, estimate_w: 46 });
  answers((method, path) => (path === '/energy/calibrate' ? { meters: [meter], jobs: [ended] } : path.startsWith('/energy') ? use() : {}));
  const root = await draw(h(card.EnergyCard, { device: strip }));
  await settle(200);
  assert.equal(buttons(root, 'Measure Strip · Left again').length, 1, root.textContent);
  assert.equal(buttons(root, 'Measure Strip · Right by switching').length, 1, root.textContent);
  assert.equal(buttons(root, 'Measure it by switching').length + buttons(root, 'Measure again').length, 0);
});

test('one part is refused while another part of the same device is measured, from the home’s list of jobs', async () => {
  live.devices.value = [lamp, strip];
  let list = { meters: [meter], jobs: [] };
  answers((method, path) => (method === 'GET' && path === '/energy/calibrate' ? list : method === 'POST' ? refused(409, 'conflict') : method === 'GET' ? list.jobs[0] : {}));
  cal.every.ms = 60_000;
  for (const [running, text] of [
    [job({ device: 'd_strip', part: 'l1' }), 'Another part of this device is being measured now.'],
    [job({ device: 'd_lamp', part: 'main' }), 'Another device is being measured now.'],
    // This very part's, started elsewhere: shown as it runs.
    [job({ device: 'd_strip', part: 'l2' }), 'Measuring: step 1 of 3'],
  ]) {
    list = { meters: [meter], jobs: [] };
    const root = await draw(h(cal.Calibrate, { device: strip, part: strip.parts[1], onSaved() {} }));
    list = { meters: [meter], jobs: [running] };
    await press(root, 'Measure Strip · Right by switching');
    await press(root, 'Start');
    assert.ok(root.textContent.includes(text), root.textContent);
  }
  cal.every.ms = 20;
});

test('an error that is not a refusal is said as errors are, never “cannot be measured this way”', async () => {
  for (const [answer, text] of [
    [refused(500, 'internal'), 'Something went wrong in your home. Try again.'],
    [refused(403, 'forbidden'), 'You do not have the right to do this.'],
  ]) {
    core({ meters: [meter], jobs: [] }, (method) => (method === 'POST' ? answer : {}));
    const root = await drawn();
    await press(root, 'Measure it by switching');
    await press(root, 'Start');
    assert.ok(root.textContent.includes(text), root.textContent);
    assert.ok(!root.textContent.includes('cannot be measured this way'), root.textContent);
  }
});

test('every text of it in every language', () => {
  const langs = { en, ...everyLanguage() };
  const keys = [...Object.keys(en).filter((k) => k.startsWith('energy.calibrate_')), 'cause.calibration'];
  assert.ok(keys.length >= 20);
  for (const [l, d] of Object.entries(langs)) for (const k of keys) assert.ok(d[k], `${l}: ${k}`);
});
