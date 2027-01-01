// The app's languages (docs/development/ui.md, "Saying things"): the app, the
// core and the demo's entry page have the same ones; a tag means the same
// language in the browser as in the core (crates/homesm-words/tests/tags.json,
// which the core's own test reads too); each language's own plurals, script
// and years.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { after, test } from 'node:test';
import { done, load, servedTexts } from './harness.mjs';

const { knownLanguage, languages, lang, preferredLanguage, setLanguage, t } = await load('/src/text/t.ts');
const format = await load('/src/text/format.ts');
const at = (p) => new URL(`../../crates/homesm-words/${p}`, import.meta.url);
const spec = JSON.parse(readFileSync(at('tests/tags.json'), 'utf8'));

after(done);

/** A browser that asks for these languages, the first one its own. */
const browser = (...tags) => Object.assign(globalThis.navigator, { language: tags[0], languages: tags });

test('the app and the core speak the same languages', () => {
  const core = readdirSync(at('words')).map((f) => f.replace('.json', ''));
  assert.deepEqual([...languages].sort(), core.sort());
  assert.equal(languages[0], 'en');
  for (const l of languages) assert.ok(spec.languages.includes(l), `${l} is not among the tags of tests/tags.json`);
});

test('a mood saved in one language is a mood in every other', async () => {
  const { MOOD_LABELS } = await load('/src/home/moods.tsx');
  for (const l of languages) {
    servedTexts(l);
    await setLanguage(l);
    assert.ok(MOOD_LABELS.includes(t('mood.label').toLowerCase()), `${l}: ${t('mood.label')}`);
  }
  servedTexts('en');
  await setLanguage('en');
});

test('a tag means the same language here as in the core', () => {
  for (const l of spec.languages) assert.equal(knownLanguage(l, spec.languages), l);
  for (const [tag, is] of Object.entries(spec.tags)) assert.equal(knownLanguage(tag, spec.languages) ?? null, is, tag);
});

test('the browser’s first language that we have is shown', () => {
  browser('tr', 'de-AT', 'sl');
  assert.equal(preferredLanguage(), 'de');
  browser('he', 'iw');
  assert.equal(preferredLanguage(), 'en');
  browser('en');
});

test('the languages to choose from stand by their own names, English first', () => {
  const all = format.languageChoices();
  assert.deepEqual(all[0], { value: 'en', label: 'English' });
  assert.deepEqual(all.map((l) => l.value).sort(), [...languages].sort());
  const names = all.slice(1).map((l) => l.label);
  assert.deepEqual(names, [...names].sort(new Intl.Collator('en').compare));
  assert.equal(format.nativeLanguageName('sr-Latn'), 'Srpski (latinica)');
  assert.equal(format.nativeLanguageName('zh-Hans'), '简体中文');
});

test('Serbian is never Cyrillic, a Thai browser counts our years, Portuguese is Brazil’s or that of the browser’s country', () => {
  const day = '2026-12-30T10:00:00Z';
  browser('sr-RS');
  assert.equal(format.formatLocale(), 'sr-Latn-RS');
  assert.match(format.date(day, 'long'), /^30\. decembar 2026/);
  browser('th-TH');
  assert.match(format.date(day), /2026/);
  lang.value = 'th';
  assert.match(format.clockDate(day, 'long', true), /2026/);
  browser('en-GB');
  assert.match(format.clockDate(day, 'long', true), /2026/);
  lang.value = 'pt';
  browser('pt');
  assert.equal(format.textLocale(), 'pt-BR');
  browser('pt-PT');
  assert.equal(format.textLocale(), 'pt-PT');
  browser('en-GB');
  lang.value = 'sr-Latn';
  assert.equal(format.textLocale(), 'sr-Latn-GB');
  assert.doesNotMatch(format.clockDate(day), /\p{Script=Cyrillic}/u);
  lang.value = 'en';
  browser('en');
  assert.equal(format.formatLocale(), 'en');
});

