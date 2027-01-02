// The engine of holiday data: which days a compiled country document gives an
// area in a year (docs/contracts/holidays.md). The crate homesm-holidays
// computes the same in a home; the test vectors hold both to the same dates.
//
// Days are counted from 1970-01-01; weekdays are 0 Sunday to 6 Saturday.
//
// Node's built-ins only.

/** Days since 1970-01-01 of a date of the proleptic Gregorian calendar. */
export function daysFromCivil(y, m, d) {
  const yy = m <= 2 ? y - 1 : y;
  const era = Math.floor(yy / 400);
  const yoe = yy - era * 400;
  const mp = (m + 9) % 12;
  const doy = Math.floor((153 * mp + 2) / 5) + d - 1;
  const doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
  return era * 146097 + doe - 719468;
}

/** The year, month and day of a day count. */
export function civilFromDays(z) {
  const zz = z + 719468;
  const era = Math.floor(zz / 146097);
  const doe = zz - era * 146097;
  const yoe = Math.floor((doe - Math.floor(doe / 1460) + Math.floor(doe / 36524) - Math.floor(doe / 146096)) / 365);
  const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
  const mp = Math.floor((5 * doy + 2) / 153);
  const d = doy - Math.floor((153 * mp + 2) / 5) + 1;
  const m = mp < 10 ? mp + 3 : mp - 9;
  return [yoe + era * 400 + (m <= 2 ? 1 : 0), m, d];
}

export const weekday = (day) => (((day + 4) % 7) + 7) % 7;
const pad = (n) => String(n).padStart(2, '0');

/** A day count as YYYY-MM-DD. */
export function isoOf(day) {
  const [y, m, d] = civilFromDays(day);
  return `${String(y).padStart(4, '0')}-${pad(m)}-${pad(d)}`;
}

/** YYYY-MM-DD as a day count; null when it is no date. */
export function dayOf(text) {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text ?? '');
  if (!m) return null;
  const [y, mo, d] = [Number(m[1]), Number(m[2]), Number(m[3])];
  if (mo < 1 || mo > 12 || d < 1 || d > 31) return null;
  const day = daysFromCivil(y, mo, d);
  const back = civilFromDays(day);
  return back[1] === mo && back[2] === d ? day : null;
}

/** Western Easter Sunday of a year (the Gregorian computus). */
export function easterDay(y) {
  const a = y % 19;
  const b = Math.floor(y / 100);
  const c = y % 100;
  const d = Math.floor(b / 4);
  const e = b % 4;
  const f = Math.floor((b + 8) / 25);
  const g = Math.floor((b - f + 1) / 3);
  const h = (19 * a + b - d - g + 15) % 30;
  const i = Math.floor(c / 4);
  const k = c % 4;
  const l = (32 + 2 * e + 2 * i - h - k) % 7;
  const m = Math.floor((a + 11 * h + 22 * l) / 451);
  const month = Math.floor((h + l - 7 * m + 114) / 31);
  const day = ((h + l - 7 * m + 114) % 31) + 1;
  return daysFromCivil(y, month, day);
}

/** Orthodox Easter Sunday of a year (the Julian computus), in the Gregorian calendar. */
export function orthodoxEasterDay(y) {
  const a = y % 4;
  const b = y % 7;
  const c = y % 19;
  const d = (19 * c + 15) % 30;
  const e = (((2 * a + 4 * b - d + 34) % 7) + 7) % 7;
  const month = Math.floor((d + e + 114) / 31);
  const day = ((d + e + 114) % 31) + 1;
  return daysFromCivil(y, month, day) + (Math.floor(y / 100) - Math.floor(y / 400) - 2);
}

