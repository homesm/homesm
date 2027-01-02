// What an activity line says (docs/development/ui.md, "Why did this happen?"):
// what a command did, as a person says it, with what it was set to; a value
// whose words say it all without its name; a list's item and a calendar's
// event by their names; and what failed by what was asked.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { done, load, servedTexts } from './harness.mjs';

let causes, text;
const value = (id, type, unit) => ({ id, title: id, type, unit });
const CAPABILITIES = [
  { id: 'onoff', values: [value('on', 'boolean')], commands: [{ id: 'turn_off', title: 'Turn off' }] },
  { id: 'level', values: [value('level', 'number', 'percent')], commands: [] },
  { id: 'thermostat', values: [value('setpoint', 'number', 'celsius')], commands: [] },
  { id: 'alarm_panel', values: [value('state', 'enum')], commands: [] },
  { id: 'volume', values: [value('volume', 'number', 'percent')], commands: [] },
  { id: 'operational_state', values: [value('state', 'enum'), value('program', 'enum')], commands: [] },
  { id: 'contact', values: [value('open', 'boolean')], commands: [] },
  { id: 'temperature', values: [value('temperature', 'number', 'celsius')], commands: [] },
  { id: 'battery', values: [value('low', 'boolean')], commands: [] },
];
const device = (id, name) => ({ id, name, module: 'sim', parts: [{ id: 'main', capabilities: [] }] });

before(async () => {
  causes = await load('/src/pages/causes.ts');
  text = await load('/src/text/t.ts');
  const system = await load('/src/state/system.ts');
  const live = await load('/src/state/live.ts');
  const format = await load('/src/text/format.ts');
  system.catalogue.value = { version: 1, capabilities: CAPABILITIES, kinds: [] };
  system.people.value = [{ id: 'u_mia', name: 'Mia' }];
  format.unitTable.value = { percent: { symbol: '%', quantity: 'ratio', factor: 1, offset: 0 }, celsius: { symbol: '°C', quantity: 'temperature', factor: 1, offset: 0 } };
  live.devices.value = [device('d_hob', 'Hob'), device('d_lamp', 'Hall lamp'), device('d_door', 'Front door'), device('d_chores', 'Chores'), device('d_alarm', 'Alarm')];
});
after(done);

const command = (device, capability, value, args = {}, more = {}) => ({ id: 'a_1', at: '2026-12-30T12:00:00Z', what: 'command', device, part: 'main', capability, value, outcome: 'confirmed', data: { command: value, args }, ...more });
const change = (device, capability, value, data) => ({ id: 'a_1', at: '2026-12-30T12:00:00Z', what: 'change', device, part: 'main', capability, value, data });
const event = (device, capability, value, data) => ({ id: 'a_1', at: '2026-12-30T12:00:00Z', what: 'event', device, part: 'main', capability, value, data, cause: { by: 'device', id: device } });
/** Digits and units with an ordinary space, as the tests write them. */
const said = (a, withDevice = true) => causes.activityText(a, withDevice).replace(/[\u00a0\u202f]/g, ' ');

test('a command says what it did, with what it was set to; on the device\'s own page without its name', () => {
  assert.equal(said(command('d_hob', 'onoff', 'turn_off')), 'Hob turned off');
  assert.equal(said(command('d_hob', 'onoff', 'turn_off'), false), 'Turned off');
  assert.match(said(command('d_lamp', 'level', 'set_level', { level: 50, transition: 'PT2S' })), /^Hall lamp set to 50 ?%$/);
  assert.match(said(command('d_lamp', 'volume', 'set_volume', { volume: 30 })), /^Hall lamp volume set to 30 ?%$/);
  assert.equal(said(command('d_alarm', 'alarm_panel', 'arm', { mode: 'armed_away' })), 'Alarm set to Away');
  // One with no such words is named, as it was asked.
  assert.equal(said(command('d_lamp', 'identify', 'identify')), 'Hall lamp: Show itself');
});

test('what failed was not done: it says what was asked', () => {
  assert.equal(said(command('d_hob', 'onoff', 'turn_off', {}, { outcome: 'failed' })), 'Hob: Turn off');
  assert.equal(said(command('d_hob', 'onoff', 'turn_off', {}, { outcome: 'unknown' })), 'Hob: Turn off');
});

test('a value that says it all stands without its name, any other after it', () => {
  assert.equal(said(change('d_door', 'contact', 'open', false)), 'Front door: Closed');
  assert.equal(said(change('d_hob', 'operational_state', 'state', 'finished')), 'Hob: Finished');
  assert.equal(said(change('d_hob', 'operational_state', 'program', 'eco')), 'Hob: Program: Eco');
  assert.match(said(change('d_door', 'temperature', 'temperature', 21)), /^Front door: temperature: 21°C$/i);
  assert.match(said(change('d_door', 'battery', 'low', true)), /^Front door: .+: Low$/);
});

test('a list\'s item and a calendar\'s event are named, but a private one; who ticked it off is its cause', () => {
  const ticked = event('d_chores', 'list', 'item_done', { by: 'u_mia', text: 'Feed Miso' });
  assert.equal(said(ticked), 'Chores: “Feed Miso” ticked off');
  assert.equal(said(command('d_chores', 'list', 'add', { text: 'Apples' })), 'Chores: “Apples” added');
  assert.equal(causes.causeText(causes.whoCaused(ticked)).text, 'by Mia');
  assert.equal(causes.whoCaused(event('d_chores', 'list', 'item_due', { text: 'Feed Miso' })), undefined, 'the list itself is no cause to name');
  assert.equal(said(event('d_chores', 'calendar', 'soon', { text: 'Swimming' })), 'Chores: “Swimming” starts soon');
  assert.equal(said(event('d_chores', 'calendar', 'soon', { text: '(private event)', private: false })), 'Chores: Event soon');
});

test('in the other languages', async () => {
  const lines = [command('d_hob', 'onoff', 'turn_off'), change('d_door', 'contact', 'open', false)];
  try {
    for (const [lang, want] of Object.entries({ de: ['Hob ausgeschaltet', 'Front door: Geschlossen'], pl: ['Hob: wyłączono', 'Front door: Zamknięte'], it: ['Hob: spento', 'Front door: Chiuso'] })) {
      servedTexts(lang);
      await text.setLanguage(lang);
      assert.deepEqual(lines.map((a) => said(a)), want, lang);
    }
  } finally {
    servedTexts('en');
    await text.setLanguage('en');
  }
});
