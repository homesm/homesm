// The holidays in Settings › Calendar (calendar/Holidays.tsx and
// calendar/holiday-areas.ts; docs/contracts/holidays.md, "How a home uses
// it"): the home's country without anything to do, another country picked
// from the list, its region, the switch for school holidays, a home whose
// country is not known, and one's own area. Each change is saved at once.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, requests, settle } from './harness.mjs';

const region = (id, name) => ({ id, name, aliases: [] });
const country = (id, name, regions = [], school) => ({ id, name, weekend: ['sat', 'sun'], regions, updated: '2026-12-30', ...(school && { school: { updated: '2026-12-30', regions: school } }) });
const COUNTRIES = [
  country('GB', 'United Kingdom', [region('GB-ENG', 'England'), region('GB-SCT', 'Scotland')]),
  country('DE', 'Germany', [region('DE-BY', 'Bavaria'), region('DE-MV', 'Mecklenburg-Western Pomerania')], [{ id: 'DE-BY', name: 'Bavaria' }, { id: 'DE-MV', name: 'Mecklenburg-Western Pomerania' }, { id: 'DE-MV:bbs', name: 'Vocational Schools', group: true }]),
  country('NL', 'Netherlands', [], [{ id: 'NL-NO', name: 'North' }, { id: 'NL-ZU', name: 'South' }]),
  country('AX', 'Åland Islands'),
];
const DEFAULTS = ['public', 'bank'];

let page, areas, system, home, me;
before(async () => {
  page = await load('/src/calendar/Holidays.tsx');
  areas = await load('/src/calendar/holiday-areas.ts');
  system = await load('/src/state/system.ts');
});
after(done);
beforeEach(() => {
  requests.length = 0;
  home = { areas: ['GB'], kinds: null, school: false, default_kinds: DEFAULTS };
  me = null;
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'] });
  answers((method, path, body) => {
    if (path === '/holidays') return { countries: COUNTRIES };
    if (path === '/holidays/settings') return { home, me, country_from_zone: 'GB', max_more_areas: 4 };
    if (method === 'PUT' && path === '/holidays/settings/home') return (home = { kinds: null, default_kinds: DEFAULTS, ...body });
    if (method === 'PUT' && path === '/holidays/settings/me') return (me = { areas: [], kinds: null, school: false, default_kinds: DEFAULTS, ...body });
    if (path.startsWith('/holidays/school/')) return { country: 'NL', from: '2027-01-01', to: '2027-12-31', updated: '2026-12-30', periods: path.includes('region=') ? [{ from: '2027-07-10', until: '2027-08-22', area: 'NL-NO', name: 'Summer holidays' }] : [] };
    if (path.startsWith('/holidays/')) return { country: 'GB', year: 2027, updated: '2026-12-30', days: [{ date: '2027-12-25', id: 'christmas', name: 'Christmas Day', kind: 'public', day_off: true }] };
    return [];
  });
});
const button = (at, name) => at.all((n) => n.localName === 'button' && n.textContent === name)[0];
const row = (at, name) => at.all((n) => n.is('row-title') && n.textContent === name)[0]?.parentNode?.parentNode;
const puts = () => requests.filter((r) => r.method === 'PUT').map((r) => r.body);

test('a row an area, with the school area it has beside it, and back', () => {
  const { rowsOf, areasOf, schoolAreas } = areas;
  assert.deepEqual(rowsOf(COUNTRIES, ['DE-BY', 'DE-MV', 'DE-MV:bbs', 'NL', 'NL-ZU']), [{ area: 'DE-BY' }, { area: 'DE-MV', school: 'DE-MV:bbs' }, { area: 'NL', school: 'NL-ZU' }]);
  assert.deepEqual(rowsOf(COUNTRIES, ['DE', 'DE-MV:bbs']), [{ area: 'DE', school: 'DE-MV:bbs' }]);
  assert.deepEqual(areasOf([{ area: 'DE-MV', school: 'DE-MV:bbs' }, { area: 'NL', school: 'NL-ZU' }], true), ['DE-MV', 'DE-MV:bbs', 'NL', 'NL-ZU']);
  assert.deepEqual(areasOf([{ area: 'DE-MV', school: 'DE-MV:bbs' }, { area: 'NL' }], false), ['DE-MV', 'NL'], 'a school area goes with the school holidays');
  assert.deepEqual(schoolAreas(COUNTRIES, 'DE-MV').map((r) => r.id), ['DE-MV:bbs']);
  assert.deepEqual(schoolAreas(COUNTRIES, 'DE-BY'), []);
  assert.deepEqual(schoolAreas(COUNTRIES, 'NL').map((r) => r.id), ['NL-NO', 'NL-ZU']);
});

