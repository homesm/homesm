// A demo set in the visitor's city (src/demo/place.ts and there.ts, docs/development/ui.md, "The visitor's city"):
// the city is the home's own or a chosen one, which stays in the browser and is sent nowhere; what is on the map stands there, and
// the calendar shows its country's public holidays. The clock, the sun and the family's days stay as they are.
import assert from 'node:assert/strict';
import { h, render } from 'preact';
import { after, before, beforeEach, test } from 'node:test';
import { answers, done, draw, load, modulesRead, refused, requests, settle } from './harness.mjs';

after(done);

const storage = () => {
  const m = new Map();
  return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, String(v)), removeItem: (k) => m.delete(k) };
};
globalThis.localStorage = storage();
globalThis.sessionStorage = storage();

const KEY = 'homesm.demo.city';
const LONDON = { name: 'London', country: 'GB', latitude: 51.51, longitude: -0.13 };
const VIENNA = { name: 'Vienna', country: 'AT', latitude: 48.21, longitude: 16.37 };
const EDINBURGH = { name: 'Edinburgh', country: 'GB', latitude: 55.95, longitude: -3.2 };
const SUVA = { name: 'Suva', country: 'FJ', latitude: -18.14, longitude: 178.44 };
const HOME = { latitude: 51.51, longitude: -0.13 };
const SYSTEM = {
  name: 'Our house', home: 'p_home', version: '1.0', time_zone: 'Europe/London', setup_needed: false, build: { built: '2027-01-01' }, demo: true, demo_since: '2027-01-01T00:00:00Z',
  units: { temperature: 'celsius' }, energy: { currency: 'GBP' }, energy_on: true, location: HOME, demo_cities: HOME,
};
const holiday = (date, id, name, day_off = true, more = {}) => ({ date, id, name, day_off, kind: day_off ? 'public' : 'observance', area: 'AT', ...more });
const item = (starts, calendar, title, more = {}) => ({ kind: 'event', calendar, event: `e_${starts}`, occurrence: starts, starts, ends: starts, all_day: false, detail: 'full', busy: true, title, can: [], ...more });
const layer = (id, more = {}) => ({ id, name: 'England', events: 11, soon: 0, source: 'holidays', owner: 'home', level: 'full', writable: false, state: 'ok', area: 'GB-ENG', ...more });
const BOXING = item('2026-12-26', 'holidays:GB-ENG', 'Boxing Day', { kind: 'holiday', all_day: true, holiday: { holiday_kind: 'bank', off: true, area: 'GB' } });
const SCHOOL = item('2026-12-20', 'holidays:GB-ENG:school_holidays', 'Christmas holidays', { kind: 'holiday', ends: '2027-01-04', all_day: true, holiday: { holiday_kind: 'school', off: false } });
const SWIM = item('2026-12-26T15:00:00.000Z', 'd_family', 'Swimming', { place: 'City pool', place_point: { latitude: 51.504, longitude: -0.143 } });
const ANSWERS = {
  '/zones': { home_radius: 80, home: { id: 'p_home', ...HOME }, zones: [{ id: 'z_pool', name: 'Pool', latitude: 51.504, longitude: -0.143, radius: 120 }] },
  '/devices/d_car': { id: 'd_car', state: [{ device: 'd_car', part: 'main', capability: 'vehicle', value: 'latitude', data: 51.52 }, { device: 'd_car', part: 'main', capability: 'vehicle', value: 'longitude', data: -0.13 }, { device: 'd_car', part: 'main', capability: 'vehicle', value: 'range', data: 51.5 }] },
  '/calendars': [{ id: 'd_family', name: 'Family', events: 60, source: 'homesm' }, layer('holidays:GB-ENG'), layer('holidays:GB-ENG:school_holidays', { school: true, events: 7 })],
  '/calendar/items': { from: '2026-12-25T23:00:00.000Z', to: '2026-12-29T00:00:00.000Z', items: [SCHOOL, BOXING, SWIM], more: false },
  '/calendar/days': {
    from: '2026-12-26', to: '2027-01-06',
    days: [
      { date: '2026-12-26', counts: { d_family: 2 }, holidays: ['Boxing Day', 'Christmas holidays'], day_type: 'public_holiday' },
      { date: '2026-12-28', holidays: ['Boxing Day (substitute day)', 'Christmas holidays'], day_type: 'public_holiday' },
      { date: '2026-12-29', holidays: ['Christmas holidays'], day_type: 'school_holiday' },
      { date: '2027-01-05', day_type: 'workday' },
      { date: '2027-01-06', day_type: 'workday' },
    ],
  },
  '/holidays/settings': { home: { areas: ['GB-ENG'], kinds: null, default_kinds: ['public', 'bank'] }, me: null, country_from_zone: 'GB', max_more_areas: 4 },
  '/holidays/GB?year=2026&region=GB-ENG': { country: 'GB', region: 'GB-ENG', year: 2026, days: [holiday('2026-12-26', 'boxing_day', 'Boxing Day'), holiday('2026-12-28', 'boxing_day.observed', 'Boxing Day (substitute day)')] },
  '/holidays/GB?year=2027&region=GB-ENG': { country: 'GB', region: 'GB-ENG', year: 2027, days: [] },
  '/holidays/AT?year=2026&lang=en': { country: 'AT', region: null, year: 2026, days: [holiday('2026-10-26', 'national_day', 'National Day'), holiday('2026-12-26', 'st_stephen', 'St. Stephen’s Day'), holiday('2026-12-27', 'half', 'Half a day', true, { part: { from: '12:00' } })] },
  '/holidays/AT?year=2027&lang=en': { country: 'AT', region: null, year: 2027, days: [holiday('2027-01-06', 'epiphany', 'Epiphany')] },
};

