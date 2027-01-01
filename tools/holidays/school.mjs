#!/usr/bin/env node
// Builds a country's school holidays from the OpenHolidays API into
// holidays/school/<CC>.toml (docs/contracts/holidays.md, "Refreshing the
// school holidays"): a file of school periods, under the API's licence,
// ODbL-1.0, and never mixed into the country's public holidays, which are
// under Apache-2.0.
//
//   node tools/holidays/school.mjs <CC> --from <YYYY> --to <YYYY> [--updated <YYYY-MM-DD>] [--api <address>]
//
// It asks the API for the country's school holidays of each year from one
// to the other, and for its subdivisions and groups (school types) for
// their names. Each period stands in the area of its groups, else of its
// subdivisions, else of the country: an ISO 3166-2 code as it is (DE-MV),
// a code below it or a group after a colon (DE-MV-BBS, its vocational
// schools, is DE-MV:bbs). The file says up to which day the API had
// periods (`ahead`): after it the layer says nothing is known. It refuses
// the countries of left-out.json.
//
// Where schools set their own holidays within their region's frame, the
// API's periods are recommendations: school-official.json names such an area
// under `estimated`, and its periods, but for the binding ones named there,
// are estimates until the school confirms them (`estimated = true`).
//
// Where the API's periods of a country end early, the ministry's own calendar
// goes on after them (school-official.json beside this file): read by hand,
// each period with its source, and the file's `ahead` is then its last day.
//
// A maintainer runs it, then node tools/holidays/compile.mjs. No home asks
// the API, so no home tells it its region.

import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { LEFT_OUT, repoRoot } from './holidays.mjs';

const API = 'https://openholidaysapi.org';
const SOURCE = 'https://www.openholidaysapi.org/en/';
const NOTICE = 'Contains data from the OpenHolidays API (https://www.openholidaysapi.org), made available under the Open Database License (ODbL) 1.0, https://opendatacommons.org/licenses/odbl/1-0/. This file is a database derived from it and is under the same licence; any rights in its contents are those of their makers.';

const { values: a, positionals } = parseArgs({ allowPositionals: true, options: { from: { type: 'string' }, to: { type: 'string' }, updated: { type: 'string' }, api: { type: 'string' } } });
const cc = (positionals[0] ?? '').toUpperCase();
if (!/^[A-Z]{2}$/.test(cc) || !/^\d{4}$/.test(a.from ?? '') || !/^\d{4}$/.test(a.to ?? '') || (a.updated && !/^\d{4}-\d{2}-\d{2}$/.test(a.updated))) {
  console.error('usage: node tools/holidays/school.mjs <CC> --from <YYYY> --to <YYYY> [--updated <YYYY-MM-DD>] [--api <address>]');
  process.exit(2);
}
if (LEFT_OUT.includes(cc)) {
  console.error(`${cc}: not in HomeSM's holidays (tools/holidays/left-out.json)`);
  process.exit(2);
}
const base = a.api ?? API;
const get = async (path) => {
  const r = await fetch(`${base}${path}`, { headers: { accept: 'application/json' } });
  if (!r.ok) throw new Error(`${path}: ${r.status}`);
  return r.json();
};

/** Our area for an OpenHolidays code: its ISO 3166-2 code where the API gives one, deeper codes after a colon. */
function areaOf(code) {
  const iso = known.get(code)?.iso;
  if (iso) return iso;
  const parts = code.split('-');
  if (parts.length <= 2) return code;
  return `${parts[0]}-${parts[1]}:${parts.slice(2).join('-').toLowerCase()}`;
}
const names = (list) => Object.fromEntries((list ?? []).filter((n) => n.text?.trim()).map((n) => [n.language.toLowerCase(), n.text.trim()]));

const periods = [];
for (let y = Number(a.from); y <= Number(a.to); y++) {
  periods.push(...(await get(`/SchoolHolidays?countryIsoCode=${cc}&validFrom=${y}-01-01&validTo=${y}-12-31`)));
}
const seen = new Set();
const unique = periods.filter((p) => !seen.has(p.id) && seen.add(p.id));
const subdivisions = await get(`/Subdivisions?countryIsoCode=${cc}`);
const groups = await get(`/Groups?countryIsoCode=${cc}`).catch(() => []);
const known = new Map();
const walk = (list, group) => {
  for (const s of list ?? []) {
    known.set(s.code, { name: names(s.name), group, iso: s.isoCode && /^[A-Z]{2}-[A-Z0-9]{1,3}$/.test(s.isoCode) ? s.isoCode : undefined });
    walk(s.children, group);
  }
};
walk(subdivisions, false);
walk(groups, true);

const byHand = JSON.parse(readFileSync(new URL('school-official.json', import.meta.url), 'utf8'));
const official = byHand.countries[cc];

