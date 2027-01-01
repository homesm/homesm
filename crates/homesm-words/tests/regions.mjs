// Prints the table of `src/regions.rs`: how each country writes its numbers and its clock, as the
// browser's own data (CLDR) has it for the locale the app shows it by (`regionLocale` in
// `ui/src/text/format.ts`): the reader's language in that country where CLDR has the pair, else the
// country's own language. A language whose readers write it another way than most stands by itself
// (`fr-CH`). Run it with `node tests/regions.mjs` and put what it prints into the table; browsers
// carry other versions of the data, so nothing compares them.
import { readFileSync } from 'node:fs';

const { languages } = JSON.parse(readFileSync(new URL('tags.json', import.meta.url), 'utf8'));
// Codes that are no country: unions, exceptions of ISO 3166 and what is unknown.
const NONE = 'AC CP CQ DG EA EU EZ IC QO TA UN XA XB ZZ'.split(' ');
const names = new Intl.DisplayNames('en', { type: 'region', fallback: 'none' });
const letters = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ';
const countries = [...letters]
  .flatMap((a) => [...letters].map((b) => a + b))
  .filter((c) => names.of(c) && !NONE.includes(c) && new Intl.Locale(`und-${c}`).region === c);

function locale(language, country) {
  const tag = `${language}-${country}`;
  const had = new Intl.Locale(new Intl.DateTimeFormat(tag).resolvedOptions().locale);
  const own = had.region === country && had.language === new Intl.Locale(language).language;
  return new Intl.Locale(own ? tag : `${new Intl.Locale(`und-${country}`).maximize().language}-${country}`, { calendar: 'gregory', numberingSystem: 'latn' });
}

function way(language, country) {
  const l = locale(language, country);
  const sign = (type) => new Intl.NumberFormat(l).formatToParts(12345.6).find((p) => p.type === type)?.value;
  const from = new Intl.NumberFormat(l).formatToParts(1234).some((p) => p.type === 'group') ? 4 : 5;
  const twelve = new Intl.DateTimeFormat(l, { timeStyle: 'short' }).resolvedOptions().hour12;
  return JSON.stringify([sign('decimal'), sign('group'), from, twelve]);
}

const ways = new Map();
const add = (w, who) => ways.set(w, [...(ways.get(w) ?? []), who]);
const monthFirst = [];
for (const c of countries) {
  const by = new Map();
  for (const l of languages) by.set(way(l, c), [...(by.get(way(l, c)) ?? []), l]);
  const [most, ...others] = [...by].sort((a, b) => b[1].length - a[1].length);
  add(most[0], c);
  for (const [w, ls] of others) for (const l of ls) add(w, `${l}-${c}`);
  const said = new Intl.DateTimeFormat(locale('en', c), { day: 'numeric', month: 'long' }).formatToParts(Date.UTC(2026, 11, 30)).map((p) => p.type);
  if (locale('en', c).language === 'en' && said.indexOf('month') < said.indexOf('day')) monthFirst.push(c);
}

const char = (s) => [...s].map((x) => (x.charCodeAt(0) > 126 ? `\\u{${x.charCodeAt(0).toString(16)}}` : x)).join('');
const words = (list, indent) => {
  const lines = [''];
  for (const w of list) {
    if (lines.at(-1).length + w.length > 88) lines.push('');
    lines[lines.length - 1] += (lines.at(-1) ? ' ' : '') + w;
  }
  return lines.join(` \\\n${indent}`);
};
for (const [w, who] of [...ways].sort((a, b) => b[1].length - a[1].length)) {
  const [decimal, group, from, twelve] = JSON.parse(w);
  console.log(`    Way {
        decimal: "${char(decimal)}",
        group: "${char(group)}",
        group_from: ${from},
        twelve: ${twelve},
        of: "${words(who, '             ')}",
    },`);
}
console.log(`MONTH_FIRST: "${words(monthFirst, '    ')}"`);