let client, system, texts, place, found;
before(async () => {
  client = await load('/src/api/client.ts');
  system = await load('/src/state/system.ts');
  texts = await load('/src/text/t.ts');
  place = await load('/src/demo/place.ts');
});
beforeEach(() => {
  localStorage.removeItem(KEY);
  found = () => ({ cities: [LONDON] });
});

/** The demo as someone opens it whose browser keeps `city`, or none. */
async function visitor(city, more = {}) {
  if (city) localStorage.setItem(KEY, JSON.stringify(city));
  system.demo.value = null;
  client.useDoor(undefined);
  answers((_, path) => (path.startsWith('/demo/cities') ? found(new URLSearchParams(path.split('?')[1])) : ANSWERS[path] ?? ANSWERS[path.split('?')[0]] ?? {}));
  requests.length = 0;
  await system.openSystem({ ...SYSTEM, ...more });
}
const get = (path) => client.request('GET', path);
const asked = () => requests.map((r) => r.path);
/** How far apart two points are, in metres. */
const metres = (a, b) => 111_195 * Math.hypot(a.latitude - b.latitude, (a.longitude - b.longitude) * Math.cos((a.latitude * Math.PI) / 180));

test('a visitor from the home’s own city loads nothing for it', async () => {
  await visitor();
  assert.deepEqual(asked(), ['/demo/cities?lang=en']);
  assert.ok(!modulesRead.has('/src/demo/there.ts'));
  assert.equal(await get('/zones').then((z) => z.home.latitude), 51.51);
  assert.equal(place.chosenCity().name, 'London');
});

test('the home stands in London, by its name in the language, until a city is chosen; a chosen one is asked about no more', async () => {
  found = (q) => ({ cities: [{ ...LONDON, name: q.get('lang') === 'fr' ? 'Londres' : 'London' }] });
  await visitor();
  assert.equal(place.chosenCity().name, 'London');
  assert.equal(place.currencyIn(), 'GBP');
  assert.equal(localStorage.getItem(KEY), null);
  texts.lang.value = 'fr';
  await visitor();
  assert.equal(place.chosenCity().name, 'Londres');
  await visitor(EDINBURGH);
  assert.ok(!asked().some((p) => p.startsWith('/demo/cities')));
  assert.equal(place.chosenCity().name, 'Edinburgh');
  texts.lang.value = 'en';
  // Nobody answers: the demo opens all the same. A demo without a list asks for nothing.
  localStorage.removeItem(KEY);
  found = () => refused(429, 'too_many_attempts');
  await visitor();
  assert.equal(place.chosenCity(), undefined);
  await visitor(undefined, { demo_cities: undefined });
  assert.deepEqual(asked(), []);
});

test('what is on the map stands in the city, as far apart as in the story, and the sun keeps London’s hours', async () => {
  await visitor(VIENNA);
  assert.deepEqual(system.system.value.location, { latitude: 48.21, longitude: 16.37 });
  const sun = system.sunPlace();
  assert.ok(metres(sun, HOME) < 1, JSON.stringify(sun));
  const { home, zones } = await get('/zones');
  assert.deepEqual([home.latitude, home.longitude], [48.21, 16.37]);
  assert.ok(Math.abs(metres(home, zones[0]) - metres(HOME, ANSWERS['/zones'].zones[0])) < 2);
  assert.equal(zones[0].radius, 120);
  // A car says its place in two values, and nothing else of it moves.
  assert.deepEqual((await get('/devices/d_car')).state.map((s) => s.data), [48.22, 16.37, 51.5]);
  // An event's place, and a message of the core.
  assert.equal((await get('/calendar/items?layers=events')).items.find((i) => i.place).place_point.latitude, 48.204);
  assert.deepEqual(system.told({ people: [{ id: 'u_eva', latitude: 51.51, longitude: -0.13 }] }).people[0], { id: 'u_eva', latitude: 48.21, longitude: 16.37 });
  // Where the day begins, a point may lie on either side.
  await visitor(SUVA);
  const east = system.told({ latitude: 51.51, longitude: 2 });
  assert.ok(east.longitude < 180 && east.longitude > 178, JSON.stringify(east));
  assert.ok(Math.abs(system.told({ latitude: 51.51, longitude: 4 }).longitude + 178.855) < 0.01);
});