test('a text that says "one" in a word says it of 1 alone, whatever else its language counts so', async () => {
  for (const [l, n] of [['pt', 0], ['fr', 0], ['hr', 21], ['uk', 21], ['sl', 101]]) {
    servedTexts(l);
    await setLanguage(l);
    assert.equal(lang.value, l);
    assert.match(t('new.title', { count: n }), new RegExp(`${n}`), l);
    assert.doesNotMatch(t('new.title', { count: 1 }), new RegExp(`${n}`), l);
  }
  servedTexts('en');
  await setLanguage('en');
});

test('numbers and the clock are the browser’s region’s, or the language’s own where the browser says nothing of it', () => {
  const at = '2026-12-30T21:00:00Z';
  const seen = (l, ...tags) => {
    lang.value = l;
    browser(...tags);
    return [format.region(), format.num(1234.5, 1), format.time(at)].map((x) => x.replace(/\s/g, ' '));
  };
  format.formatPrefs.value = { ...format.formatPrefs.value, timeZone: 'UTC' };
  // American English, as many computers say it unasked, and no region at all.
  assert.deepEqual(seen('de', 'en-US'), ['DE', '1.234,5', '21:00']);
  assert.deepEqual(seen('de', 'fr'), ['DE', '1.234,5', '21:00']);
  assert.deepEqual(seen('sr-Latn', 'en-US').slice(0, 2), ['RS', '1.234,5']);
  // A region the browser does say stays, whatever the language.
  assert.deepEqual(seen('de', 'de-CH')[0], 'CH');
  assert.deepEqual(seen('de', 'en-GB'), ['GB', '1,234.5', '21:00']);
  assert.deepEqual(seen('uk', 'es-US')[0], 'US');
  // English says nothing by itself.
  assert.deepEqual(seen('en', 'en-US'), ['US', '1,234.5', '9:00 PM']);
  assert.deepEqual(seen('en', 'de-DE'), ['DE', '1.234,5', '21:00']);
  assert.equal(format.textLocale(), 'en-DE');
  const own = { bg: 'BG', cs: 'CZ', da: 'DK', de: 'DE', el: 'GR', es: 'ES', et: 'EE', fi: 'FI', fr: 'FR', hr: 'HR', hu: 'HU', it: 'IT', ja: 'JP', ko: 'KR', lt: 'LT', lv: 'LV', nb: 'NO', nl: 'NL', pl: 'PL', pt: 'BR', ro: 'RO', sk: 'SK', sl: 'SI', 'sr-Latn': 'RS', sv: 'SE', th: 'TH', uk: 'UA', 'zh-Hans': 'CN' };
  for (const l of languages) if (l !== 'en') assert.equal(seen(l, 'en-US')[0], own[l], l);
  lang.value = 'en';
  browser('en');
});

test('a default calendar set has its name in the language shown, whoever’s it was made in', async () => {
  const { setLabel } = await load('/src/calendar/store.ts');
  for (const l of languages) {
    servedTexts(l);
    await setLanguage(l);
    for (const from of languages.filter((x) => x !== 'en')) {
      const own = JSON.parse(readFileSync(new URL(`../src/text/locales/${from}.json`, import.meta.url), 'utf8'));
      assert.equal(setLabel({ id: 'family', name: own['cal.set_family'] }), t('cal.set_family'));
      assert.equal(setLabel({ id: 'me', name: own['cal.set_me'] }), t('cal.set_me'));
    }
    assert.equal(setLabel({ id: 'family', name: 'Sundays' }), 'Sundays');
  }
  servedTexts('en');
  await setLanguage('en');
});

test('yes and no are read in every language, and no word is both', async () => {
  const { dataOf } = await load('/src/editor/try-with.tsx');
  for (const l of languages) {
    servedTexts(l);
    await setLanguage(l);
    for (const k of ['common.yes', 'common.on', 'state.contact.open.true']) assert.equal(dataOf(t(k)), true, `${l}: ${t(k)}`);
    for (const k of ['common.no', 'common.off', 'state.contact.open.false']) assert.equal(dataOf(t(k)), false, `${l}: ${t(k)}`);
  }
  assert.equal(dataOf('12,5'), 12.5);
  assert.equal(dataOf('hello'), 'hello');
  servedTexts('en');
  await setLanguage('en');
});
