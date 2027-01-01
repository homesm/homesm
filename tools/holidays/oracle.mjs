#!/usr/bin/env node
// The comparison with python-holidays: HomeSM's side of it, run by
// tools/holidays/oracle.sh around the Python side (oracle.py).
//
//   node tools/holidays/oracle.mjs ask <file>               which areas to ask python-holidays
//   node tools/holidays/oracle.mjs compare <theirs> [--out <report>]
//
// `ask` writes each area of every country's file with python-holidays'
// country and subdivision for it, or none; a group of people is asked as
// python-holidays' category of that name (AT:protestant), and one it has no
// category for (US-FL:state-offices) is not. `compare` computes our days off
// of every area for 2000 to 2040 with our engine (engine.mjs) and compares
// them, date by date, with python-holidays' days of the category PUBLIC (full
// days) and HALF_DAY (half days). Every difference must be named by a line of
// tools/holidays/allow.json, with its reason and its source; one that is not
// fails the comparison. A line that names no difference any more fails it
// too, so the list stays true.
//
// The days compared are those that count as days off by the area's
// defaults, but for the United States, whose states' own days are days of
// the state's government here and PUBLIC there: government counts too.

import { readFileSync, writeFileSync } from 'node:fs';
import { readAll } from './holidays.mjs';
import { compute, counts, defaultKinds, chainOf, isoOf, civilFromDays } from './engine.mjs';

const FIRST = 2000;
const LAST = 2040;

/** python-holidays' subdivision for an area of ours; null for the country; undefined for none. */
const SPECIAL = {
  'FR-67': '6AE', 'FR-68': '6AE', 'CH-ZH:261': 'Stadt Zurich', 'DE-BY:09761': 'Augsburg',
  'AU-QLD:brisbane': 'Brisbane', 'BR-SP:sao-paulo': 'São Paulo Capital', 'ES-CT:barcelona': 'Barcelona',
  'IT-BT:andria': 'Andria', 'IT-BT:barletta': 'Barletta', 'IT-BT:trani': 'Trani', 'IT-FC:cesena': 'Cesena',
  'IT-FC:forli': 'Forli', 'IT-PU:pesaro': 'Pesaro', 'IT-PU:urbino': 'Urbino', 'NZ-CAN:south-canterbury': 'South Canterbury',
};
function subdivOf(area, country) {
  if (area === country) return null;
  if (SPECIAL[area] !== undefined) return SPECIAL[area];
  if (area.includes(':')) return undefined;
  return area.slice(country.length + 1);
}

/** Every country's public holidays, compiled. */
function documents() {
  const { all, problems } = readAll('holidays');
  if (problems.length) throw new Error(problems.join('\n'));
  return all.map((c) => c.doc);
}

/** Our full and half days off of an area over the years compared. */
function ours(doc, area) {
  const chain = chainOf(doc, area);
  let kinds = defaultKinds(doc, chain);
  if (doc.country === 'US') kinds = [...new Set([...kinds, 'government'])];
  const full = new Map();
  const half = new Map();
  for (let y = FIRST - 1; y <= LAST + 1; y++) {
    for (const d of compute(doc, area, y, { kinds })) {
      if (d.work || !d.off || !counts(d.kind, kinds)) continue;
      const year = civilFromDays(d.date)[0];
      if (year < FIRST || year > LAST) continue;
      const m = d.part ? half : full;
      const k = isoOf(d.date);
      m.set(k, [...(m.get(k) ?? []), d.id.replace(/\.observed$/, '')]);
    }
  }
  return { full, half };
}

/** Whether an allow-list line names a difference. */
function names(line, diff) {
  if (line.side !== diff.side || line.part !== undefined && line.part !== diff.part) return false;
  if (!line.areas.some((a) => a === diff.area || (a.endsWith('*') && diff.area.startsWith(a.slice(0, -1))))) return false;
  const year = Number(diff.date.slice(0, 4));
  if (line.ids && !line.ids.includes(diff.id)) return false;
  if (line.names && !line.names.some((n) => diff.name?.replace(/ \(observed\)$/, '').includes(n))) return false;
  if (line.dates) return line.dates.includes(diff.date);
  if (line.years && (year < line.years[0] || year > line.years[1])) return false;
  if (line.monthdays) return line.monthdays.includes(diff.date.slice(5));
  return true;
}

function compare(theirs, allow) {
  const differences = [];
  let areas = 0;
  for (const doc of documents()) {
    for (const a of doc.areas) {
      const t = theirs.areas[a.id];
      if (!t) continue;
      areas += 1;
      const o = ours(doc, a.id);
      for (const part of ['full', 'half']) {
        if (part === 'half' && t.half === undefined && o.half.size === 0) continue;
        const mine = o[part];
        const other = t[part] ?? {};
        for (const [d, ids] of mine) if (!Object.hasOwn(other, d)) differences.push({ area: a.id, part, side: 'ours', date: d, id: ids[0] });
        for (const [d, name] of Object.entries(other)) if (!mine.has(d)) differences.push({ area: a.id, part, side: 'theirs', date: d, name });
      }
    }
  }
  const used = new Set();
  const unlisted = [];
  for (const d of differences) {
    const i = allow.allow.findIndex((line) => names(line, d));
    if (i < 0) unlisted.push(d);
    else used.add(i);
  }
  const stale = allow.allow.filter((_, i) => !used.has(i));
  return { areas, differences, unlisted, stale };
}

const [command, file, ...rest] = process.argv.slice(2);
if (command === 'ask') {
  const asked = [];
  for (const doc of documents()) {
    for (const a of doc.areas) {
      const [place, people] = a.group ? a.id.split(':') : [a.id];
      const subdiv = subdivOf(place, doc.country);
      if (subdiv === undefined) continue;
      asked.push({ area: a.id, country: doc.country, subdiv, ...(people ? { people: people.replaceAll('-', '_') } : {}) });
    }
  }
  writeFileSync(file, JSON.stringify(asked));
  console.log(`python-holidays is asked for ${asked.length} areas`);
} else if (command === 'compare') {
  const theirs = JSON.parse(readFileSync(file, 'utf8'));
  const allow = JSON.parse(readFileSync(new URL('allow.json', import.meta.url), 'utf8'));
  const r = compare(theirs, allow);
  const byArea = {};
  for (const d of r.differences) byArea[d.area] = (byArea[d.area] ?? 0) + 1;
  const report = { python_holidays: theirs.version, years: [FIRST, LAST], areas: r.areas, differences: r.differences.length, allowed: r.differences.length - r.unlisted.length, unlisted: r.unlisted, stale: r.stale, by_area: byArea };
  const out = rest[0] === '--out' ? rest[1] : undefined;
  if (out) writeFileSync(out, `${JSON.stringify(report, null, 1)}\n`);
  console.log(`python-holidays ${theirs.version}, ${FIRST} to ${LAST}: ${r.areas} areas, ${r.differences.length} differences, ${r.differences.length - r.unlisted.length} of them in the allow-list, ${r.unlisted.length} not; ${r.stale.length} allow-list line(s) that name no difference`);
  for (const d of r.unlisted.slice(0, 200)) console.log(`  not listed: ${d.area} ${d.part} ${d.side} ${d.date}`);
  for (const s of r.stale) console.log(`  names no difference: ${JSON.stringify(s)}`);
  process.exit(r.unlisted.length || r.stale.length ? 1 : 0);
} else {
  console.error('usage: node tools/holidays/oracle.mjs ask <file> | compare <theirs> [--out <report>]');
  process.exit(2);
}
