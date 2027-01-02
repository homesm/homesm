// A country's holidays, holidays/<CC>.toml, and its school holidays,
// holidays/school/<CC>.toml: read, checked and compiled into the JSON the
// crate homesm-holidays builds in (docs/contracts/holidays.md). The check
// holds a file to the format, parses every rule, resolves every reference,
// and computes every test vector with the engine (engine.mjs).
//
// A file is read as data: nothing of it is run.

import { createHash } from 'node:crypto';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chainOf, civilFromDays, compute, dayOf, isoOf } from './engine.mjs';

// The packages of the repository's tools are installed in tools/contracts.
const require = createRequire(new URL('../contracts/package.json', import.meta.url));
const { parse: parseToml } = require('smol-toml');
const Ajv2020 = require('ajv/dist/2020.js').default;

export const repoRoot = fileURLToPath(new URL('../..', import.meta.url));
/** The countries HomeSM has no holidays of. */
export const LEFT_OUT = JSON.parse(readFileSync(new URL('left-out.json', import.meta.url), 'utf8'));

export const KINDS = ['public', 'bank', 'government', 'school', 'optional', 'observance', 'local'];
export const POLICIES = ['none', 'next_workday', 'sat_fri_sun_mon', 'sun_mon'];
const WEEKDAYS = ['sun', 'mon', 'tue', 'wed', 'thu', 'fri', 'sat'];
const MONTHS = ['jan', 'feb', 'mar', 'apr', 'may', 'jun', 'jul', 'aug', 'sep', 'oct', 'nov', 'dec'];
const ORDINALS = { '1st': 1, '2nd': 2, '3rd': 3, '4th': 4, '5th': 5, last: -1 };
const LIMITS = { areas: 2000, days: 5000, dayAreas: 200, moves: 8, dates: 300, transfers: 1000, suspended: 20, periods: 5000, sources: 2000 };

const ID = /^[a-z][a-z0-9_]{0,47}$/;
const AREA = /^[A-Z]{2}(-[A-Z0-9]{1,3})?(:[a-z0-9][a-z0-9-]{0,39})?$/;
const LANGUAGE = /^[a-z]{2,3}$/;
const TIME = /^([01][0-9]|2[0-3]):[0-5][0-9]$/;
const MONTH_DAY = /^(\d{2})-(\d{2})$/;
const N = '([+-]\\d{1,3})';

const isObject = (x) => x !== null && typeof x === 'object' && !Array.isArray(x) && !(x instanceof Date);
const isTomlDate = (x) => x instanceof Date && typeof x.isDate === 'function' && x.isDate();

function monthDay(text) {
  const m = MONTH_DAY.exec(text);
  if (!m) return null;
  const [mo, d] = [Number(m[1]), Number(m[2])];
  // A leap year holds every month's every day.
  return dayOf(`2000-${m[1]}-${m[2]}`) === null ? null : [mo, d];
}

/**
 * Parses a rule of the source file into its compiled parts,
 * `{ rule, moves, every }`. Throws with the reason when it is no rule.
 */
