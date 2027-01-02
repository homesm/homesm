// The lists of time zones (the first run, Settings › Home, a meter's file):
// each zone once, by today's name and in its order, though Node's engine,
// which is Chrome's, lists some by the first name they had (Europe/Kiev).
// What is saved is the name that came, an old one or today's. Some
// zones are in no list.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, test } from 'node:test';

// The browser of this file is in Kyiv, which its engine calls Europe/Kiev.
process.env.TZ = 'Europe/Kyiv';
const { done, draw, load } = await import('./harness.mjs');
const { h } = await import('preact');

after(done);

/** The old names V8 lists, each with today's: those its list has and the IANA database's zone.tab does not. */
const OLD = {
  'Africa/Asmera': 'Africa/Asmara',
  'America/Buenos_Aires': 'America/Argentina/Buenos Aires',
  'America/Catamarca': 'America/Argentina/Catamarca',
  'America/Coral_Harbour': 'America/Atikokan',
  'America/Cordoba': 'America/Argentina/Cordoba',
  'America/Godthab': 'America/Nuuk',
  'America/Indianapolis': 'America/Indiana/Indianapolis',
  'America/Jujuy': 'America/Argentina/Jujuy',
  'America/Louisville': 'America/Kentucky/Louisville',
  'America/Mendoza': 'America/Argentina/Mendoza',
  'Asia/Calcutta': 'Asia/Kolkata',
  'Asia/Katmandu': 'Asia/Kathmandu',
  'Asia/Rangoon': 'Asia/Yangon',
  'Asia/Saigon': 'Asia/Ho Chi Minh',
  'Atlantic/Faeroe': 'Atlantic/Faroe',
  'Europe/Kiev': 'Europe/Kyiv',
  'Pacific/Enderbury': 'Pacific/Kanton',
  'Pacific/Ponape': 'Pacific/Pohnpei',
  'Pacific/Truk': 'Pacific/Chuuk',
};

/** The zones in no list, by the core's table of each zone's country. */
const countries = readFileSync(new URL('../../crates/homesm-core/src/holidays/zones.rs', import.meta.url), 'utf8');
const NOT = [...countries.matchAll(/\("([^"]+)", "(?:BY|CU|IR|KP|RU|SY)"\)/g)].map((m) => m[1]).filter((z) => Intl.supportedValuesOf('timeZone').includes(z));

const options = (at) => at.all((n) => n.localName === 'select').at(-1).all((n) => n.localName === 'option');
const shown = (at) => options(at).map((o) => o.textContent);
const valueOf = (at, label) => {
  const o = options(at).filter((x) => x.textContent === label);
  assert.equal(o.length, 1, `"${label}" stands ${o.length} times`);
  return o[0].value ?? o[0].attributes.value;
};

test("the first run lists every zone offered once, by today's name, in the order of the names", async () => {
  const { FirstRun } = await load('/src/shell/FirstRun.tsx');
  const at = await draw(h(FirstRun, { onDone() {} }));
  const names = shown(at);
  assert.equal(names.length, Intl.supportedValuesOf('timeZone').length - NOT.length);
  assert.equal(new Set(names).size, names.length);
  for (const [old, today] of Object.entries(OLD)) {
    assert.ok(!names.includes(old.replace(/_/g, ' ')), old);
    assert.ok(names.includes(today), today);
  }
  const plain = names.map((n) => n.replace(/ /g, '_'));
  assert.deepEqual(plain, [...plain].sort());
  // The browser's own zone is the one chosen, and is sent as the browser names it.
  assert.equal(valueOf(at, 'Europe/Kyiv'), Intl.DateTimeFormat().resolvedOptions().timeZone);
});

test("a home's zone saved by either name stands once, as it was saved, and is this browser's own", async () => {
  const { ZoneField } = await load('/src/pages/settings/Where.tsx');
  for (const saved of ['Europe/Kiev', 'Europe/Kyiv']) {
    const at = await draw(h(ZoneField, { value: saved, onValue() {} }));
    assert.equal(valueOf(at, 'Europe/Kyiv'), saved);
    assert.ok(!/This browser is in/.test(at.textContent), at.textContent);
  }
  const at = await draw(h(ZoneField, { value: 'Europe/London', onValue() {} }));
  assert.match(at.textContent, /This browser is in Europe\/Kyiv;/);
});

test("the map opens for an old name where it does for today's: Coral_Harbour in Canada, not in Panama", async () => {
  const { ZONE_PLACES } = await load('/src/map/zones.ts');
  for (const [old, today] of Object.entries(OLD)) {
    assert.ok(ZONE_PLACES[old], old);
    assert.deepEqual(ZONE_PLACES[old], ZONE_PLACES[today.replace(/ /g, '_')], old);
  }
});

test('a zone not offered is in no list and found by no search; one a home has stays its own', async () => {
  for (const z of ['Europe/Moscow', 'Asia/Vladivostok', 'Europe/Minsk', 'Asia/Pyongyang', 'Asia/Damascus', 'Asia/Tehran', 'America/Havana']) assert.ok(NOT.includes(z), z);
  const { zoneOptions } = await load('/src/pages/settings/Where.tsx');
  const { allZones } = await load('/src/home/cards/zones.ts');
  const { findZones } = await load('/src/home/cards/zone-find.ts');
  const listed = zoneOptions('Europe/London').map((o) => o.value);
  for (const z of NOT) {
    assert.ok(!listed.includes(z) && !allZones().includes(z), z);
    assert.ok(!findZones(z.split('/')[1], new Set()).includes(z), z);
  }
  assert.ok(listed.includes('Europe/Simferopol'));
  assert.deepEqual(zoneOptions('Europe/Minsk')[0], { value: 'Europe/Minsk', label: 'Europe/Minsk' });
});

test("a zone the browser's list lacks, as UTC is in Chrome's, is offered first when it is the one chosen", async () => {
  const { zoneOptions } = await load('/src/pages/settings/Where.tsx');
  assert.deepEqual(zoneOptions('UTC')[0], { value: 'UTC', label: 'UTC' });
  assert.ok(!zoneOptions('Europe/London').some((o) => o.value === 'UTC'));
});