test('a country is found by its name with or without its accents', () => {
  assert.ok(areas.named('aland', 'Åland Islands'));
  assert.ok(areas.named('isl ÅLA', 'Åland Islands'));
  assert.ok(areas.named('', 'Norway'));
  assert.ok(!areas.named('aland x', 'Åland Islands'));
});

test("the home has its country's holidays, and another country is added from the list", async () => {
  const at = await draw(h(page.HolidayCards, {}));
  assert.ok(row(at, 'United Kingdom').textContent.endsWith('Counts for the home'));
  button(at, 'Add a country').click();
  await settle();
  const names = () => at.all((n) => n.is('row-title')).map((n) => n.textContent).slice(1);
  assert.deepEqual(names(), ['Åland Islands', 'Germany', 'Netherlands'], 'by name, without the one that is there');
  row(at, 'Germany').click();
  await settle();
  assert.deepEqual(puts(), [{ areas: ['GB', 'DE'], kinds: null, school: false }]);
  // Its region is asked for at once.
  const region = at.all((n) => n.localName === 'select' && n.textContent.includes('Bavaria'))[0];
  region.value = 'DE-BY';
  region.fire('change');
  await settle();
  assert.deepEqual(puts().at(-1).areas, ['GB', 'DE-BY']);
  assert.ok(row(at, 'Germany · Bavaria').textContent.endsWith('Also shown'));
  button(at, 'Use for the home').click();
  await settle();
  assert.deepEqual(puts().at(-1).areas, ['DE-BY', 'GB']);
});

test('school holidays are a switch, where a country has them', async () => {
  const at = await draw(h(page.HolidayCards, {}));
  assert.ok(!at.textContent.includes('School holidays'), 'none are known for the United Kingdom');
  home = { ...home, areas: ['NL'] };
  const nl = await draw(h(page.HolidayCards, {}));
  nl.all((n) => n.getAttribute?.('role') === 'switch')[0].click();
  await settle();
  assert.deepEqual(puts().at(-1), { areas: ['NL'], kinds: null, school: true });
  row(nl, 'Netherlands').click();
  await settle();
  assert.match(nl.textContent, /No school holidays are known for this area/);
  const school = nl.all((n) => n.localName === 'select' && n.textContent.includes('North'))[0];
  school.value = 'NL-NO';
  school.fire('change');
  await settle();
  assert.deepEqual(puts().at(-1), { areas: ['NL', 'NL-NO'], kinds: null, school: true });
  assert.match(nl.textContent, /Summer holidays/);
});

test('a home with no country shows none, and says so', async () => {
  home = { ...home, areas: [] };
  const at = await draw(h(page.HolidayCards, {}));
  assert.match(at.textContent, /No country is chosen, so no holidays are shown/);
  assert.ok(button(at, 'Add a country'));
});

test('who is no administrator sees the home’s areas, and sets only their own', async () => {
  system.session.value = { person: { id: 'u_ted', name: 'Ted' }, rights: { home: 'use' } };
  const at = await draw(h(page.HolidayCards, {}));
  assert.equal(button(at, 'Add a country'), undefined);
  row(at, 'United Kingdom').click();
  await settle();
  assert.equal(button(at, 'Remove'), undefined);
  const mine = at.all((n) => n.localName === 'select' && n.textContent.startsWith("The home's (United Kingdom)"))[0];
  mine.value = 'NL';
  mine.fire('change');
  await settle();
  assert.deepEqual(puts(), [{ areas: ['NL'], kinds: undefined, school: false }].map((x) => JSON.parse(JSON.stringify(x))));
  mine.value = '';
  mine.fire('change');
  await settle();
  assert.deepEqual(puts().at(-1), {});
});