const q = JSON.stringify;
const used = new Map();
const out = [];
for (const p of unique.sort((x, y) => (x.startDate < y.startDate ? -1 : x.startDate > y.startDate ? 1 : 0))) {
  const codes = p.groups?.length ? p.groups.map((g) => g.code) : p.subdivisions?.length ? p.subdivisions.map((s) => s.code) : [cc];
  const areas = [...new Set(codes.map(areaOf))].slice(0, 200);
  for (const code of codes) used.set(areaOf(code), code);
  const nm = names(p.name);
  if (!nm.en) nm.en = Object.values(nm)[0] ?? 'School holidays';
  const binding = areas.length === 1 ? byHand.estimated[cc]?.[areas[0]]?.but : undefined;
  const estimate = binding !== undefined && !binding.some((n) => Object.values(nm).includes(n));
  out.push(`[[period]]\nfrom = ${p.startDate}\nuntil = ${p.endDate}\nareas = [${areas.map(q).join(', ')}]\nkind = "school"\nname = { ${Object.entries(nm).map(([k, v]) => `${k} = ${q(v)}`).join(', ')} }\n${estimate ? 'estimated = true\n' : ''}`);
}
const lastDay = unique.map((p) => p.endDate).sort().at(-1);
const added = (official?.periods ?? []).filter((p) => !lastDay || p.from > lastDay);
for (const p of added) {
  const areas = p.areas ?? [cc];
  for (const id of areas) {
    // The API's own code of the area, which its name is under.
    const code = id === cc ? cc : [...known.keys()].find((k) => areaOf(k) === id);
    if (!code) throw new Error(`school-official.json: ${id} is no area of ${cc} in the API`);
    used.set(id, code);
  }
  out.push(`[[period]]\nfrom = ${p.from}\nuntil = ${p.until}\nareas = [${areas.map(q).join(', ')}]\nkind = "school"\nname = { ${Object.entries(p.name).map(([k, v]) => `${k} = ${q(v)}`).join(', ')} }\nsource = ${q(p.source ?? official.source)}\n`);
}
// Every area a period names, and the ISO 3166-2 area above each.
const areas = new Map();
for (const [id, code] of used) {
  if (id === cc) continue;
  const parent = id.includes(':') ? id.slice(0, id.indexOf(':')) : null;
  if (parent && !areas.has(parent)) areas.set(parent, { name: known.get(parent)?.name ?? {}, group: false });
  areas.set(id, known.get(code) ?? { name: {}, group: false });
}
const languages = [...new Set([...unique.flatMap((p) => (p.name ?? []).map((n) => n.language.toLowerCase())), ...added.flatMap((p) => Object.keys(p.name))])];
const ahead = [lastDay, ...added.map((p) => p.until)].filter(Boolean).sort().at(-1);
const updated = a.updated ?? new Date().toISOString().slice(0, 10);
/** A text as comment lines of at most 79 characters. */
const wrap = (text) => text.split(' ').reduce((lines, w) => (w && lines.length && `${lines.at(-1)} ${w}`.length <= 79 ? [...lines.slice(0, -1), `${lines.at(-1)} ${w}`] : w ? [...lines, `# ${w}`] : lines), []).map((l) => `${l}\n`).join('');
const head = `# The school holidays of ${cc}, for HomeSM (docs/contracts/holidays.md), built by
# tools/holidays/school.mjs from the OpenHolidays API, ${a.from} to ${a.to}. ODbL-1.0:
# a database derived from OpenHolidays, kept apart from the country's public
# holidays. Do not edit by hand: build it again.
${wrap(added.length ? `After OpenHolidays' last day (${lastDay ?? 'none'}): ${official.read}` : '')}
format = 1
kind = "school_holidays"
licence = "ODbL-1.0"
country = "${cc}"
updated = ${updated}
languages = [${(languages.length ? languages : ['en']).map(q).join(', ')}]
source = "${SOURCE}"
notices = [${q(NOTICE)}]
${ahead ? `ahead = ${ahead}\n` : ''}`;
const areaText = [...areas]
  .sort(([x], [y]) => (x < y ? -1 : 1))
  .map(([id, v]) => {
    const nm = Object.keys(v.name).length ? v.name : { en: id };
    if (!nm.en) nm.en = Object.values(nm)[0];
    return `[[area]]\nid = ${q(id)}\nname = { ${Object.entries(nm).map(([k, x]) => `${k} = ${q(x)}`).join(', ')} }\n${v.group ? 'group = true\n' : ''}`;
  });
writeFileSync(join(repoRoot, 'holidays', 'school', `${cc}.toml`), [head, ...areaText, ...out].join('\n'));
console.log(`${cc}: ${unique.length} periods in ${areas.size} areas, up to ${ahead ?? 'nothing'}`);
