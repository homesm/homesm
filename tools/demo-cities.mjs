// The cities a demo's visitor can choose (demo/cities.tsv), from GeoNames' list of places of 15,000 people or more
// (https://download.geonames.org/export/dump/cities15000.zip, CC BY 4.0: the entry page credits it).
//   node tools/demo-cities.mjs <cities15000.txt> <demo/cities.tsv>
// One line a place, the largest first: name, country (ISO 3166-1), latitude, longitude, time zone, other names.
// Parts of a city and places that are no more are left out; other names only in the scripts the app is
// written in, and for the smaller places only where they are written like the name but for its accents.
import { readFileSync, writeFileSync } from 'node:fs';

const [, , from, to] = process.argv;
const NOT = new Set(['PPLX', 'PPLQ', 'PPLH', 'PPLW', 'PPLL', 'STLMT']);
/** Countries whose places are not in the list. */
const NOT_LISTED = new Set(['BY', 'CU', 'IR', 'KP', 'RU', 'SY']);
const LARGE = 100_000;
const OURS = /^[\p{Script=Latin}\p{Script=Cyrillic}\p{Script=Greek}\p{Script=Thai}\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}\p{M}\s.'’ー-]+$/u;
/** As the search compares: small letters without their accents, one blank between words. */
export const plain = (s) => s.normalize('NFD').replace(/\p{M}/gu, (m) => (/[\u3099\u309a\u0e00-\u0e7f]/u.test(m) ? m : '')).toLowerCase().replace(/[.'’ʻʼ]/g, '').replace(/[\s-]+/g, ' ').trim();

const accents = (s) => /\p{M}/u.test(s.normalize('NFD'));

const lines = [];
const rows = readFileSync(from, 'utf8').split('\n').filter(Boolean).map((l) => l.split('\t')).filter((r) => !NOT.has(r[7]) && r[8] && !NOT_LISTED.has(r[8]) && r[17]);
rows.sort((a, b) => b[14] - a[14] || (a[1] < b[1] ? -1 : 1));
for (const r of rows) {
  const [, name, ascii, others, lat, lon, , , country] = r;
  const kept = new Map([[plain(name), [name]]]);
  for (const o of [ascii, ...others.split(',')]) {
    const p = plain(o);
    if (!p || !OURS.test(o) || /^[A-Z]{3}$/.test(o) || o.length > 40) continue;
    if (+r[14] < LARGE && o !== ascii && !/[^\p{Script=Latin}\p{M}\s.'’-]/u.test(o)) continue;
    const same = kept.get(p);
    // Written with its accents in more than one way ("Munchen", "München"): the ways that have them.
    if (!same) kept.set(p, [o]);
    else if (o !== name && accents(o) && !same.includes(o)) kept.set(p, [...same.filter((x) => x === name || accents(x)), o]);
  }
  const also = [...kept.values()].flat().filter((o) => o !== name);
  lines.push([name, country, (+lat).toFixed(2), (+lon).toFixed(2), r[17], also.join('|')].join('\t'));
}
writeFileSync(to, lines.join('\n') + '\n');
console.log(`${lines.length} places in ${new Set(rows.map((r) => r[8])).size} countries`);