/** The nth weekday of a month (n -1 the last); null when there is none. */
function nthWeekday(y, m, wd, n) {
  if (n > 0) {
    const first = daysFromCivil(y, m, 1);
    const d = first + ((wd - weekday(first) + 7) % 7) + 7 * (n - 1);
    return civilFromDays(d)[1] === m ? d : null;
  }
  const last = (m === 12 ? daysFromCivil(y + 1, 1, 1) : daysFromCivil(y, m + 1, 1)) - 1;
  return last - ((weekday(last) - wd + 7) % 7);
}

/** A month and a day of a year; null when the year has no such date (29 February). */
function fixed(y, m, d) {
  const day = daysFromCivil(y, m, d);
  return civilFromDays(day)[1] === m ? day : null;
}

function baseDate(rule, y, dateOfId) {
  if (rule.date) return fixed(y, rule.date[0], rule.date[1]);
  if (rule.easter !== undefined) return easterDay(y) + rule.easter;
  if (rule.orthodox !== undefined) return orthodoxEasterDay(y) + rule.orthodox;
  if (rule.nth) return nthWeekday(y, rule.nth[0], rule.nth[1], rule.nth[2]);
  if (rule.on_or_after) {
    const start = fixed(y, rule.on_or_after[0], rule.on_or_after[1]);
    return start === null ? null : start + ((rule.on_or_after[2] - weekday(start) + 7) % 7);
  }
  if (rule.on_or_before) {
    const end = fixed(y, rule.on_or_before[0], rule.on_or_before[1]);
    return end === null ? null : end - ((weekday(end) - rule.on_or_before[2] + 7) % 7);
  }
  if (rule.after !== undefined) {
    const other = dateOfId(rule.after);
    return other === null ? null : other + rule.days;
  }
  return null;
}

function meets(cond, date, y) {
  if (cond.weekdays) return cond.weekdays.includes(weekday(date));
  if (cond.easter) {
    const e = easterDay(y);
    return date >= e + cond.easter[0] && date <= e + cond.easter[1];
  }
  if (cond.orthodox) {
    const e = orthodoxEasterDay(y);
    return date >= e + cond.orthodox[0] && date <= e + cond.orthodox[1];
  }
  if (cond.date) return date === fixed(y, cond.date[0], cond.date[1]);
  return false;
}

function moved(then, date) {
  if (then.none) return null;
  if (then.days !== undefined) return date + then.days;
  if (then.next !== undefined) return date + 1 + ((then.next - weekday(date + 1) + 7) % 7);
  return date - 1 - ((weekday(date - 1) - then.previous + 7) % 7);
}

/**
 * The date of a day in a year, from its explicit dates or its rule and
 * moves; null when it has none that year. `dateOfId` gives another day's.
 */
export function dateOfDay(day, y, dateOfId) {
  const key = String(y);
  if (day.dates && Object.hasOwn(day.dates, key)) return day.dates[key] === null ? null : dayOf(day.dates[key]);
  if (day.rule.table) return null;
  if (day.every && (y < day.every[1] || (y - day.every[1]) % day.every[0] !== 0)) return null;
  let date = baseDate(day.rule, y, dateOfId);
  if (date === null) return null;
  for (const move of day.moves ?? []) {
    if (!meets(move.if, date, y)) continue;
    date = moved(move.then, date);
    if (date === null) return null;
  }
  return date;
}

// The day count of a written date, kept: the same few dates bound every year.
const counted = new Map();
const countOf = (text) => {
  let day = counted.get(text);
  if (day === undefined) counted.set(text, (day = dayOf(text)));
  return day;
};
const within = (date, since, until) => (since === undefined || date >= countOf(since)) && (until === undefined || date <= countOf(until));

