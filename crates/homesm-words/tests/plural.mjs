// Prints tests/plural.json: the plural form of 0 to 200 and of some larger numbers in each of
// HomeSM's languages, as the browser's own rules have them. Run it with `node tests/plural.mjs
// > tests/plural.json` when a language is added.
import { readFileSync } from 'node:fs';

const { languages } = JSON.parse(readFileSync(new URL('tags.json', import.meta.url), 'utf8'));
const numbers = [...Array(201).keys(), 1000, 1001, 1002, 1011, 1021, 999999, 1000000, 1000001, 2000000, 12000000];
const letter = { zero: 'z', one: '1', two: '2', few: 'f', many: 'm', other: 'o' };
const forms = {};
for (const l of languages) {
  const rules = new Intl.PluralRules(l);
  forms[l] = numbers.map((n) => letter[rules.select(n)]).join('');
}
console.log(JSON.stringify({ numbers: numbers.slice(201), forms }, null, 2));