export function parseRule(text) {
  if (typeof text !== 'string' || text.trim() === '') throw new Error('a rule is a text');
  const [first, ...rest] = text.split(';').map((s) => s.trim().replace(/\s+/g, ' '));
  const wd = (w) => WEEKDAYS.indexOf(w);
  let rule;
  let m;
  if ((m = MONTH_DAY.exec(first))) {
    const md = monthDay(first);
    if (!md) throw new Error(`${first} is no date of a year`);
    rule = { date: md };
  } else if ((m = new RegExp(`^(easter|orthodox)(?: ${N})?$`).exec(first))) rule = { [m[1]]: Number(m[2] ?? 0) };
  else if ((m = new RegExp(`^(1st|2nd|3rd|4th|5th|last) (${WEEKDAYS.join('|')}) in (${MONTHS.join('|')})$`).exec(first))) {
    rule = { nth: [MONTHS.indexOf(m[3]) + 1, wd(m[2]), ORDINALS[m[1]]] };
  } else if ((m = new RegExp(`^(${WEEKDAYS.join('|')}) (>=|<=) (\\d{2}-\\d{2})$`).exec(first))) {
    const md = monthDay(m[3]);
    if (!md) throw new Error(`${m[3]} is no date of a year`);
    rule = { [m[2] === '>=' ? 'on_or_after' : 'on_or_before']: [...md, wd(m[1])] };
  } else if (first === 'table') rule = { table: true };
  else if ((m = new RegExp(`^([a-z][a-z0-9_]{0,47}) ${N}$`).exec(first))) rule = { after: m[1], days: Number(m[2]) };
  else throw new Error(`"${first}" is none of: MM-DD, easter ±N, orthodox ±N, <1st..5th|last> <weekday> in <month>, <weekday> >= MM-DD, <weekday> <= MM-DD, <day id> ±N, table`);

  const moves = [];
  let every;
  for (const part of rest) {
    if ((m = /^every (\d{1,3}) years since (\d{4})$/.exec(part))) {
      if (every) throw new Error('"every" stands once');
      every = [Number(m[1]), Number(m[2])];
      if (every[0] < 2 || every[0] > 100) throw new Error('every 2 to 100 years');
      continue;
    }
    if (!(m = /^if (.+) then (.+)$/.exec(part))) throw new Error(`"${part}" is neither "if <condition> then <move>" nor "every N years since YYYY"`);
    const [cond, then] = [m[1], m[2]];
    let when;
    let c;
    if ((c = new RegExp(`^in (easter|orthodox) ([+-]?\\d{1,3})\\.\\.([+-]?\\d{1,3})$`).exec(cond))) {
      when = { [c[1]]: [Number(c[2]), Number(c[3])] };
      if (when[c[1]][0] > when[c[1]][1]) throw new Error(`in ${c[1]} ${c[2]}..${c[3]}: the first number is the smaller`);
    } else if ((c = new RegExp(`^(easter|orthodox) ${N}$`).exec(cond))) when = { [c[1]]: [Number(c[2]), Number(c[2])] };
    else if (MONTH_DAY.test(cond)) {
      const md = monthDay(cond);
      if (!md) throw new Error(`${cond} is no date of a year`);
      when = { date: md };
    } else if (cond.split(',').every((w) => wd(w.trim()) >= 0)) {
      const days = cond.split(',').map((w) => wd(w.trim()));
      if (new Set(days).size !== days.length) throw new Error(`"${cond}" names a weekday twice`);
      when = { weekdays: days };
    } else throw new Error(`"if ${cond}" is none of: weekdays (sun or sat,sun), in easter A..B, easter ±N, MM-DD`);
    let to;
    if ((c = new RegExp(`^${N}$`).exec(then))) to = { days: Number(c[1]) };
    else if ((c = new RegExp(`^(next|previous) (${WEEKDAYS.join('|')})$`).exec(then))) to = { [c[1]]: wd(c[2]) };
    else if (then === 'none') to = { none: true };
    else throw new Error(`"then ${then}" is none of: ±N, next <weekday>, previous <weekday>, none`);
    moves.push({ if: when, then: to });
  }
  if (moves.length > LIMITS.moves) throw new Error(`at most ${LIMITS.moves} moves`);
  if (rule.table && (moves.length || every)) throw new Error('a table has no moves and no repeat');
  return { rule, moves, every };
}

const FILE_KEYS = ['format', 'kind', 'country', 'updated', 'licence', 'languages', 'days_off', 'weekend', 'source', 'notices', 'observed', 'observed_name', 'transfer_name', 'ahead', 'area', 'day', 'transfer', 'suspended', 'period', 'test'];
const AREA_KEYS = ['id', 'aliases', 'name', 'group', 'since', 'until', 'days_off', 'weekend', 'source'];
const DAY_KEYS = ['id', 'rule', 'areas', 'except', 'kind', 'who', 'part', 'name', 'note', 'source', 'since', 'until', 'dates', 'estimated', 'observed'];
const TRANSFER_KEYS = ['off', 'work', 'areas', 'source'];
const SUSPENDED_KEYS = ['from', 'until', 'areas', 'kinds', 'note', 'source'];
const PERIOD_KEYS = ['from', 'until', 'areas', 'kind', 'name', 'estimated', 'source'];
const TEST_KEYS = ['area', 'year', 'day', 'off', 'half', 'named', 'source'];
const OBSERVED_KEYS = ['policy', 'since', 'until', 'name'];

/**
 * Reads a source file's bytes. `country` is the file's own by its name (GB
 * for GB.toml). Returns `{ doc, tests, problems }`: the compiled document,
 * the test vectors as the crate's tests read them, and every problem, each
 * with its code.
 */