// The dates of a document's days in a year do not depend on the area, so they
// are worked out once. A document is not changed after it was first asked.
const kept = new WeakMap();
const keptOf = (doc) => {
  let own = kept.get(doc);
  if (!own) kept.set(doc, (own = { years: new Map(), areas: new Map() }));
  return own;
};
function datesOf(doc, y) {
  const { years } = keptOf(doc);
  let dates = years.get(y);
  if (dates) return dates;
  dates = new Map();
  const byId = new Map(doc.days.map((d) => [d.id, d]));
  const dateOfId = (id, seen = new Set()) => {
    if (dates.has(id)) return dates.get(id);
    const day = byId.get(id);
    if (!day || seen.has(id)) return null;
    seen.add(id);
    const date = dateOfDay(day, y, (other) => dateOfId(other, seen));
    dates.set(id, date);
    return date;
  };
  for (const d of doc.days) dateOfId(d.id);
  years.set(y, dates);
  return dates;
}
/** The days that say something of an area, by its chain. */
function daysOf(doc, id, chain) {
  const { areas } = keptOf(doc);
  let days = areas.get(id);
  if (!days) areas.set(id, (days = doc.days.filter((d) => d.areas.some((a) => chain.includes(a)))));
  return days;
}

/** The country document's area of an id or an alias; null when it has none. */
export function findArea(doc, id) {
  if (id === doc.country) return doc.areas.find((a) => a.id === id) ?? { id };
  return doc.areas.find((a) => a.id === id) ?? doc.areas.find((a) => (a.aliases ?? []).includes(id)) ?? null;
}

/** The area's id and those above it, the country last. */
export function chainOf(doc, id) {
  const chain = [];
  let at = id;
  while (at) {
    chain.push(at);
    if (at.includes(':')) at = at.slice(0, at.indexOf(':'));
    else if (at.includes('-')) at = at.slice(0, at.indexOf('-'));
    else at = null;
  }
  if (chain.at(-1) !== doc.country) chain.push(doc.country);
  return chain;
}

/** The kinds that count as days off in an area when nobody set them. */
export function defaultKinds(doc, chain) {
  for (const id of chain) {
    const area = doc.areas.find((a) => a.id === id);
    if (area?.days_off) return area.days_off;
  }
  return doc.days_off ?? ['public'];
}

/** The days of the week that are an area's weekend, 0 Sunday to 6 Saturday: its own, else the nearest above it. */
export function weekendOf(doc, chain) {
  for (const id of chain) {
    const area = doc.areas.find((a) => a.id === id);
    if (area?.weekend) return area.weekend;
  }
  return doc.weekend ?? [0, 6];
}

/** The kinds that are a day off for someone, and so move off a weekend where the law moves them. */
export const MOVES = ['public', 'bank', 'government', 'local'];

/** Whether a kind counts as a day off under a setting of kinds. */
export const counts = (kind, kinds) => kinds.includes(kind) || (kind === 'local' && kinds.includes('public'));

function policyOn(doc, day, date) {
  if (day.observed !== undefined) return { policy: day.observed, name: doc.observed?.find((o) => within(date, o.since, o.until))?.name };
  return doc.observed?.find((o) => within(date, o.since, o.until)) ?? { policy: 'none' };
}

/**
 * The days a country document gives an area from the rules of a year, in
 * date order. A day moved off a weekend may fall in the year before or
 * after. `kinds` is the setting of the kinds that count as days off; the
 * area's defaults when left out. Each day is
 * `{ id, date, kind, who, part, name, note, source, area, off, suspended,
 * observed_from, estimated }`; a transfer gives `{ id, date, work: true }`
 * for the weekend day worked.
 */