test('saving Settings › Home moves nothing again, and the unit goes there and back in one open form', async () => {
  await visitor(VIENNA, { maps: { source: 'openfreemap', search: true, radar: 'auto' } });
  system.session.value = { person: { id: 'u_eva', name: 'Eva' }, rights: { home: 'administer' } };
  const { SettingsPage } = await load('/src/pages/Settings.tsx');
  const at = await draw(h(SettingsPage, { params: { section: 'home' } }));
  for (const unit of ['fahrenheit', 'celsius', 'fahrenheit']) {
    at.all((n) => n.localName === 'select' && n.all((o) => o.getAttribute('value') === 'fahrenheit' || o.value === 'fahrenheit').length)[0].fire('change', { currentTarget: { value: unit }, target: { value: unit } });
    await settle();
    requests.length = 0;
    at.all((n) => n.localName === 'form')[0].fire('submit');
    await settle();
    assert.deepEqual(at.all((n) => n.is('field-error')).map((n) => n.textContent), []);
    assert.equal(system.system.value.units.temperature, unit);
    assert.deepEqual(system.system.value.location, { latitude: 48.21, longitude: 16.37 });
    assert.deepEqual(requests.filter((r) => r.method !== 'GET'), []);
  }
  render(null, at);
});

test('the calendar shows the country’s public holidays; the school’s and the family’s days stay', async () => {
  await visitor(VIENNA);
  const all = await get('/calendars');
  assert.deepEqual(all.map((c) => [c.id, c.name, c.area]), [['d_family', 'Family', undefined], ['holidays:GB-ENG', 'Austria', 'AT'], ['holidays:GB-ENG:school_holidays', 'Austria', 'GB-ENG']]);
  const { items } = await get('/calendar/items?from=2026-12-25T23:00:00.000Z&to=2026-12-29T00:00:00.000Z');
  assert.deepEqual(items.map((i) => [i.starts, i.title]), [['2026-12-20', 'Christmas holidays'], ['2026-12-26', 'St. Stephen’s Day'], ['2026-12-26T15:00:00.000Z', 'Swimming'], ['2026-12-27', 'Half a day']]);
  assert.deepEqual(items[1], { ...BOXING, title: 'St. Stephen’s Day', event: 'st_stephen', occurrence: 'st_stephen~20261226', busy: false, holiday: { holiday_kind: 'public', off: true, area: 'AT' } });
  assert.equal(items[3].holiday.from, '12:00');
  const { days } = await get('/calendar/days?from=2026-12-26&to=2027-01-06');
  assert.deepEqual(days.map((d) => [d.date, d.day_type, d.holidays]), [
    ['2026-12-26', 'public_holiday', ['St. Stephen’s Day', 'Christmas holidays']],
    ['2026-12-28', 'school_holiday', ['Christmas holidays']],
    ['2026-12-29', 'school_holiday', ['Christmas holidays']],
    ['2027-01-05', 'workday', undefined],
    ['2027-01-06', 'public_holiday', ['Epiphany']],
  ]);
  const s = await get('/holidays/settings');
  assert.deepEqual([s.home.areas, s.me, s.country_from_zone], [['AT'], null, 'AT']);
  // Each year is asked for once, and what is asked never says where the visitor is but by the country's name.
  const years = asked().filter((p) => /^\/holidays\/[A-Z]/.test(p));
  assert.equal(new Set(years).size, years.length);
  assert.ok(!asked().some((p) => /48\.2|16\.3|Vienna/.test(p)));
});

test('holidays that are not asked for do not come, and those that cannot be read leave the home’s own', async () => {
  await visitor(VIENNA);
  for (const q of ['layers=events', 'calendars=d_family', 'people=u_eva']) assert.ok(!(await get(`/calendar/items?${q}`)).items.some((i) => i.title === 'St. Stephen’s Day'), q);
  await visitor(SUVA);
  assert.ok((await get('/calendar/items')).items.some((i) => i.title === 'Boxing Day'));
  assert.equal((await get('/calendar/days')).days[0].holidays[0], 'Boxing Day');
  assert.deepEqual((await get('/holidays/settings')).home.areas, ['GB-ENG']);
  // In the home's own country they are the same ones.
  await visitor(EDINBURGH);
  requests.length = 0;
  assert.deepEqual((await get('/calendars')).map((c) => c.name), ['Family', 'England', 'England']);
  assert.ok((await get('/calendar/items')).items.some((i) => i.title === 'Boxing Day'));
  assert.ok(!asked().some((p) => /^\/holidays\/[A-Z]/.test(p)));
});

test('the banner offers no other city: it is chosen at the door alone', async () => {
  await visitor(VIENNA);
  const banner = await draw(h(system.demo.value.Banner));
  await settle();
  assert.match(banner.textContent, /^Demo: a simulated home\. Nothing you change is kept\. Version 1\.0\.Look around$/);
});
