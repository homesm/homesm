// Writes ui/src/home/cards/cities/<lang>.json: the names a time zone is found
// by in the UI's languages (home/cards/zones.ts, findZones), loaded only when
// a zone is searched for. For each zone, its names joined by `|`: first its
// city as the language names it, where that is not the zone's own (Wien for
// Europe/Vienna; empty otherwise), then big cities in the zone that are no
// zone of their own (München for Europe/Berlin, Edinburgh for Europe/London).
//
// - The cities of zones are CLDR's exemplar cities (Unicode CLDR, under the
//   Unicode License v3, whose notice NOTICE holds): cldr-json's
//   cldr-json/cldr-dates-full/main/<lang>/timeZoneNames.json
//   (github.com/unicode-org/cldr-json; the files here were last made from
//   versions 42 to 49), read from the folder given as the argument, which
//   holds main/<lang>/timeZoneNames.json for every language of the UI
//   (text/locales/). English names the zones themselves and takes none.
// - The big cities are HomeSM's own list (more.mjs), each name as the
//   language writes it.
//
// Run from the repository's root: node tools/cities/gen.mjs <folder>.
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { CITIES, NAMES } from './more.mjs';

const [cldr] = process.argv.slice(2);
if (!cldr) throw new Error('usage: node tools/cities/gen.mjs <folder with main/<lang>/timeZoneNames.json>');
const OUT = 'ui/src/home/cards/cities';
const LANGS = ['en', ...readdirSync('ui/src/text/locales').filter((f) => f.endsWith('.json')).map((f) => f.slice(0, -5))];

const ENGLISH = Object.values(CITIES).flatMap((c) => c.split('|'));

/** The big cities as a language names them, by their English names. */
function bigCities(lang) {
  const said = (NAMES[lang] ?? '').split('|');
  if (lang !== 'en' && !NAMES[lang]) throw new Error(`${lang}: more.mjs has no names for it`);
  if (lang === 'en' || said[0].includes('=')) return new Map(lang === 'en' ? [] : said.map((n) => n.split('=')));
  if (said.length !== ENGLISH.length) throw new Error(`${lang}: ${said.length} names of ${ENGLISH.length}`);
  return new Map(ENGLISH.map((c, i) => [c, said[i]]));
}

/** CLDR's exemplar cities of a language, by zone id. */
function exemplars(lang) {
  const doc = JSON.parse(readFileSync(join(cldr, 'main', lang, 'timeZoneNames.json'), 'utf8'));
  const out = {};
  const walk = (o, path) => {
    for (const [k, v] of Object.entries(o)) {
      if (v && typeof v === 'object' && 'exemplarCity' in v) out[path + k] = v.exemplarCity;
      else if (v && typeof v === 'object') walk(v, `${path}${k}/`);
    }
  };
  walk(doc.main[lang].dates.timeZoneNames.zone, '');
  return out;
}

/** A zone's own city, as the UI names it (zones.ts, cityOf). */
const own = (zone) => zone.split('/').pop().replace(/_/g, ' ');

mkdirSync(OUT, { recursive: true });
for (const lang of LANGS) {
  const names = bigCities(lang);
  const first = lang === 'en' ? {} : exemplars(lang);
  const zones = new Set([...Object.keys(first).filter((z) => !z.startsWith('Etc/')), ...Object.keys(CITIES)]);
  const table = {};
  for (const z of [...zones].sort()) {
    const city = first[z] && first[z] !== own(z) ? first[z] : '';
    const more = (CITIES[z]?.split('|') ?? []).map((c) => names.get(c) ?? c);
    if (city || more.length) table[z] = [city, ...more].join('|');
  }
  writeFileSync(join(OUT, `${lang}.json`), `${JSON.stringify(table)}\n`);
  console.log(`${lang}: ${Object.keys(table).length} zones`);
}
