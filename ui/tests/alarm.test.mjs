// The wake-up alarm in the UI (docs/contracts/api.md, "A wake-up alarm";
// rules.md, "Recipes"): "Wake up with the home" makes the contract's example
// (which the rules' own tests check against a home), its fade in steps of at
// most 10 minutes, and its text view reads back the same; Settings ›
// Calendar's section makes the viewer's own alarm, changes it, tries it and
// opens the block for it, with its preview of the next ring and the days it
// skips by the viewer's own day types; and the helper's tile shows the next
// ring and why, with Skip next, and Snooze and Stop while it rings; its
// ring's toast stays until answered, and goes once it is answered elsewhere.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { answers, done, draw, load, requests, settle, sockets } from './harness.mjs';

globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= (id) => clearTimeout(id);
globalThis.dispatchEvent ??= () => true;

const example = JSON.parse(readFileSync(new URL('../../contracts/examples/rules/wake-up-with-alarm.rule.json', import.meta.url), 'utf8'));
const strip = ({ id, name, description, ...rest }) => rest;

let system, live, format, blocks, parse, alarm, tile, toasts;
const AMY = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'control' } };
const MONDAY = Date.parse('2030-01-07T06:45:00Z');

/** Amy's alarm as the core gives it, with its values. */
function anasAlarm(values = {}) {
  const d = {
    id: 'd_amy_alarm',
    name: 'Wake-up alarm',
    kind: 'helper',
    module: 'helpers',
    parts: [{ id: 'main', capabilities: [{ capability: 'alarm' }] }],
    helper: { type: 'alarm', person: 'u_amy', times: { mon: '07:00', tue: '07:00', wed: '07:00', thu: '07:00', fri: '07:00' }, skip: ['vacation', 'day_off', 'public_holiday'], early: { lead: 45, earliest: '05:30' }, ahead: 30, snooze: 9, ring_for: 30, notify: true },
  };
  live.devices.value = [d];
  for (const [k, v] of Object.entries({ state: 'off', next: null, why: null, snoozed_until: null, skip_next: false, ...values })) {
    live.reading('d_amy_alarm', 'main', 'alarm', k).value = v === null ? undefined : { device: 'd_amy_alarm', part: 'main', capability: 'alarm', value: k, data: v, quality: 'fresh', at: '2030-01-01T00:00:00Z' };
  }
  return d;
}

before(async () => {
  system = await load('/src/state/system.ts');
  live = await load('/src/state/live.ts');
  format = await load('/src/text/format.ts');
  blocks = await load('/src/editor/blocks.ts');
  parse = await load('/src/editor/parse.ts');
  alarm = await load('/src/pages/alarm.tsx');
  tile = await load('/src/home/Tile.tsx');
  toasts = await load('/src/state/toasts.ts');
  await load('/src/state/notifications.ts');
  live.startEvents();
  sockets.at(-1).open();
});
const drawn = [];
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  live.stopEvents();
  await done();
});
beforeEach(() => {
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC' });
  system.session.value = AMY;
  system.people.value = [{ id: 'u_amy', name: 'Amy' }];
  requests.length = 0;
});

const show = async (vnode) => {
  const at = await draw(vnode);
  drawn.push(at);
  return at;
};
const buttons = (at, label) => at.all((n) => n.localName === 'button' && (n.textContent.trim() === label || n.attributes['aria-label'] === label));
const commands = () => requests.filter((r) => r.method === 'POST' && r.path.endsWith('/command')).map((r) => [r.path, r.body.command, r.body.args]);

// ------------------------------------------------------------------ the block

const OPTIONS = {
  alarm: 'd_amy_alarm',
  lights: [{ place: 'p_bedroom', kind: 'light' }],
  minutes: 15,
  level: 80,
  blinds: [{ device: 'd_bedroom_blind', part: 'main' }],
  speaker: { device: 'd_bedroom_speaker', part: 'main' },
  voice: { device: 'd_voice', part: 'main' },
  hello: 'Good morning, Amy',
  thermostats: [{ device: 'd_bedroom_thermostat', part: 'main' }],
  temperature: 21,
};