export function compileHolidays(bytes, { country, path, school = false }) {
  const problems = [];
  const problem = (code, at, msg) => problems.push(`[${code}] ${path}${at ? ` ${at}` : ''}: ${msg}`);
  let t;
  try {
    t = parseToml(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
  } catch (e) {
    problem('holidays_toml', '', `cannot be read as TOML: ${String(e.message).split('\n')[0]}`);
    return { doc: null, tests: null, problems };
  }
  const keys = (obj, allowed, at) => {
    for (const k of Object.keys(obj)) if (!allowed.includes(k)) problem('holidays_schema', at, `${k} is not one of ${allowed.join(', ')}`);
  };
  keys(t, FILE_KEYS, '');

  const sources = [];
  const sourceOf = (value, at) => {
    if (value === undefined) return undefined;
    if (typeof value !== 'string' || !/^https?:\/\/\S+$/.test(value) || value.length > 500) {
      problem('holidays_source', at, 'a source is an http or https address of at most 500 characters');
      return undefined;
    }
    let i = sources.indexOf(value);
    if (i < 0) {
      i = sources.length;
      sources.push(value);
    }
    return i;
  };
  const date = (value, at, field) => {
    if (value === undefined) return undefined;
    if (!isTomlDate(value)) {
      problem('holidays_schema', at, `${field} is a TOML date, such as 2026-11-24 (no quotes)`);
      return undefined;
    }
    return value.toISOString();
  };
  const names = (value, at, field, { required = false } = {}) => {
    if (value === undefined) {
      if (required) problem('holidays_name', at, `has no ${field}`);
      return undefined;
    }
    if (!isObject(value) || !Object.keys(value).length || !Object.entries(value).every(([k, v]) => LANGUAGE.test(k) && typeof v === 'string' && v.trim() !== '' && v === v.trim() && [...v].length <= 200)) {
      problem('holidays_name', at, `${field} is a table of language codes and texts of 1 to 200 characters: { en = "...", de = "..." }`);
      return undefined;
    }
    return Object.fromEntries(Object.entries(value));
  };
  const kinds = (value, at, field) => {
    if (value === undefined) return undefined;
    if (!Array.isArray(value) || new Set(value).size !== value.length || !value.every((k) => KINDS.includes(k))) {
      problem('holidays_schema', at, `${field} is a list of kinds, each once: ${KINDS.join(', ')}`);
      return undefined;
    }
    return [...value];
  };
  const list = (value, at, field) => {
    if (value === undefined) return [];
    if (!Array.isArray(value) || !value.every(isObject)) {
      problem('holidays_schema', at, `${field} is a list of tables ([[${field}]])`);
      return [];
    }
    return value;
  };

  // The days of the week nobody works, as numbers in order.
  const weekend = (value, at) => {
    if (value === undefined) return undefined;
    if (!Array.isArray(value) || value.length < 1 || value.length > 3 || new Set(value).size !== value.length || !value.every((d) => WEEKDAYS.includes(d))) {
      problem('holidays_schema', at, 'weekend is a list of 1 to 3 days of the week, each once: ["fri", "sat"]');
      return undefined;
    }
    return value.map((d) => WEEKDAYS.indexOf(d)).sort((a, b) => a - b);
  };

  if (LEFT_OUT.includes(country)) problem('holidays_country', '', `${country} is not in HomeSM's holidays (tools/holidays/left-out.json)`);
  if (t.format !== 1) problem('holidays_schema', '', 'format is 1');
  const kind = t.kind ?? (school ? 'school_holidays' : 'holidays');
  if (kind !== (school ? 'school_holidays' : 'holidays')) problem('holidays_schema', '', `kind is ${school ? 'school_holidays in holidays/school' : 'holidays, or left out'}`);
  const licence = t.licence ?? (school ? 'ODbL-1.0' : 'Apache-2.0');
  if (licence !== (school ? 'ODbL-1.0' : 'Apache-2.0')) problem('holidays_licence', '', school ? 'the school holidays, built from OpenHolidays, are under ODbL-1.0' : "the public holidays are under Apache-2.0; data under a licence that shares alike (CC BY-SA, ODbL) is never copied into them");
  if (t.country !== country) problem('holidays_country', '', `country is ${country}, as the file's name says`);
  const updated = date(t.updated, '', 'updated');
  if (updated === undefined) problem('holidays_schema', '', 'updated is the day the data was last changed, a TOML date');
  const languages = t.languages;
  if (!Array.isArray(languages) || !languages.length || languages.length > 8 || new Set(languages).size !== languages.length || !languages.every((l) => typeof l === 'string' && LANGUAGE.test(l))) {
    problem('holidays_schema', '', 'languages is a list of the country\'s language codes, each once: ["de", "fr"]');
  }
  const lang0 = Array.isArray(languages) ? languages[0] : undefined;
  const fileSource = sourceOf(t.source, 'source');
  const notices = t.notices;
  if (notices !== undefined && (!Array.isArray(notices) || notices.length > 8 || !notices.every((n) => typeof n === 'string' && n.length <= 2000))) problem('holidays_schema', '', 'notices is a list of up to 8 texts');

  const doc = { format: 1, kind, country, updated, source: { path, sha256: createHash('sha256').update(bytes).digest('hex') }, licence };
  if (notices?.length) doc.notices = [...notices];
  doc.languages = Array.isArray(languages) ? [...languages] : [];
  const daysOff = kinds(t.days_off, '', 'days_off');
  if (daysOff) doc.days_off = daysOff;
  const week = weekend(t.weekend, '');
  if (week) doc.weekend = week;

  // How a day off on a weekend moves.
  const observedName = names(t.observed_name, '', 'observed_name');
  let observed = [];
  if (typeof t.observed === 'string') observed = [{ policy: t.observed }];
  else if (Array.isArray(t.observed)) observed = t.observed;
  else if (t.observed !== undefined) problem('holidays_schema', '', 'observed is a policy, or a list of tables { policy, since, until, name }');
  doc.observed = observed.map((o, i) => {
    const at = `observed[${i}]`;
    if (!isObject(o)) {
      problem('holidays_schema', at, 'is a table');
      return { policy: 'none' };
    }
    keys(o, OBSERVED_KEYS, at);
    if (!POLICIES.includes(o.policy)) problem('holidays_schema', at, `policy is one of ${POLICIES.join(', ')}`);
    const out = { policy: o.policy };
    const since = date(o.since, at, 'since');
    const until = date(o.until, at, 'until');
    if (since) out.since = since;
    if (until) out.until = until;
    const name = names(o.name, at, 'name') ?? observedName;
    if (name) out.name = name;
    return out;
  });
  if (doc.observed.some((o) => o.policy !== 'none' && !o.name)) problem('holidays_name', '', 'a moved day needs its name: observed_name = { en = "{name} (substitute day)" }');
  const transferName = names(t.transfer_name, '', 'transfer_name');
  if (transferName) doc.transfer_name = transferName;
  const ahead = date(t.ahead, '', 'ahead');

  // Areas.
  const areaIds = new Set([country]);
  doc.areas = [];
  const areas = list(t.area, '', 'area');
  if (areas.length > LIMITS.areas) problem('holidays_limit', '', `holds ${areas.length} areas; at most ${LIMITS.areas}`);
  const aliases = new Map();
  areas.forEach((a, i) => {
    const at = `area[${i}]${typeof a.id === 'string' ? ` (${a.id})` : ''}`;
    keys(a, AREA_KEYS, at);
    if (typeof a.id !== 'string' || !AREA.test(a.id) || !(a.id === country || a.id.startsWith(`${country}-`) || a.id.startsWith(`${country}:`))) {
      problem('holidays_area', at, `id is ${country}, ${country}-<ISO 3166-2>, or below it <ISO 3166-2>:<code> (DE-BY:09761)`);
      return;
    }
    if (areaIds.has(a.id) && a.id !== country) problem('holidays_area', at, 'is declared twice');
    if (a.id === country && doc.areas.some((x) => x.id === country)) problem('holidays_area', at, 'is declared twice');
    areaIds.add(a.id);
    const out = { id: a.id };
    if (a.aliases !== undefined) {
      if (!Array.isArray(a.aliases) || !a.aliases.every((x) => typeof x === 'string' && /^[A-Z0-9-]{1,10}$/.test(x))) problem('holidays_area', at, 'aliases is a list of codes such as "BY"');
      else {
        for (const x of a.aliases) {
          if (aliases.has(x)) problem('holidays_area', at, `the alias ${x} is also that of ${aliases.get(x)}`);
          aliases.set(x, a.id);
        }
        out.aliases = [...a.aliases];
      }
    }
    const name = names(a.name, at, 'name');
    if (name) out.name = name;
    if (a.group !== undefined) {
      if (typeof a.group !== 'boolean') problem('holidays_area', at, 'group is true or false');
      else if (a.group) out.group = true;
    }
    const since = date(a.since, at, 'since');
    const until = date(a.until, at, 'until');
    if (since) out.since = since;
    if (until) out.until = until;
    const off = kinds(a.days_off, at, 'days_off');
    if (off) out.days_off = off;
    const rest = weekend(a.weekend, at);
    if (rest) out.weekend = rest;
    const src = sourceOf(a.source, `${at} source`);
    if (src !== undefined) out.source = src;
    doc.areas.push(out);
  });
  for (const a of doc.areas) {
    const parent = a.id.includes(':') ? a.id.slice(0, a.id.indexOf(':')) : a.id.includes('-') ? country : null;
    if (parent && !areaIds.has(parent)) problem('holidays_area', `area ${a.id}`, `stands below ${parent}, which is not declared`);
    for (const x of a.aliases ?? []) if (areaIds.has(x)) problem('holidays_area', `area ${a.id}`, `its alias ${x} is an area's id`);
  }
  if (!doc.areas.some((a) => a.id === country)) doc.areas.unshift({ id: country });
  const areaList = (value, at, field = 'areas') => {
    if (value === undefined) return [country];
    if (!Array.isArray(value) || !value.length || value.length > LIMITS.dayAreas || new Set(value).size !== value.length) {
      problem('holidays_area', at, `${field} is a list of 1 to ${LIMITS.dayAreas} areas, each once`);
      return [country];
    }
    for (const a of value) if (!areaIds.has(a)) problem('holidays_area', at, `${a} is no area of this file (declare it as [[area]])`);
    return [...value];
  };

  // Days.
  doc.days = [];
  const dayList = list(t.day, '', 'day');
  if (dayList.length > LIMITS.days) problem('holidays_limit', '', `holds ${dayList.length} days; at most ${LIMITS.days}`);
  const ids = new Set();
  dayList.forEach((d, i) => {
    const at = `day[${i}]${typeof d.id === 'string' ? ` (${d.id})` : ''}`;
    keys(d, DAY_KEYS, at);
    if (typeof d.id !== 'string' || !ID.test(d.id)) problem('holidays_schema', at, 'id is lower-case letters, digits and underscores, beginning with a letter, at most 48');
    else if (ids.has(d.id)) problem('holidays_schema', at, 'the id is used twice');
    ids.add(d.id);
    let parsed;
    try {
      parsed = parseRule(d.rule);
    } catch (e) {
      problem('holidays_rule', at, e.message);
      return;
    }
    const out = { id: d.id, rule: parsed.rule };
    if (parsed.moves.length) out.moves = parsed.moves;
    if (parsed.every) out.every = parsed.every;
    if (d.dates !== undefined) {
      if (!isObject(d.dates) || Object.keys(d.dates).length > LIMITS.dates) problem('holidays_schema', at, `dates is a table of years and dates, at most ${LIMITS.dates}: { 2030 = "04-08" }`);
      else {
        out.dates = {};
        for (const [year, value] of Object.entries(d.dates)) {
          if (!/^\d{4}$/.test(year)) {
            problem('holidays_schema', at, `dates: ${year} is no year`);
            continue;
          }
          if (value === false) out.dates[year] = null;
          else if (typeof value === 'string' && MONTH_DAY.test(value) && dayOf(`${year}-${value}`) !== null) out.dates[year] = `${year}-${value}`;
          else if (isTomlDate(value) && value.toISOString().startsWith(`${year}-`)) out.dates[year] = value.toISOString();
          else problem('holidays_schema', at, `dates: ${year} is "MM-DD" of that year, or false for none`);
        }
      }
    }
    if (parsed.rule.table && !out.dates) problem('holidays_rule', at, 'a table lists its dates: dates = { 2026 = "05-27" }');
    if (d.estimated !== undefined) {
      if (!Array.isArray(d.estimated) || !d.estimated.every((y) => Number.isInteger(y) && out.dates && Object.hasOwn(out.dates, String(y)))) problem('holidays_schema', at, 'estimated is a list of years that dates gives');
      else out.estimated = [...d.estimated];
    }
    out.areas = areaList(d.areas, at);
    if (d.except !== undefined) {
      out.except = areaList(d.except, at, 'except');
      for (const x of out.except) {
        const above = chainOf(doc, x).slice(1);
        if (!above.some((a) => out.areas.includes(a))) problem('holidays_area', at, `except names ${x}, which is below none of its areas`);
        if (out.areas.includes(x)) problem('holidays_area', at, `names ${x} in areas and in except`);
      }
    }
    if (!KINDS.includes(d.kind)) problem('holidays_schema', at, `kind is one of ${KINDS.join(', ')}`);
    out.kind = d.kind;
    if (d.who !== undefined) {
      if (d.kind !== 'government' || typeof d.who !== 'string' || !/^[a-z][a-z_]{0,31}$/.test(d.who)) problem('holidays_schema', at, 'who is for a government day: federal, state, city');
      else out.who = d.who;
    }
    if (d.part !== undefined) {
      const ks = isObject(d.part) ? Object.keys(d.part) : [];
      if (ks.length !== 1 || !['from', 'until'].includes(ks[0]) || typeof d.part[ks[0]] !== 'string' || !TIME.test(d.part[ks[0]])) problem('holidays_schema', at, 'part is { from = "12:00" } or { until = "12:00" }');
      else out.part = { [ks[0]]: d.part[ks[0]] };
    }
    if (d.observed !== undefined) {
      if (!POLICIES.includes(d.observed)) problem('holidays_schema', at, `observed is one of ${POLICIES.join(', ')}`);
      else out.observed = d.observed;
    }
    const since = date(d.since, at, 'since');
    const until = date(d.until, at, 'until');
    if (since) out.since = since;
    if (until) out.until = until;
    if (since && until && since > until) problem('holidays_schema', at, 'since is after until');
    const name = names(d.name, at, 'name', { required: true });
    if (name) {
      out.name = name;
      if (!name.en) problem('holidays_name', at, 'has no English name (name.en)');
      if (lang0 && !name[lang0] && !school) problem('holidays_name', at, `has no name in the country's first language (name.${lang0})`);
    }
    const note = names(d.note, at, 'note');
    if (note) out.note = note;
    const src = sourceOf(d.source, `${at} source`);
    if (src !== undefined) out.source = src;
    else if (fileSource !== undefined) out.source = fileSource;
    else problem('holidays_source', at, 'names no source, and the file has none');
    doc.days.push(out);
  });
  // References between days: each one known, and no circle.
  const byId = new Map(doc.days.map((d) => [d.id, d]));
  for (const d of doc.days) {
    const seen = new Set([d.id]);
    let at = d;
    while (at?.rule.after !== undefined) {
      const next = byId.get(at.rule.after);
      if (!next) {
        problem('holidays_reference', `day ${d.id}`, `its rule names ${at.rule.after}, which is no day of this file`);
        break;
      }
      if (seen.has(next.id)) {
        problem('holidays_reference', `day ${d.id}`, 'its rule names days in a circle');
        break;
      }
      seen.add(next.id);
      at = next;
    }
  }

  // Transfers, suspended periods, periods.
  const transfers = list(t.transfer, '', 'transfer');
  if (transfers.length > LIMITS.transfers) problem('holidays_limit', '', `holds ${transfers.length} transfers; at most ${LIMITS.transfers}`);
  if (transfers.length) {
    doc.transfers = transfers.map((x, i) => {
      const at = `transfer[${i}]`;
      keys(x, TRANSFER_KEYS, at);
      const out = {};
      const off = date(x.off, at, 'off');
      const work = date(x.work, at, 'work');
      if (off) out.off = off;
      if (work) out.work = work;
      if (!off && !work) problem('holidays_schema', at, 'names a day off (off), a day worked (work), or both');
      out.areas = areaList(x.areas, at);
      const src = sourceOf(x.source, `${at} source`) ?? fileSource;
      if (src === undefined) problem('holidays_source', at, 'names no source, and the file has none');
      else out.source = src;
      return out;
    });
  }
  const suspended = list(t.suspended, '', 'suspended');
  if (suspended.length > LIMITS.suspended) problem('holidays_limit', '', `holds ${suspended.length} suspended periods; at most ${LIMITS.suspended}`);
  if (suspended.length) {
    doc.suspended = suspended.map((x, i) => {
      const at = `suspended[${i}]`;
      keys(x, SUSPENDED_KEYS, at);
      const out = {};
      const from = date(x.from, at, 'from');
      if (!from) problem('holidays_schema', at, 'from is its first day');
      else out.from = from;
      const until = date(x.until, at, 'until');
      if (until) out.until = until;
      out.areas = areaList(x.areas, at);
      const k = kinds(x.kinds, at, 'kinds');
      if (k) out.kinds = k;
      const note = names(x.note, at, 'note');
      if (note) out.note = note;
      const src = sourceOf(x.source, `${at} source`);
      if (src === undefined) problem('holidays_source', at, 'a suspended period names its own source');
      else out.source = src;
      return out;
    });
  }
  const periods = list(t.period, '', 'period');
  if (periods.length > LIMITS.periods) problem('holidays_limit', '', `holds ${periods.length} periods; at most ${LIMITS.periods}`);
  if (periods.length) {
    doc.periods = periods.map((x, i) => {
      const at = `period[${i}]`;
      keys(x, PERIOD_KEYS, at);
      const from = date(x.from, at, 'from');
      const until = date(x.until, at, 'until');
      if (!from || !until || from > until) problem('holidays_schema', at, 'from and until are its first and last day');
      if (!KINDS.includes(x.kind)) problem('holidays_schema', at, `kind is one of ${KINDS.join(', ')}`);
      const out = { from, until, areas: areaList(x.areas, at), kind: x.kind, name: names(x.name, at, 'name', { required: true }) };
      if (x.estimated === true) out.estimated = true;
      const src = sourceOf(x.source, `${at} source`) ?? fileSource;
      if (src === undefined) problem('holidays_source', at, 'names no source, and the file has none');
      else out.source = src;
      return out;
    });
  }
  if (ahead) doc.ahead = ahead;
  if (sources.length > LIMITS.sources) problem('holidays_limit', '', `names ${sources.length} sources; at most ${LIMITS.sources}`);
  doc.sources = sources;

  // Test vectors.
  const tests = [];
  list(t.test, '', 'test').forEach((x, i) => {
    const at = `test[${i}]${typeof x.area === 'string' ? ` (${x.area} ${x.year})` : ''}`;
    keys(x, TEST_KEYS, at);
    if (typeof x.area !== 'string' || !areaIds.has(x.area)) {
      problem('holidays_vector', at, 'area is an area of this file');
      return;
    }
    if (!Number.isInteger(x.year) || x.year < 1900 || x.year > 2199) {
      problem('holidays_vector', at, 'year is a year from 1900 to 2199');
      return;
    }
    const out = { area: x.area, year: x.year };
    if (x.day !== undefined) {
      if (typeof x.day !== 'string' || !ids.has(x.day)) problem('holidays_vector', at, 'day is the id of a day of this file');
      else out.day = x.day;
    }
    for (const field of ['off', 'half', 'named']) {
      if (x[field] === undefined) continue;
      if (!Array.isArray(x[field]) || !x[field].every((s) => typeof s === 'string' && dayOf(`${x.year}-${s}`) !== null)) {
        problem('holidays_vector', at, `${field} is a list of dates of the year, "MM-DD"`);
        continue;
      }
      out[field] = [...new Set(x[field].map((s) => `${x.year}-${s}`))].sort();
    }
    if (out.off === undefined && out.day === undefined) problem('holidays_vector', at, 'off lists every day off of the year');
    if (out.day !== undefined && out.off === undefined && out.half === undefined && out.named === undefined) problem('holidays_vector', at, 'a vector of one day gives its dates as off, half or named');
    if (typeof x.source !== 'string' || !/^https?:\/\/\S+$/.test(x.source)) problem('holidays_source', at, 'a test vector names the official source it was written from');
    else out.source = x.source;
    tests.push(out);
  });

  if (problems.length) return { doc: null, tests: null, problems };
  for (const v of tests) {
    const got = vectorOf(doc, v.area, v.year, v.day);
    for (const field of ['off', 'half', 'named']) {
      if (v[field] === undefined) continue;
      const want = v[field];
      const have = got[field];
      const missing = want.filter((d) => !have.includes(d));
      const extra = have.filter((d) => !want.includes(d));
      if (missing.length || extra.length) {
        problem('holidays_vector', `test ${v.area} ${v.year} ${field}`, `the rules give ${[missing.length ? `none on ${missing.join(', ')}` : '', extra.length ? `also ${extra.join(', ')}` : ''].filter(Boolean).join(', and ')}`);
      }
    }
  }
  return { doc: problems.length ? null : doc, tests: problems.length ? null : { format: 1, country, tests }, problems };
}

/**
 * What a test vector compares: the days off, the half days, every named day
 * of a year, as YYYY-MM-DD. A day off that moved off a weekend counts on the
 * day it moved to, as official lists print it, and not on the day it fell on.
 */
export function vectorOf(doc, area, year, day) {
  const all = [year - 1, year, year + 1].flatMap((y) => compute(doc, area, y)).filter((d) => !d.work && (day === undefined || d.id === day || d.id === `${day}.observed`));
  const moved = new Set(all.filter((d) => d.observed_from !== undefined).map((d) => `${d.id.replace(/\.observed$/, '')} ${d.observed_from}`));
  const days = all.filter((d) => civilFromDays(d.date)[0] === year);
  const uniq = (list) => [...new Set(list.map((d) => isoOf(d.date)))].sort();
  const off = (d) => d.off && !moved.has(`${d.id} ${d.date}`);
  return {
    off: uniq(days.filter((d) => off(d) && !d.part)),
    half: uniq(days.filter((d) => off(d) && d.part)),
    named: uniq(days),
  };
}

/** The years over which the two engines, this one and the crate's, are held to the same days. */
export const DIGEST_YEARS = [1990, 2100];

/**
 * One line for each day an area's rules give in a year, and for each weekend
 * day a transfer makes a workday, ordered by date and id: what the crate's
 * engine must give too (its tests compare the SHA-256 of an area's lines
 * over DIGEST_YEARS).
 */
export function engineLines(doc, area, y) {
  const time = (p) => (p ? `${p.from ? 'from' : 'until'}${p.from ?? p.until}` : '-');
  return compute(doc, area, y)
    .map((d) => (d.work ? `${isoOf(d.date)} work` : `${isoOf(d.date)} ${d.id} ${d.kind} ${d.off ? 1 : 0} ${d.suspended ? 1 : 0} ${time(d.part)} ${d.observed_from === undefined ? '-' : isoOf(d.observed_from)} ${d.estimated ? 1 : 0} ${d.name.en ?? ''}`))
    .sort();
}

/**
 * One line for each school period of an area, its own and those of the areas
 * above it, in order of their first day: what the crate must give too.
 */
export function schoolLines(doc, area) {
  const chain = chainOf(doc, area);
  return (doc.periods ?? [])
    .filter((p) => p.areas.some((a) => chain.includes(a)))
    .map((p) => `${p.from} ${p.until} ${p.estimated ? 1 : 0} ${p.name.en}`)
    .sort();
}

/** Each area's SHA-256 of its lines: the engine's over DIGEST_YEARS, or its school periods. */
export function digestsOf(doc) {
  const out = {};
  for (const a of doc.areas) {
    const hash = createHash('sha256');
    const add = (lines) => lines.forEach((line) => hash.update(`${line}\n`));
    if (doc.kind === 'school_holidays') add(schoolLines(doc, a.id));
    else for (let y = DIGEST_YEARS[0]; y <= DIGEST_YEARS[1]; y++) add(engineLines(doc, a.id, y));
    out[a.id] = hash.digest('hex');
  }
  return out;
}

/** The check of a compiled document against contracts/schemas/holidays.schema.json: its problems. */
function schemaCheck() {
  const ajv = new Ajv2020({ allErrors: true, strict: false });
  // An official address may hold letters beyond ASCII, as a browser shows it.
  ajv.addFormat('uri', (text) => URL.canParse(text));
  const validate = ajv.compile(JSON.parse(readFileSync(join(repoRoot, 'contracts', 'schemas', 'holidays.schema.json'), 'utf8')));
  return (doc) => (validate(doc) ? [] : validate.errors.map((e) => `${e.instancePath || '/'} ${e.message}`));
}

/**
 * Every country's file of a folder, `holidays` or `holidays/school`, compiled
 * and held to the schema: `{ all, problems }`, each of `all` being
 * `{ country, doc, tests }` in the order of the countries' codes.
 */
export function readAll(folder, { root = repoRoot } = {}) {
  const school = folder === 'holidays/school';
  const fits = schemaCheck();
  const all = [];
  const problems = [];
  for (const e of existsSync(join(root, folder)) ? readdirSync(join(root, folder), { withFileTypes: true }) : []) {
    const path = `${folder}/${e.name}`;
    const m = /^([A-Z]{2})\.toml$/.exec(e.name);
    if (!m) {
      if (!(e.isDirectory() && path === 'holidays/school') && e.name !== 'README.md') problems.push(`[holidays_file] ${path}: a country's file is <CC>.toml, and nothing else is here`);
      continue;
    }
    const got = compileHolidays(readFileSync(join(root, path)), { country: m[1], path, school });
    problems.push(...got.problems);
    if (!got.doc) continue;
    problems.push(...fits(got.doc).map((p) => `[holidays_schema] ${path}, compiled: ${p}`));
    all.push({ country: m[1], doc: got.doc, tests: got.tests });
  }
  all.sort((a, b) => (a.country < b.country ? -1 : 1));
  return { all, problems };
}
