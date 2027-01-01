// A demo told in another language, with the story's own texts (demo/texts): the tour finds the flat and the people by
// the names they have there, and what the core answers past the page's door, in English, is not offered.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { h, render } from 'preact';
import { after, before, test } from 'node:test';
import { answers, done, draw, load, servedTexts } from './harness.mjs';

after(done);

const storage = () => {
  const m = new Map();
  return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, String(v)), removeItem: (k) => m.delete(k) };
};
globalThis.localStorage = storage();
globalThis.sessionStorage = storage();
globalThis.dispatchEvent ??= () => true;
globalThis.location.reload = () => {};

const story = (tag) => JSON.parse(readFileSync(new URL(`../../demo/texts/${tag}.json`, import.meta.url), 'utf8'));
const PEOPLE = ['Eva', 'Mia', 'Vera', 'Tom'];
const SYSTEM = { name: 'Our house', home: 'p_home', version: '1.0', time_zone: 'UTC', setup_needed: false, build: { built: '2027-01-01' }, demo: true, chat: true, demo_visitors: PEOPLE.map((name) => ({ person: `u_${name.toLowerCase()}`, name })), demo_texts: { version: 'a', languages: ['de', 'bg'] } };
const FAMILY = { id: 'cal_family', name: 'Family', source: 'homesm', owner: 'home', writable: true, soon: 0 };
const CORE = {
  '/calendars': [FAMILY],
  '/homes': { limit: 20, homes: [{ id: 'p_home', name: 'Our house', local: true, here: true }, { id: 'p_flat', name: "Grandma's flat", local: true }] },
};

let client, system, texts;
before(async () => {
  client = await load('/src/api/client.ts');
  system = await load('/src/state/system.ts');
  texts = await load('/src/text/t.ts');
});

/** The demo as it opens in a language. */
async function opens(tag) {
  system.demo.value = null;
  client.useDoor(undefined);
  answers((_method, path) => (path.startsWith('/demo/texts/') ? story(tag) : (CORE[path] ?? [])));
  servedTexts(tag);
  await texts.setLanguage(tag);
  await system.openSystem(SYSTEM);
}
/** Looks as one of the people, as the core says who one is. */
const as = (name) => (system.session.value = system.told({ person: { id: `u_${name.toLowerCase()}`, name }, rights: { home: 'administer' }, homes: 2, chat: true }));

for (const [tag, flat, mia] of [['de', 'Omas Wohnung', 'Mia'], ['bg', 'Апартаментът на баба', 'Мия']])
  test(`the tour in ${tag}: the flat is a stop, each of the people is told of, and their own stop is first`, async () => {
    await opens(tag);
    const { inTurn, look } = await load('/src/demo/stops.ts');
    as('Eva');
    const found = await look();
    assert.deepEqual(found.grandma?.home, { id: 'p_flat', name: flat });
    const first = () => inTurn(found)[0].id;
    assert.equal(first(), 'home');
    as('Vera');
    assert.equal(first(), 'grandma');
    as('Mia');
    assert.equal(system.session.value.person.name, mia);
    assert.equal(first(), 'kids');
    const { Tour } = await load('/src/demo/Tour.tsx');
    const { setTour } = await load('/src/demo/seen.ts');
    setTour({ view: 'stops', seen: [], at: undefined });
    const at = await draw(h(Tour, {}));
    const own = JSON.parse(readFileSync(new URL(`../src/text/locales/${tag}.json`, import.meta.url), 'utf8'));
    assert.deepEqual(at.all((n) => n.is('tour-person')).map((n) => n.all((x) => x.is('tour-stop-text'))[0]?.textContent), PEOPLE.map((p) => own[`tour.sees_${p.toLowerCase()}`]));
    assert.ok(at.textContent.includes(own['tour.now_mia']), at.textContent);
    render(null, at);
  });

test('a search of the messages and a file the core writes, in English both, are offered only where the demo is told in it', async () => {
  const { ListPage } = await load('/src/chat/List.tsx');
  const { ListFiles } = await load('/src/lists/out/Files.tsx');
  const { CalendarDialog } = await load('/src/calendar/Settings.tsx');
  const shown = async () => {
    const [chat, list, calendar] = [
      await draw(h(ListPage, {})),
      await draw(h(ListFiles, { list: { id: 'd_shop', name: 'Shopping', kind: 'shopping' }, control: true })),
      await draw(h(CalendarDialog, { calendar: FAMILY, onClose() {} })),
    ];
    const out = {
      search: chat.all((n) => n.localName === 'input').length > 0,
      list: list.textContent.includes(texts.t('listout.as_text')) || list.textContent.includes(texts.t('listout.copy')),
      calendar: calendar.all((n) => n.localName === 'a' && /calendar\.ics$/.test(n.attributes.href)).length > 0,
    };
    // Bringing in stays, and the door refuses it as every other change.
    assert.ok(list.textContent.includes(texts.t('listout.choose')) && calendar.textContent.includes(texts.t('cal.bring_in')));
    for (const x of [chat, list, calendar]) render(null, x);
    return out;
  };
  await opens('de');
  as('Eva');
  assert.deepEqual(await shown(), { search: false, list: false, calendar: false });
  await opens('en');
  as('Eva');
  assert.deepEqual(await shown(), { search: true, list: true, calendar: true });
  // A home that is no demo.
  system.demo.value = null;
  client.useDoor(undefined);
  assert.deepEqual(await shown(), { search: true, list: true, calendar: true });
});