test('"Wake up with the home" makes the example, which the rules check against a home, and reads back from its text view', () => {
  const d = blocks.wakeRule(OPTIONS);
  assert.deepEqual(strip(d), strip(example));
  // The home the example names, and its units, for the text view.
  format.unitTable.value = {
    celsius: { symbol: '°C', quantity: 'temperature', factor: 1, offset: 0 },
    percent: { symbol: '%', quantity: 'ratio', factor: 1, offset: 0 },
    kelvin: { symbol: 'K', quantity: 'colour_temperature', factor: 1, offset: 0 },
  };
  const dev = (id, name, capability) => ({ id, name, parts: [{ id: 'main', capabilities: [{ capability }] }] });
  live.places.value = [
    { id: 'p_home', name: 'Home', type: 'home' },
    { id: 'p_bedroom', name: 'Bedroom', type: 'room', parent: 'p_home' },
  ];
  live.devices.value = [
    dev('d_amy_alarm', "Amy's alarm", 'alarm'),
    dev('d_bedroom_thermostat', 'Bedroom thermostat', 'thermostat'),
    dev('d_bedroom_blind', 'Bedroom blind', 'window_covering'),
    dev('d_bedroom_speaker', 'Bedroom speaker', 'media_playback'),
    dev('d_voice', 'House voice', 'speech'),
  ];
  assert.equal(d.name, 'Wake up with the home');
  const text = parse.printDoc(d);
  const back = parse.parseDoc(text, d);
  assert.ok('doc' in back, `${back.error}\n${text}`);
  assert.deepEqual(strip(back.doc), strip(d));
  assert.ok(blocks.BLOCKS.some((b) => b.id === 'wake_alarm' && b.form), 'offered, asking first');
});

test('a fade longer than 10 minutes is steps of at most 10, each waited for; without a voice a chime; nothing chosen, no path', () => {
  const steps = (d) => d.then[0].branches.at(-1).then[0].branches[0].filter((s) => s.id.startsWith('rise_') || s.id.startsWith('wait_'));
  const long = steps(blocks.wakeRule({ ...OPTIONS, minutes: 25 }));
  assert.deepEqual(
    long.map((s) => [s.id, s.args?.level?.number, s.args?.transition?.duration ?? s.for?.duration]),
    [
      ['rise_1_1', 27, 'PT8M20S'],
      ['wait_1', undefined, 'PT8M20S'],
      ['rise_2_1', 53, 'PT8M20S'],
      ['wait_2', undefined, 'PT8M20S'],
      ['rise_3_1', 80, 'PT8M20S'],
      ['wait_3', undefined, 'PT8M20S'],
    ],
  );
  assert.deepEqual(steps(blocks.wakeRule({ ...OPTIONS, minutes: 10 })).map((s) => s.id), ['rise_1_1', 'wait_1'], 'ten minutes at once');
  const chime = blocks.wakeRule({ ...OPTIONS, speaker: undefined, voice: undefined, chime: { device: 'd_hub_buzzer', part: 'buzzer' }, thermostats: [] });
  assert.deepEqual(chime.when.map((w) => w.id), ['waking', 'stopped'], 'no heating without a thermostat');
  const paths = chime.then[0].branches[0].then[0].branches;
  assert.deepEqual(paths[2], [{ id: 'chime', do: 'command', target: { device: 'd_hub_buzzer', part: 'buzzer' }, capability: 'siren', command: 'start', args: { tone: { option: 'chime' } } }]);
  const blindOnly = blocks.wakeRule({ ...OPTIONS, lights: [], speaker: undefined, thermostats: [] });
  assert.deepEqual(blindOnly.then[0].branches[0].then.map((s) => s.id), ['open_1'], 'one path is no parallel');
});

// ------------------------------------------------------------------ the preview

