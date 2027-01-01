// Writes src/map/zones.ts: where each time zone is, so the map of the home's
// place opens on the zone's own area (docs/maps.md, "In the browser").
//
// From the IANA time zone database as the build machine has it
// (/usr/share/zoneinfo/zone.tab and the links in tzdata.zi), for every zone
// zone.tab names and every name this Node's Intl offers (browsers offer
// CLDR's names, some of them the database's old ones, which the links map;
// one linked to a zone in another country, as America/Coral_Harbour is to
// Panama's, has its name of today in tools/tzdata/renamed.json).
// Run in the build container: node scripts/zone-places.mjs
import { readFileSync, writeFileSync } from 'node:fs';

const DIR = process.env.ZONEINFO ?? '/usr/share/zoneinfo';
const tab = readFileSync(`${DIR}/zone.tab`, 'utf8');
const zi = readFileSync(`${DIR}/tzdata.zi`, 'utf8');
const renamed = JSON.parse(readFileSync(new URL('../../tools/tzdata/renamed.json', import.meta.url), 'utf8'));
const version = /^# version (\S+)/m.exec(zi)?.[1] ?? 'unknown';

/** ±DDMM[SS] or ±DDDMM[SS] as degrees. */
function degrees(s, w) {
  const sign = s[0] === '-' ? -1 : 1;
  const d = Number(s.slice(1, 1 + w));
  const m = Number(s.slice(1 + w, 3 + w));
  const sec = s.length > 3 + w ? Number(s.slice(3 + w, 5 + w)) : 0;
  return sign * (d + m / 60 + sec / 3600);
}

/** Countries larger than about 1.2 million km²: their zones open one zoom out. */
const LARGE = new Set('RU CA US CN BR AU IN AR KZ DZ CD SA MX ID SD LY IR MN PE TD NE AO ML ZA CO ET BO MR EG GL'.split(' '));

const places = new Map();
for (const line of tab.split('\n')) {
  if (!line || line.startsWith('#')) continue;
  const [cc, coords, name] = line.split('\t');
  const m = /^([+-]\d+)([+-]\d+)$/.exec(coords);
  if (!m) continue;
  const lat = degrees(m[1], 2);
  const lon = degrees(m[2], 3);
  const zoom = cc === 'AQ' ? 3 : LARGE.has(cc) ? 5 : 6;
  places.set(name, [Math.round(lat * 10) / 10, Math.round(lon * 10) / 10, zoom]);
}

// Links: `L target link`, followed until a zone with a place.
const links = new Map();
for (const line of zi.split('\n')) {
  const m = /^L (\S+) (\S+)$/.exec(line);
  if (m) links.set(m[2], m[1]);
}
const placeOf = (name) => {
  for (let n = renamed[name] ?? name, i = 0; n && i < 5; n = links.get(n), i++) if (places.has(n)) return places.get(n);
  return undefined;
};

const names = new Set([...places.keys(), ...Intl.supportedValuesOf('timeZone')]);
const out = [];
const missing = [];
for (const name of [...names].sort()) {
  const p = placeOf(name);
  if (p) out.push(`  '${name}': [${p.join(', ')}],`);
  else missing.push(name);
}

writeFileSync(
  new URL('../src/map/zones.ts', import.meta.url),
  `// Where each time zone is: its main place's latitude and longitude, to a
// tenth of a degree, and the zoom its area shows at (5 for a large country's
// zones, 3 in Antarctica, else 6). Written by scripts/zone-places.mjs from the
// IANA time zone database ${version} (zone.tab and its links); do not edit.

export const ZONE_PLACES: Record<string, [number, number, number]> = {
${out.join('\n')}
};
`,
);
console.log(`${out.length} zones written (tz ${version}); without a place: ${missing.join(', ') || 'none'}`);