export function compute(doc, areaId, y, { kinds } = {}) {
  const area = findArea(doc, areaId);
  if (!area) throw new Error(`no area ${areaId} in ${doc.country}`);
  const chain = chainOf(doc, area.id);
  const above = new Map(doc.areas.filter((a) => chain.includes(a.id)).map((a) => [a.id, a]));
  const valid = (id, date) => {
    const a = above.get(id);
    return !a || within(date, a.since, a.until);
  };
  const defaults = defaultKinds(doc, chain);
  const setting = kinds ?? defaults;
  const weekend = weekendOf(doc, chain);
  const isWeekend = (day) => weekend.includes(weekday(day));
  const dates = datesOf(doc, y);
  const suspendedOn = (date, kind) =>
    (doc.suspended ?? []).some((s) => s.areas.some((a) => chain.includes(a)) && within(date, s.from, s.until) && (!s.kinds || s.kinds.includes(kind)));

  const out = [];
  for (const day of daysOf(doc, area.id, chain)) {
    const date = dates.get(day.id);
    if (date === null || !within(date, day.since, day.until)) continue;
    // The nearest area that says something of the day decides.
    const at = chain.find((a) => (day.areas.includes(a) && valid(a, date)) || day.except?.includes(a));
    if (at === undefined || !day.areas.includes(at) || !valid(at, date)) continue;
    const suspended = suspendedOn(date, day.kind);
    const entry = { id: day.id, date, kind: day.kind, name: day.name, area: at, suspended, off: counts(day.kind, setting) && !suspended, byDefault: MOVES.includes(day.kind) && !suspended };
    for (const key of ['who', 'part', 'note', 'source']) if (day[key] !== undefined) entry[key] = day[key];
    if ((day.estimated ?? []).includes(y)) entry.estimated = true;
    out.push({ entry, day });
  }
  out.sort((a, b) => a.entry.date - b.entry.date);

  // Moves off a weekend, in date order.
  const taken = new Set(out.filter((o) => o.entry.byDefault).map((o) => o.entry.date));
  const extra = [];
  for (const { entry, day } of out) {
    if (!entry.byDefault || !isWeekend(entry.date)) continue;
    const { policy, name } = policyOn(doc, day, entry.date);
    let to = null;
    const wd = weekday(entry.date);
    if (policy === 'sat_fri_sun_mon') to = wd === 6 ? entry.date - 1 : entry.date + 1;
    else if (policy === 'sun_mon') to = wd === 0 ? entry.date + 1 : null;
    else if (policy === 'next_workday') {
      to = entry.date + 1;
      while (isWeekend(to) || taken.has(to)) to += 1;
    }
    if (to === null) continue;
    taken.add(to);
    const names = {};
    for (const [lang, own] of Object.entries(entry.name)) {
      const template = name?.[lang] ?? name?.en;
      names[lang] = template ? template.replace('{name}', own) : own;
    }
    extra.push({ ...entry, id: `${entry.id}.observed`, date: to, name: names, observed_from: entry.date });
  }

  // Transfers.
  for (const t of doc.transfers ?? []) {
    if (!t.areas.some((a) => chain.includes(a))) continue;
    if (t.off !== undefined) {
      const date = dayOf(t.off);
      if (civilFromDays(date)[0] === y) {
        const entry = { id: `transfer_${t.off.replaceAll('-', '')}`, date, kind: 'public', name: doc.transfer_name ?? { en: 'Day off moved' }, area: doc.country, suspended: false, off: counts('public', setting), byDefault: counts('public', defaults) };
        if (t.source !== undefined) entry.source = t.source;
        extra.push(entry);
      }
    }
    if (t.work !== undefined) {
      const date = dayOf(t.work);
      if (civilFromDays(date)[0] === y) extra.push({ id: `work_${t.work.replaceAll('-', '')}`, date, work: true });
    }
  }
  const all = [...out.map((o) => o.entry), ...extra];
  all.sort((a, b) => a.date - b.date);
  for (const e of all) delete e.byDefault;
  return all;
}

/** The days of an area that fall in a year: those of its rules and of the years around it. */
export function daysIn(doc, areaId, y, options) {
  return [y - 1, y, y + 1].flatMap((yy) => compute(doc, areaId, yy, options)).filter((d) => civilFromDays(d.date)[0] === y);
}

/** A name in a language, else in English, else in the country's languages. */
export function nameIn(doc, names, lang) {
  for (const l of [lang, 'en', ...doc.languages]) if (l && names?.[l]) return names[l];
  return Object.values(names ?? {})[0] ?? '';
}