test('the preview says the next ring and why, and the days the viewer\'s own day types skip, never an event', () => {
  const s = anasAlarm().helper;
  const when = (t) => `${format.dayName(t, 'short')} ${format.time(t)}`;
  const at = new Date(MONDAY).toISOString();
  assert.deepEqual(alarm.previewLines(s, { next: at, why: 'time' }, [], 'UTC'), [`Next: ${when(MONDAY)}`]);
  assert.deepEqual(alarm.previewLines(s, { next: at, why: 'early_event' }, [], 'UTC'), [`Next: ${when(MONDAY)}, because the first event is at ${format.time(MONDAY + 45 * 60_000)}`]);
  const kept = new Date(Date.parse('2030-01-07T05:30:00Z')).toISOString();
  assert.deepEqual(alarm.previewLines(s, { next: kept, why: 'early_event' }, [], 'UTC'), [`Next: ${when(Date.parse(kept))}, earlier for an early event`], 'kept to 05:30: the event is not known');
  assert.deepEqual(alarm.previewLines(s, { next: at, why: 'time', skip_next: true }, [], 'UTC'), [`Next: ${when(MONDAY)}, the one before skipped`]);
  // Thursday a public holiday (skipped), Saturday a vacation but no time, Friday a school holiday (rings).
  const days = [
    { date: '2030-01-10', day_type: 'public_holiday' },
    { date: '2030-01-11', day_type: 'school_holiday' },
    { date: '2030-01-12', day_type: 'vacation' },
  ];
  const lines = alarm.previewLines(s, { next: null }, days, 'UTC');
  assert.equal(lines[0], 'No ring in the coming week');
  assert.deepEqual(lines.slice(1), [`Skips ${format.dayAhead('2030-01-10')}, Public holiday`]);
});

// ------------------------------------------------------------------ Settings › Calendar

test("Settings › Calendar makes the viewer's own alarm, changes it at once, tries it and opens the block for it", async () => {
  live.devices.value = [];
  let made = null;
  answers((method, path, body) => {
    if (method === 'POST' && path === '/devices/helpers') return (made = anasAlarm());
    if (method === 'PATCH') return { ...anasAlarm(), helper: { ...anasAlarm().helper, ...body } };
    if (path.startsWith('/calendar/days')) return { from: '2030-01-07', to: '2030-01-14', days: [{ date: '2030-01-10', day_type: 'public_holiday' }] };
    if (path.endsWith('/command')) return { id: 'op_1', state: 'confirmed' };
    return {};
  });
  live.devices.value = [];
  const at = await show(h(alarm.WakeAlarm, {}));
  assert.match(at.textContent, /Wake-up alarm/);
  assert.equal(at.all((n) => n.attributes.role === 'switch').length, 1, 'off: only its switch');
  at.all((n) => n.attributes.role === 'switch')[0].click();
  await settle();
  const add = requests.find((r) => r.method === 'POST' && r.path === '/devices/helpers');
  assert.equal(add.body.type, 'alarm');
  assert.equal(add.body.person, 'u_amy', 'her own');
  assert.deepEqual(add.body.times, { mon: '07:00', tue: '07:00', wed: '07:00', thu: '07:00', fri: '07:00' });
  assert.ok(made);
  // Her alarm with its next ring: the preview, the form and its buttons.
  anasAlarm({ next: new Date(MONDAY).toISOString(), why: 'early_event' });
  await settle();
  assert.match(at.textContent, /Next: .*, because the first event is at/);
  assert.match(at.textContent, /Skips .*, Public holiday/);
  const days = requests.filter((r) => r.path.startsWith('/calendar/days'));
  assert.ok(days.at(-1).path.includes('people=u_amy'), "her own day types: " + days.at(-1).path);
  assert.match(at.textContent, /Mon–Fri/);
  assert.match(at.textContent, /Holidays and days off/);
  assert.match(at.textContent, /45 min before the first event, not before/);
  // School holidays switched on: changed at once, her person left as it is.
  requests.length = 0;
  at.all((n) => n.is('switch-row') && n.textContent.startsWith('School holidays'))[0].all((n) => n.attributes.role === 'switch')[0].click();
  await settle();
  const patch = requests.find((r) => r.method === 'PATCH');
  assert.equal(patch.path, '/devices/d_amy_alarm/helper');
  assert.deepEqual(patch.body.skip, ['vacation', 'day_off', 'public_holiday', 'school_holiday']);
  assert.equal(patch.body.person, undefined);
  // Try it rings now.
  requests.length = 0;
  buttons(at, 'Try it')[0].click();
  await settle();
  assert.deepEqual(commands(), [['/devices/d_amy_alarm/command', 'ring', undefined]]);
  // Wake the room too: "Wake up with the home" for this alarm.
  const pushed = [];
  const was = history.pushState;
  history.pushState = (_s, _t, url) => void pushed.push(String(url));
  buttons(at, 'Wake the room too')[0].click();
  await settle();
  history.pushState = was;
  assert.deepEqual(pushed, ['/automation/rules/new?alarm=d_amy_alarm']);
  // Off: no day rings, the alarm stays.
  requests.length = 0;
  at.all((n) => n.attributes.role === 'switch')[0].click();
  await settle();
  assert.deepEqual(requests.find((r) => r.method === 'PATCH').body.times, {});
});

