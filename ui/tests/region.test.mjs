// The person's own way (docs/development/ui.md, "The person's own way"):
// how values are written for who chose a country, a clock or a unit; what
// the browser keeps for the next first paint, and whose it is; a language
// chosen before anybody signed in; a wall panel and a demo, which keep to
// their browser; the page in Settings.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { h } from 'preact';
import { after, beforeEach, test } from 'node:test';
import { answers, done, draw, load, openNewest, refused, requests, servedTexts, settle, sockets } from './harness.mjs';

const kept = new Map();
/** What the tab keeps for this visit. */
const visit = new Map();
const storage = (m) => ({ getItem: (k) => m.get(k) ?? null, setItem: (k, v) => void m.set(k, String(v)), removeItem: (k) => void m.delete(k) });
globalThis.localStorage = storage(kept);
globalThis.sessionStorage = storage(visit);

const texts = await load('/src/text/t.ts');
const format = await load('/src/text/format.ts');
const { keepOwn, keptOwn, own } = await load('/src/text/own.ts');
const system = await load('/src/state/system.ts');
const { panel } = await load('/src/state/panel.ts');
const region = await load('/src/state/region.ts');
const time = await load('/src/calendar/time.ts');

after(done);

const browser = (...tags) => Object.assign(globalThis.navigator, { language: tags[0], languages: tags });
const SYSTEM = { name: 'Home', home: 'p_home', version: '0', time_zone: 'Europe/London', units: { temperature: 'celsius' }, licence: {} };
const amy = (r = {}) => ({ person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' }, region: r });
const ted = (r = {}) => ({ person: { id: 'u_ted', name: 'Ted' }, rights: {}, region: r });
const put = () => requests.filter((q) => q.method === 'PUT').map((q) => [q.path, q.body]);
const copy = () => JSON.parse(kept.get('homesm.region') ?? 'null');
const at = '2026-12-30T21:05:00Z';
const plain = (s) => s.replace(/\s/g, ' ');

/** What the core keeps for the person, and refuses with. */
let stored = {};
let fails;
const core = (method, path, body) => {
  if (path !== '/region') return [];
  if (fails) return fails;
  if (method === 'PUT') stored = region.withRegion(stored, body);
  return stored;
};

beforeEach(async () => {
  kept.clear();
  visit.clear();
  stored = {};
  fails = undefined;
  answers(core);
  requests.length = 0;
  browser('en-GB');
  panel.value = null;
  system.demo.value = null;
  keepOwn({});
  await texts.setLanguage('en');
  system.setSystem(SYSTEM);
});

test('a country chosen decides how numbers, dates and the clock are written, in the words of the language', async () => {
  const seen = async (l, r, clockOnly) => {
    servedTexts(l);
    await texts.setLanguage(l);
    keepOwn(clockOnly ?? r);
    return [format.num(12345.6, 1), format.date(at, 'short'), format.date(at), format.time(at), format.region()].map(plain);
  };
  assert.deepEqual(await seen('en', { country: 'GB' }), ['12,345.6', '30/12/2026', '30 Dec 2026', '21:05', 'GB']);
  assert.deepEqual(await seen('en', { country: 'US' }), ['12,345.6', '12/30/26', 'Dec 30, 2026', '9:05 PM', 'US']);
  assert.deepEqual(await seen('en', { country: 'US', clock: 'h24' }), ['12,345.6', '12/30/26', 'Dec 30, 2026', '21:05', 'US']);
  assert.deepEqual(await seen('en', { country: 'GB', clock: 'h12' }), ['12,345.6', '30/12/2026', '30 Dec 2026', '9:05 pm', 'GB']);
  assert.deepEqual(await seen('de', { country: 'AT' }), ['12 345,6', '30.12.26', '30.12.2026', '21:05', 'AT']);
  // A country that writes in no way of the language's: its numbers and its clock, the language's words.
  assert.deepEqual(await seen('fr', { country: 'US' }), ['12,345.6', '12/30/26', '30 déc. 2026', '9:05 PM', 'US']);
  // Digits and years everybody here counts by.
  const th = await seen('en', { country: 'TH' });
  assert.ok(th[1].endsWith('26') && !th[1].includes('69'), th[1]);
  assert.equal((await seen('en', { country: 'EG' }))[0], '12,345.6');
  // Only the clock chosen: the browser's region with it.
  browser('de-DE');
  assert.deepEqual(await seen('de', { clock: 'h12' }), ['12.345,6', '30.12.26', '30.12.2026', '9:05 PM', 'DE']);
  servedTexts('en');
});

test('words around a value are the language’s and the week starts as the person says', () => {
  keepOwn({ country: 'DE' });
  assert.equal(format.weekday(0, 'long'), 'Monday');
  assert.equal(time.firstDay(), 0);
  keepOwn({ country: 'US' });
  assert.equal(time.firstDay(), 6);
  keepOwn({ country: 'US', first_day: 'sat' });
  assert.equal(time.firstDay(), 5);
  assert.equal(time.regionFirstDay(), 6, 'the region’s own, which the page names');
  assert.equal(format.regionClock(), 'h12');
  assert.equal(time.clock(at), format.time(at));
});

test('every language has its way in every country the core knows', async () => {
  const { COUNTRIES } = await load('/src/pages/settings/Region.tsx');
  const table = readFileSync(new URL('../../crates/homesm-words/src/regions.rs', import.meta.url), 'utf8');
  const known = [...table.matchAll(/of: "([^"]*)"/g)].flatMap((m) => m[1].replace(/\\\s+/g, ' ').split(/\s+/)).filter((c) => /^[A-Z]{2}$/.test(c));
  assert.deepEqual([...COUNTRIES].sort(), known.sort(), 'the page offers what the core takes');
  for (const l of texts.languages) for (const c of COUNTRIES) {
    const tag = format.regionLocale(l, c);
    assert.equal(new Intl.Locale(tag).region, c, `${l} in ${c}: ${tag}`);
    assert.match(new Intl.NumberFormat(tag).format(5), /^5$/, tag);
  }
});

test('temperatures are in the person’s unit, else the home’s; on a wall panel always the home’s', () => {
  const unit = () => format.formatPrefs.value.temperature;
  assert.equal(unit(), 'celsius');
  keepOwn({ temperature: 'fahrenheit' });
  assert.equal(unit(), 'fahrenheit');
  system.setSystem({ ...SYSTEM, name: 'Our home' });
  assert.equal(unit(), 'fahrenheit', 'the home read again');
  panel.value = { page: '' };
  assert.equal(unit(), 'celsius');
  panel.value = null;
  assert.equal(unit(), 'fahrenheit');
  keepOwn({});
  system.setSystem({ ...SYSTEM, units: { temperature: 'fahrenheit' } });
  assert.equal(unit(), 'fahrenheit');
});

test('the browser keeps a copy for the first paint, and the core’s word wins when it arrives', async () => {
  servedTexts('de');
  await region.takeRegion(amy({ language: 'de', country: 'AT', clock: 'h12' }));
  assert.equal(texts.lang.value, 'de');
  assert.deepEqual(copy(), { of: 'u_amy', region: { language: 'de', country: 'AT', clock: 'h12' } });
  assert.equal(texts.preferredLanguage(), 'de');
  assert.deepEqual(keptOwn(), { language: 'de', country: 'AT', clock: 'h12' });
  assert.equal(requests.filter((r) => r.path === '/region').length, 0, 'nothing is sent');
  // On another device she went back to the browser's language and took the United Kingdom.
  servedTexts('en');
  await region.takeRegion(amy({ country: 'GB' }));
  assert.equal(texts.lang.value, 'en');
  assert.deepEqual(copy(), { of: 'u_amy', region: { country: 'GB' } });
  assert.deepEqual(own.value, { country: 'GB' });
});

test('a language picked on the way in becomes the person’s own when they have none', async () => {
  servedTexts('fr');
  await texts.setLanguage('fr', true);
  assert.equal(kept.get('homesm.lang'), 'fr');
  await region.takeRegion(amy());
  assert.deepEqual(requests.filter((r) => r.method === 'PUT').map((r) => [r.path, r.body]), [['/region', { language: 'fr' }]]);
  assert.deepEqual(copy(), { of: 'u_amy', region: { language: 'fr' } });
  assert.ok(!kept.has('homesm.lang'), 'it is theirs now, not the browser’s');
  assert.equal(texts.lang.value, 'fr');
  // Theirs already: the browser's gives way.
  requests.length = 0;
  servedTexts('de');
  await texts.setLanguage('de', true);
  servedTexts('fr');
  await region.takeRegion(amy({ language: 'fr' }));
  assert.equal(texts.lang.value, 'fr');
  assert.ok(!kept.has('homesm.lang'));
  assert.equal(requests.filter((r) => r.method === 'PUT').length, 0);
  servedTexts('en');
});

test('one that could not be given to the person is shown all the same, and given the next time', async () => {
  servedTexts('fr');
  await texts.setLanguage('fr', true);
  fails = refused(503, 'service_unavailable');
  await region.takeRegion(amy());
  assert.equal(texts.lang.value, 'fr');
  assert.equal(kept.get('homesm.lang'), 'fr');
  fails = undefined;
  // Another person meanwhile: it was not their pick.
  await region.takeRegion(ted());
  assert.deepEqual(stored, {});
  await region.takeRegion(amy());
  assert.deepEqual(stored, { language: 'fr' });
  assert.equal(own.value.language, 'fr');
  servedTexts('en');
});

test('a language the browser kept from another visit is shown to whoever has none, and saved for nobody', async () => {
  // As the version before kept it, chosen in Settings by whoever was signed in.
  kept.set('homesm.lang', 'fr');
  servedTexts('fr');
  for (const who of [amy(), ted()]) {
    await region.takeRegion(who);
    assert.equal(texts.lang.value, 'fr');
    assert.equal(own.value.language, undefined, 'not theirs');
    assert.equal(texts.preferredLanguage(), 'fr', 'the next first paint too');
    assert.equal(texts.browserLanguage(), 'fr', 'which Settings names');
  }
  assert.equal(kept.get('homesm.lang'), 'fr');
  // One with a language of their own reads theirs, and leaves the browser's to the next.
  servedTexts('de');
  await region.takeRegion(amy({ language: 'de' }));
  assert.equal(texts.lang.value, 'de');
  assert.equal(texts.preferredLanguage(), 'de');
  servedTexts('fr');
  await region.takeRegion(ted());
  assert.equal(texts.lang.value, 'fr');
  assert.deepEqual(put(), []);
  servedTexts('en');
});

test('a language picked on the way in is still the person’s when the page is loaded again for them', async () => {
  servedTexts('fr');
  await texts.setLanguage('fr', true);
  // What a page loaded again has: the browser's storage and the tab's.
  assert.equal((await load('/src/text/own.ts')).pickedFor('u_ted'), 'fr');
  assert.deepEqual([...visit], [['homesm.picked', '']]);
  await region.takeRegion(ted());
  assert.deepEqual(put(), [['/region', { language: 'fr' }]]);
  assert.equal(visit.size, 0);
  servedTexts('en');
});

test('nobody takes over what another person chose on the same browser', async () => {
  servedTexts('de');
  await region.takeRegion(amy({ language: 'de', country: 'AT' }));
  requests.length = 0;
  servedTexts('en');
  await region.takeRegion({ person: { id: 'u_ted', name: 'Ted' }, rights: {}, region: {} });
  assert.equal(requests.filter((r) => r.path === '/region').length, 0);
  assert.equal(texts.lang.value, 'en');
  assert.deepEqual(copy(), { of: 'u_ted', region: {} });
});

test('a choice shows at once, is sent alone and is taken back when refused', async () => {
  stored = { country: 'GB' };
  await region.takeRegion(amy(stored));
  requests.length = 0;
  const saved = region.chooseRegion({ clock: 'h12' });
  assert.equal(format.formatPrefs.value.clock, 'h12', 'before the core answers');
  await saved;
  assert.deepEqual(requests.map((r) => [r.method, r.path, r.body]), [['PUT', '/region', { clock: 'h12' }]]);
  assert.deepEqual(copy(), { of: 'u_amy', region: { country: 'GB', clock: 'h12' } });
  await region.chooseRegion({ clock: null });
  assert.deepEqual(stored, { country: 'GB' });
  assert.deepEqual(own.value, { country: 'GB' });
  // Two at once: both stay.
  await Promise.all([region.chooseRegion({ temperature: 'fahrenheit' }), region.chooseRegion({ first_day: 'sun' })]);
  assert.deepEqual(own.value, { country: 'GB', temperature: 'fahrenheit', first_day: 'sun' });
  fails = refused(422, 'invalid', '/country');
  await assert.rejects(region.chooseRegion({ country: 'QQ' }));
  assert.equal(own.value.country, 'GB');
  assert.equal(copy().region.country, 'GB');
});

test('a language changed and changed back before its texts came ends in the last one', async () => {
  await region.takeRegion(amy({ language: 'en' }));
  stored = { language: 'en' };
  await Promise.all([region.chooseRegion({ language: 'sv' }), region.chooseRegion({ language: 'en' })]);
  await settle();
  assert.equal(texts.lang.value, 'en');
  assert.equal(own.value.language, 'en');
});

test('what they choose on another device shows on an open page at once; a wall panel and a demo do not hear it', async () => {
  const live = await load('/src/state/live.ts');
  system.session.value = amy();
  await region.takeRegion(amy());
  live.startEvents();
  const release = live.acquire('region');
  const say = async (data) => {
    openNewest();
    sockets.at(-1).say({ type: 'changed', topic: 'region', data });
    await settle(20);
  };
  servedTexts('de');
  await say({ language: 'de', country: 'AT', clock: 'h12' });
  assert.equal(texts.lang.value, 'de');
  assert.equal(format.region(), 'AT');
  assert.deepEqual(copy(), { of: 'u_amy', region: { language: 'de', country: 'AT', clock: 'h12' } });
  panel.value = { page: '' };
  servedTexts('en');
  await say({ country: 'US' });
  assert.equal(format.region(), 'AT');
  panel.value = null;
  system.demo.value = { withUnits: (x) => x, told: (x) => x, withMenu: (m) => m };
  await say({ country: 'US' });
  assert.equal(format.region(), 'AT');
  system.demo.value = null;
  await say({});
  assert.equal(texts.lang.value, 'en');
  assert.equal(format.region(), 'GB');
  release();
  live.stopEvents();
});

test('a session that says nothing of the region is one where nothing was chosen', async () => {
  await region.takeRegion({ person: { id: 'u_amy', name: 'Amy' }, rights: {} });
  assert.deepEqual(own.value, {});
  assert.equal(texts.lang.value, 'en');
});

test('a wall panel keeps to what its browser had, and gives the person nothing', async () => {
  kept.set('homesm.lang', 'fr');
  panel.value = { page: '' };
  await region.takeRegion(amy({ language: 'de' }));
  assert.equal(requests.filter((r) => r.path === '/region').length, 0);
  assert.equal(kept.get('homesm.lang'), 'fr');
  assert.equal(copy(), null);
});

test('a wall panel starts the week as the person it is signed in as chose, and keeps its browser’s formats', () => {
  keepOwn({ country: 'DE', first_day: 'mon' });
  panel.value = { page: '' };
  system.session.value = amy({ country: 'US', clock: 'h12', first_day: 'sun' });
  assert.equal(time.firstDay(), 6);
  assert.equal(format.region(), 'DE');
  assert.equal(format.formatPrefs.value.clock, undefined);
  // None chosen: the region's, whatever the browser had when it became a panel.
  system.session.value = amy();
  keepOwn({ country: 'DE', first_day: 'sat' });
  assert.equal(time.firstDay(), 0);
  // A demo's visitor is not the person of its story.
  system.demo.value = { withUnits: (x) => x, told: (x) => x, withMenu: (m) => m };
  assert.equal(time.firstDay(), 5);
  system.demo.value = null;
  panel.value = null;
  assert.equal(time.firstDay(), 5, 'a page follows its person’s own');
  system.session.value = null;
});

/** The page, and its select under a label with the texts of its choices. */
async function opened() {
  const { RegionSection } = await load('/src/pages/settings/Region.tsx');
  const page = await draw(h(RegionSection, {}));
  const field = (label) => {
    const l = page.all((n) => n.localName === 'label' && n.textContent.trim() === label)[0];
    assert.ok(l, `${label} in ${page.textContent.slice(0, 200)}`);
    const id = l.attributes.for ?? l.htmlFor ?? l.attributes.htmlFor;
    const select = page.all((n) => n.localName === 'select' && (n.attributes.id ?? n.id) === id)[0];
    return { select, choices: select.all((n) => n.localName === 'option').map((n) => n.textContent) };
  };
  return { page, field };
}

test('the page: each choice, what is so without one, and the home’s time zone', async () => {
  system.session.value = amy();
  await region.takeRegion(amy());
  const { page, field } = await opened();
  assert.match(page.textContent, /How HomeSM shows things to you, on every device you are signed in on\./);
  assert.equal(field('Language').choices[0], 'As the browser: English');
  assert.equal(field('Language').choices.length, texts.languages.length + 1);
  assert.deepEqual(field('Temperature').choices, ['As the home: Degrees Celsius (°C)', 'Degrees Celsius (°C)', 'Degrees Fahrenheit (°F)']);
  assert.equal(field('Dates and numbers').choices[0], 'As the browser: United Kingdom');
  assert.equal(field('Dates and numbers').choices[1], 'Afghanistan');
  assert.deepEqual(field('Clock').choices, ['As the region: 24 hours', '24 hours', '12 hours']);
  assert.equal(field('First day of the week').choices[0], 'As the region: Monday');
  assert.match(page.textContent, /Times are in the home’s time zone, Europe\/London, the one its automations run by\. Money is in the home’s currency\./);
  assert.match(page.textContent, /Change the home’s time zone/);
  assert.match(page.textContent, /\d+\/\d+\/\d{4} · 1,234\.5/);
  // A region chosen: its example, its clock and its week.
  await region.chooseRegion({ country: 'US' });
  await settle();
  assert.equal(field('Dates and numbers').choices[0], 'As the browser: United Kingdom');
  assert.equal(field('Clock').choices[0], 'As the region: 12 hours');
  assert.equal(field('First day of the week').choices[0], 'As the region: Sunday');
  await region.chooseRegion({ clock: 'h24' });
  await settle();
  assert.equal(field('Clock').choices[0], 'As the region: 12 hours', 'the region’s own, whatever is chosen');
});

test('who may not change the home reads its time zone without the way there', async () => {
  system.session.value = { ...amy(), rights: { home: 'control' } };
  const { page } = await opened();
  assert.match(page.textContent, /Europe\/London/);
  assert.doesNotMatch(page.textContent, /Change the home’s time zone/);
});

test('in a demo the choices stay in the browser, and the page says so', async () => {
  system.demo.value = { withUnits: (s) => s, told: (x) => x, withMenu: (m) => m };
  const { page } = await opened();
  assert.match(page.textContent, /What you choose here is kept in this browser\./);
  await region.chooseRegion({ country: 'US', temperature: 'fahrenheit' });
  servedTexts('de');
  await region.chooseRegion({ language: 'de' });
  assert.equal(requests.filter((r) => r.path === '/region').length, 0);
  assert.equal(kept.get('homesm.lang'), 'de', 'where the demo’s door reads it');
  assert.deepEqual(copy(), { region: { country: 'US', temperature: 'fahrenheit' } });
  assert.deepEqual(keptOwn(), { language: 'de', country: 'US', temperature: 'fahrenheit' });
  assert.equal(texts.lang.value, 'de');
  servedTexts('en');
  await region.chooseRegion({ language: null, country: null, temperature: null });
  assert.equal(texts.lang.value, 'en');
  assert.equal(kept.size, 0);
});