// ------------------------------------------------------------------ the tile

test("the helper's tile shows the next ring and why, with Skip next, and Snooze and Stop while it rings", async () => {
  answers(() => ({ id: 'op_1', state: 'confirmed' }));
  const d = anasAlarm({ next: new Date(MONDAY).toISOString(), why: 'early_event' });
  const at = await show(h(tile.Tile, { spec: { key: 'd_amy_alarm/main', device: d, part: d.parts[0], kind: 'wakeup' } }));
  assert.ok(at.textContent.includes(`${format.dayName(MONDAY, 'short')} ${format.time(MONDAY)} · early event`), at.textContent);
  buttons(at, 'Skip next')[0].click();
  await settle();
  assert.deepEqual(commands(), [['/devices/d_amy_alarm/command', 'skip', { skip_next: true }]]);
  anasAlarm({ next: new Date(MONDAY + 86400_000).toISOString(), why: 'time', skip_next: true });
  await settle();
  assert.match(at.textContent, /one skipped/);
  assert.equal(buttons(at, 'Ring next').length, 1, 'taken back');
  anasAlarm({ state: 'ringing' });
  await settle();
  assert.match(at.textContent, /Ringing/, 'in words, not colour alone');
  assert.deepEqual(
    at.all((n) => n.is('tile-act')).map((b) => b.attributes['aria-label']),
    ['Snooze', 'Stop'],
  );
  requests.length = 0;
  buttons(at, 'Snooze')[0].click();
  await settle();
  assert.deepEqual(commands(), [['/devices/d_amy_alarm/command', 'snooze', undefined]]);
  anasAlarm({ state: 'snoozed', snoozed_until: new Date(MONDAY + 9 * 60_000).toISOString() });
  await settle();
  assert.ok(at.textContent.includes(`Snoozed until ${format.time(MONDAY + 9 * 60_000)}`), at.textContent);
  assert.deepEqual(at.all((n) => n.is('tile-act')).map((b) => b.attributes['aria-label']), ['Stop']);
});

test("a ring's toast stays with Snooze and Stop until answered, and goes when it is answered on another device", async () => {
  toasts.toasts.value = [];
  const ring = { id: 'n_ring', at: '2030-01-07T06:45:00Z', message: 'Time to get up: 06:45', importance: 'high', home: 'p_home', actions: [{ id: 'snooze', label: 'Snooze' }, { id: 'stop', label: 'Stop' }] };
  sockets.at(-1).say({ type: 'notification', data: ring });
  await settle(10);
  const shown = toasts.toasts.value.filter((x) => x.text === 'Time to get up: 06:45');
  assert.equal(shown.length, 1);
  assert.equal(shown[0].ttl, 0, 'it stays');
  assert.deepEqual(shown[0].actions.map((a) => a.label), ['Snooze', 'Stop']);
  sockets.at(-1).say({ type: 'notification', data: { ...ring, answered: 'stop' } });
  await settle(10);
  assert.deepEqual(toasts.toasts.value.filter((x) => x.text === 'Time to get up: 06:45'), [], 'marked done wherever it shows');
});
