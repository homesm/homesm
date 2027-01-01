// Reading what is typed into a list's add field, in the browser, on every
// keystroke (docs/development/ui.md, "Lists"): "2 kg flour" or "milk 2 l" is
// a quantity, "tomorrow 17:00" or "Friday" a due date or time, "@Amy" a
// person; what is left is the item's text. Each reading is shown as a chip
// before saving and can be dropped, so nothing is guessed silently; a text
// that would be left empty reads as itself. The words of the person's
// language (words/<code>.ts, a few KB each) are loaded when the field is first
// used, with the starter word list that finds an item's usual section;
// numbers and times read in every language from the start. The Calendar
// tab's add field reads in the calendar's mode: how an event repeats and how
// long it lasts, in the same words files, and no quantity.
import { formatLocale, formatPrefs } from '../../text/format';
import { perLanguage } from '../../text/t';
import type { Usual } from './api';

/** The words of one language, each list in lower case, separated by spaces;
 *  `_` joins the words of one entry ("ice_cream"). */
export interface Words {
  /** The usual sections' starter words: whole words, stems ("strawberr") or the end of a compound ("milch"). */
  sections: Partial<Record<Usual, string>>;
  /** Units after a number: "kg", "bottles". */
  units: string;
  /** Today, tomorrow; `_` joins the words of one entry here and below ("i_dag", "tous_les"). */
  today: string;
  tomorrow: string;
  /** The day after tomorrow. */
  after: string;
  /** Monday to Sunday: their names or stems. */
  days: string;
  /** Words before a time ("at") or a day ("on"), dropped with it. */
  before: string;
  /** Words after an hour ("uhr", "h"). */
  hours: string;
  /** The calendar's mode: Monday to Sunday as people shorten them ("Fri", "Fr", "пт"). */
  short?: string;
  /** The calendar's words: how an event repeats ("weekly", "every 2 weeks", "every Monday"). */
  repeat?: {
    daily: string;
    weekly: string;
    monthly: string;
    yearly: string;
    /** "every", before a count and a unit or a weekday. */
    every: string;
    days: string;
    weeks: string;
    months: string;
    years: string;
  };
  /** The calendar's words for how long an event lasts, after a number ("1 h", "90 min"). */
  lengths?: { hours: string; minutes: string };
}

export type Freq = 'DAILY' | 'WEEKLY' | 'MONTHLY' | 'YEARLY';

/** What a text reads as; `quantity`, `due` and `person` only when read; `people`, `minutes` and `repeat` only in the calendar's mode. */
export interface Reading {
  text: string;
  quantity?: string;
  /** A date (2026-11-08) and, with a time, an hour (17:00). */
  due?: { day: string; at?: string };
  person?: { id: string; name: string };
  /** The calendar's mode: everyone named with "@". */
  people?: { id: string; name: string }[];
  /** The calendar's mode: how long it lasts, in minutes. */
  minutes?: number;
  /** The calendar's mode: how it repeats; `days` are an RRULE's (MO … SU). */
  repeat?: { freq: Freq; every: number; days: string[] };
}

/** The readings dropped by the person: those words stay in the text. */
export type Kept = Partial<Record<'quantity' | 'due' | 'person' | 'minutes' | 'repeat', boolean>>;

// ------------------------------------------------------------------ words

const loaders = perLanguage(import.meta.glob<{ default: Words }>('./words/*.ts'));
const loaded = new Map<string, Prepared>();
const loading = new Map<string, Promise<Prepared | undefined>>();

/** A language's words, read for lookups. */
export interface Prepared {
  words: Words;
  units: Set<string>;
  /** Single words and stems by the section they point to. */
  single: Map<string, Usual>;
  /** Entries of several words, each its words, the longest first. */
  multi: [string[], Usual][];
  days: string[];
  before: Set<string>;
  hours: Set<string>;
}

function prepare(w: Words): Prepared {
  const single = new Map<string, Usual>();
  const multi: [string[], Usual][] = [];
  for (const [k, list] of Object.entries(w.sections) as [Usual, string][]) {
    for (const e of list.split(' ')) {
      if (!e) continue;
      if (e.includes('_')) multi.push([e.split('_'), k]);
      else if (!single.has(e)) single.set(e, k);
    }
  }
  multi.sort((a, b) => b[0].length - a[0].length);
  const set = (s: string) => new Set(s.split(' ').filter(Boolean).map((x) => x.replace(/_/g, ' ')));
  return { words: w, units: set(w.units), single, multi, days: w.days.split(' '), before: set(w.before), hours: set(w.hours) };
}

/** The words of a language, once loaded; English for a language without its own. */
export function wordsOf(lang: string): Prepared | undefined {
  return loaded.get(loaders.has(lang) ? lang : 'en');
}

export function loadWords(lang: string): Promise<Prepared | undefined> {
  const code = loaders.has(lang) ? lang : 'en';
  const have = loaded.get(code);
  if (have) return Promise.resolve(have);
  let p = loading.get(code);
  if (!p) {
    p = loaders.get(code)!().then(
      (m) => {
        const x = prepare(m.default);
        loaded.set(code, x);
        return x;
      },
      () => {
        loading.delete(code);
        return undefined;
      },
    );
    loading.set(code, p);
  }
  return p;
}

// ------------------------------------------------------------------ matching

/** For matching as people mean it: lower case, without accents, one apostrophe. */
export const fold = (s: string) =>
  s
    .toLocaleLowerCase()
    .normalize('NFD')
    .replace(/\p{M}/gu, '')
    .replace(/[’ʼ`]/g, "'");

const lower = (s: string) => s.toLocaleLowerCase().replace(/[’ʼ`]/g, "'");
const WORD = /[^\p{L}\p{N}']+/u;

/** An entry for a word: itself or a stem it begins with (a short ending
 *  left: "apples", "jabolka"); else the same for the last part of a
 *  compound, the longest first ("Vollmilch", "Preiselbeeren"). */
function lookup(word: string, single: Map<string, Usual>): Usual | undefined {
  for (let i = 0; i <= word.length - 3; i++) {
    const w = word.slice(i);
    const exact = single.get(w);
    if (exact) return exact;
    for (let n = w.length - 1; n >= 3; n--) {
      const tail = w.length - n;
      if (tail > (n >= 4 ? 3 : 1)) break;
      const k = single.get(w.slice(0, n));
      if (k) return k;
    }
  }
  return undefined;
}

/** The usual section a text's words point to, the last word that does first
 *  (the thing itself comes last: "tomato sauce", "Tomatensoße"). */
export function starterSection(text: string, p: Prepared | undefined): Usual | undefined {
  if (!p) return undefined;
  const words = lower(text).split(WORD).filter(Boolean);
  for (let i = words.length - 1; i >= 0; i--) {
    // An entry of several words that ends here ("peanut butter") before the word alone.
    for (const [parts, k] of p.multi) {
      const from = i - parts.length + 1;
      if (from >= 0 && parts.every((x, j) => words[from + j] === x)) return k;
    }
    const k = lookup(words[i]!, p.single);
    if (k) return k;
  }
  return undefined;
}

// ------------------------------------------------------------------ dates

const pad = (n: number) => String(n).padStart(2, '0');

/** A day (days since 1970, UTC-based) as 2026-11-08. */
function isoDay(d: number): string {
  const x = new Date(d * 86400_000);
  return `${x.getUTCFullYear()}-${pad(x.getUTCMonth() + 1)}-${pad(x.getUTCDate())}`;
}

/** Today in the home's time zone: days since 1970, and its weekday (0 Monday). */
function todayHere(now: number): { day: number; weekday: number } {
  const tz = formatPrefs.value.timeZone || undefined;
  const s = new Intl.DateTimeFormat('en-CA', { timeZone: tz, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date(now));
  const [y, m, d] = s.split('-').map(Number);
  const day = Math.round(Date.UTC(y!, m! - 1, d!) / 86400_000);
  return { day, weekday: (new Date(day * 86400_000).getUTCDay() + 6) % 7 };
}

/** Whether the region writes the month before the day ("11/22"). */
function monthFirst(): boolean {
  try {
    const parts = new Intl.DateTimeFormat(formatLocale(), { day: 'numeric', month: 'numeric' }).formatToParts(new Date(2000, 10, 22));
    return parts.findIndex((p) => p.type === 'month') < parts.findIndex((p) => p.type === 'day');
  } catch {
    return false;
  }
}

/** A day written with numbers in the region's order: 22.11., 22.11.2026, 22/11, 11/22/2026. */
function numericDay(tok: string, today: number): number | undefined {
  const m = /^(\d{1,2})([./])(\d{1,2})(?:\2(\d{2}|\d{4})?)?$/.exec(tok);
  if (!m) return undefined;
  // A dot needs its closing dot or a year ("22.11." or "22.11.2026"): "2.5" is a number.
  if (m[2] === '.' && !tok.endsWith('.') && !m[4]) return undefined;
  const [a, b] = [Number(m[1]), Number(m[3])];
  const [day, month] = m[2] === '/' && monthFirst() ? [b, a] : [a, b];
  if (month < 1 || month > 12 || day < 1 || day > 31) return undefined;
  const thisYear = new Date(today * 86400_000).getUTCFullYear();
  let year = m[4] ? Number(m[4].length === 2 ? `20${m[4]}` : m[4]) : thisYear;
  let d = Math.round(Date.UTC(year, month - 1, day) / 86400_000);
  if (new Date(d * 86400_000).getUTCDate() !== day) return undefined;
  if (!m[4] && d < today) {
    year++;
    d = Math.round(Date.UTC(year, month - 1, day) / 86400_000);
  }
  return d;
}

/** A time of day: 17:00, 17.00, 5pm, 5 pm, 17h, 17 Uhr. Answers it and how many tokens it took. */
function timeAt(toks: string[], i: number, p: Prepared | undefined): { at: string; n: number } | undefined {
  const tok = lower(toks[i]!);
  let m = /^(\d{1,2})[:.](\d{2})(am|pm|h)?$/.exec(tok);
  let n = 1;
  if (!m) {
    m = /^(\d{1,2})(am|pm|h)$/.exec(tok);
    if (m) m = [m[0], m[1]!, '00', m[2]!] as unknown as RegExpExecArray;
  }
  if (!m) {
    const next = toks[i + 1] ? lower(toks[i + 1]!) : '';
    if (/^\d{1,2}$/.test(tok) && (next === 'am' || next === 'pm' || p?.hours.has(next))) {
      m = [tok, tok, '00', next] as unknown as RegExpExecArray;
      n = 2;
    }
  }
  if (!m) return undefined;
  let h = Number(m[1]);
  const min = Number(m[2]);
  if (m[3] === 'pm' && h < 12) h += 12;
  if (m[3] === 'am' && h === 12) h = 0;
  if (h > 23 || min > 59) return undefined;
  // "17.00" alone could be a price or a quantity: a dot needs a word before it or a date beside it.
  if (tok.includes('.') && n === 1 && !m[3]) return { at: `${pad(h)}:${pad(min)}`, n: -1 };
  return { at: `${pad(h)}:${pad(min)}`, n };
}

/** A weekday named in full or by its stem, or (`short`, the calendar's mode) as people shorten it ("Fri", "Fr", "пт"), by its first three letters, or two before a time ("Fr 17:00"): 0 for Monday. */
function weekdayAt(toks: string[], i: number, p: Prepared, short: boolean): number {
  const f = fold(toks[i]!).replace(/\.$/, '');
  const beforeTime = !!toks[i + 1] && /^\d{1,2}[:.]\d{2}$/.test(toks[i + 1]!);
  const named = short && p.words.short ? p.words.short.split(' ').map(fold).indexOf(f) : -1;
  if (named >= 0) return named;
  return p.days.findIndex((x) => {
    const s = fold(x);
    if (f === s || (f.startsWith(s) && f.length - s.length <= 2)) return true;
    return short && /^\p{L}+$/u.test(f) && (f.length >= 3 || (f.length === 2 && beforeTime)) && s.startsWith(f);
  });
}

/** How many words from token i on make an entry of a list, the longest that does; 0 for none. */
const entryAt = (toks: string[], i: number, list: string) =>
  Math.max(0, ...list.split(' ').filter(Boolean).map((e) => e.split('_')).map((e) => (e.every((x, k) => toks[i + k] && fold(toks[i + k]!) === fold(x)) ? e.length : 0)));

/** A day named: today, tomorrow, the day after, a weekday (the next one), or with numbers. */
function dayAt(toks: string[], i: number, p: Prepared | undefined, today: { day: number; weekday: number }, short = false): { day: number; n: number } | undefined {
  const tok = lower(toks[i]!);
  // "1/2 kg" is a quantity.
  const num = tok.includes('/') && toks[i + 1] && isUnit(toks[i + 1]!, p) ? undefined : numericDay(tok, today.day);
  if (num !== undefined) return { day: num, n: 1 };
  if (!p) return undefined;
  const w = p.words;
  for (const [ahead, list] of [w.today, w.tomorrow, w.after].entries()) {
    const n = entryAt(toks, i, list);
    if (n) return { day: today.day + ahead, n };
  }
  const d = weekdayAt(toks, i, p, short);
  if (d >= 0) {
    const ahead = (d - today.weekday + 7) % 7 || 7;
    return { day: today.day + ahead, n: 1 };
  }
  return undefined;
}

// ------------------------------------------------------------------ quantities

const UNIVERSAL = new Set(['g', 'kg', 'mg', 'l', 'ml', 'cl', 'dl', 'x', '×']);
const NUMBER = /^(\d+(?:[.,]\d+)?|\d+\/\d+|[½¼¾⅓])$/;
/** A number with a unit written to it: 2kg, 500g, 3x, 3×, x3. */
const JOINED = /^(?:(\d+(?:[.,]\d+)?)(\p{L}{1,5}|×)|([x×])(\d+))$/u;

function isUnit(s: string, p: Prepared | undefined): boolean {
  const l = lower(s).replace(/\.$/, '');
  return UNIVERSAL.has(l) || !!p?.units.has(l);
}

/** A quantity at tokens i (and i + 1): "2 kg", "2kg", "3", "3×", "x3". */
function quantityAt(toks: string[], i: number, p: Prepared | undefined): { q: string; n: number } | undefined {
  const tok = toks[i]!;
  const j = JOINED.exec(tok);
  if (j) {
    if (j[3]) return { q: tok, n: 1 };
    if (isUnit(j[2]!, p)) return { q: tok, n: 1 };
    return undefined;
  }
  if (!NUMBER.test(tok)) return undefined;
  const next = toks[i + 1];
  if (next && isUnit(next, p)) return { q: `${tok} ${next}`, n: 2 };
  return { q: tok, n: 1 };
}

// ------------------------------------------------------------------ reading

export interface Person {
  id: string;
  name: string;
}

/** The person "@amy" names: the one whose name, or first name, begins so; none when several do. */
function personFor(tok: string, people: Person[]): Person | undefined {
  const q = fold(tok.slice(1).replace(/[,.;:!?]+$/, ''));
  if (!q) return undefined;
  const whole = people.filter((p) => fold(p.name).replace(/\s+/g, '') === q);
  if (whole.length === 1) return whole[0];
  const first = people.filter((p) => fold(p.name).split(/\s+/)[0]!.startsWith(q));
  return first.length === 1 ? first[0] : undefined;
}

/** The calendar's mode: how long it lasts at tokens i (and i + 1), "1 h", "1,5 h", "90 min", "2h"; at most a week. */
function lengthAt(toks: string[], i: number, p: Prepared): { minutes: number; n: number } | undefined {
  const l = p.words.lengths;
  if (!l) return undefined;
  const tok = lower(toks[i]!);
  let num: string | undefined;
  let unit: string | undefined;
  let n = 1;
  const joined = /^(\d+(?:[.,]\d+)?)(\p{L}+)$/u.exec(tok);
  if (joined) [num, unit] = [joined[1], joined[2]];
  else if (/^\d+(?:[.,]\d+)?$/.test(tok) && toks[i + 1]) [num, unit, n] = [tok, lower(toks[i + 1]!).replace(/\.$/, ''), 2];
  if (!num || !unit) return undefined;
  const value = Number(num.replace(',', '.'));
  const per = l.hours.split(' ').includes(unit) ? 60 : l.minutes.split(' ').includes(unit) ? 1 : 0;
  const minutes = Math.round(value * per);
  return per && minutes >= 1 && minutes <= MAX_LENGTH ? { minutes, n } : undefined;
}

/** The calendar's mode: how it repeats at token i: "weekly", "every 2 weeks", "every Monday". */
function repeatAt(toks: string[], i: number, p: Prepared): { repeat: NonNullable<Reading['repeat']>; n: number } | undefined {
  const r = p.words.repeat;
  if (!r) return undefined;
  const of = (list: string) => list.split(' ').map(fold);
  const f = fold(toks[i]!);
  const once: [Freq, string][] = [
    ['DAILY', r.daily],
    ['WEEKLY', r.weekly],
    ['MONTHLY', r.monthly],
    ['YEARLY', r.yearly],
  ];
  for (const [freq, list] of once) if (of(list).includes(f)) return { repeat: { freq, every: 1, days: [] }, n: 1 };
  const n = entryAt(toks, i, r.every);
  if (!n || !toks[i + n]) return undefined;
  const units: [Freq, string][] = [
    ['DAILY', r.days],
    ['WEEKLY', r.weeks],
    ['MONTHLY', r.months],
    ['YEARLY', r.years],
  ];
  const unitAt = (j: number) => (toks[j] ? units.find(([, list]) => of(list).includes(fold(toks[j]!)))?.[0] : undefined);
  const count = /^\d{1,2}$/.test(toks[i + n]!) ? Number(toks[i + n]) : 0;
  if (count >= 1) {
    const freq = unitAt(i + n + 1);
    return freq ? { repeat: { freq, every: count, days: [] }, n: n + 2 } : undefined;
  }
  const freq = unitAt(i + n);
  if (freq) return { repeat: { freq, every: 1, days: [] }, n: n + 1 };
  const wd = weekdayAt(toks, i + n, p, true);
  return wd >= 0 ? { repeat: { freq: 'WEEKLY', every: 1, days: [RRULE_DAYS[wd]!] }, n: n + 1 } : undefined;
}

/** The longest an event the calendar's mode reads lasts, in minutes: a week. */
export const MAX_LENGTH = 7 * 24 * 60;
const RRULE_DAYS = ['MO', 'TU', 'WE', 'TH', 'FR', 'SA', 'SU'];

/**
 * Reads a text: its quantity, its due date or time and its person, unless
 * kept as words. In the calendar's mode (`calendar`) it reads everyone named
 * with "@", a day by its first letters too ("Fri", "Fr 17:00"), how the
 * event repeats ("weekly", "every 2 weeks", "every Monday", which also gives
 * its day) and how long it lasts ("1 h"), and no quantity. A length written
 * like an hour of the day ("1h", or "2 h" where "h" follows hours) is a
 * length only beside a time written with minutes ("17:00 1h").
 */
export function read(input: string, opts: { words?: Prepared; people?: Person[]; kept?: Kept; now?: number; calendar?: boolean } = {}): Reading {
  const p = opts.words;
  const kept = opts.kept ?? {};
  const cal = !!opts.calendar;
  const toks = input.trim().split(/\s+/).filter(Boolean);
  const used = new Array<boolean>(toks.length).fill(false);
  const out: Reading = { text: '' };
  const today = todayHere(opts.now ?? Date.now());
  // @person; in the calendar's mode everyone named.
  if (!kept.person) {
    if (cal) {
      const found: { id: string; name: string }[] = [];
      toks.forEach((x, i) => {
        const who = x.startsWith('@') && x.length > 1 ? personFor(x, opts.people ?? []) : undefined;
        if (!who) return;
        used[i] = true;
        if (!found.some((f) => f.id === who.id)) found.push({ id: who.id, name: who.name });
      });
      if (found.length) out.people = found;
    } else {
      const i = toks.findIndex((x) => x.startsWith('@') && x.length > 1);
      const who = i >= 0 ? personFor(toks[i]!, opts.people ?? []) : undefined;
      if (who) {
        out.person = { id: who.id, name: who.name };
        used[i] = true;
      }
    }
  }
  // The calendar's repeat ("every Monday" before Monday reads as a day), and a length no time could be.
  if (cal && p) {
    if (!kept.repeat)
      for (let i = 0; i < toks.length && !out.repeat; i++) {
        if (used[i]) continue;
        const r = repeatAt(toks, i, p);
        if (!r) continue;
        out.repeat = r.repeat;
        for (let k = 0; k < r.n; k++) used[i + k] = true;
      }
    if (!kept.minutes) {
      const clock = toks.some((x, i) => !used[i] && /^\d{1,2}[:.]\d{2}$/.test(x));
      for (let i = 0; i < toks.length && out.minutes === undefined; i++) {
        if (used[i] || (!clock && timeAt(toks, i, p))) continue;
        const l = lengthAt(toks, i, p);
        if (!l || (l.n === 2 && used[i + 1])) continue;
        out.minutes = l.minutes;
        for (let k = 0; k < l.n; k++) used[i + k] = true;
      }
    }
  }
  // A day and a time, anywhere, with a word before either ("at", "on").
  if (!kept.due) {
    let day: number | undefined;
    let at: string | undefined;
    let loose: { at: string; i: number } | undefined;
    for (let i = 0; i < toks.length; i++) {
      if (used[i]) continue;
      if (day === undefined) {
        const d = dayAt(toks, i, p, today, cal);
        if (d) {
          day = d.day;
          for (let k = 0; k < d.n; k++) used[i + k] = true;
          if (i > 0 && !used[i - 1] && p?.before.has(lower(toks[i - 1]!))) used[i - 1] = true;
          i += d.n - 1;
          continue;
        }
      }
      if (at === undefined) {
        const t = timeAt(toks, i, p);
        if (t && t.n < 0) {
          loose = { at: t.at, i };
          continue;
        }
        if (t) {
          at = t.at;
          for (let k = 0; k < t.n; k++) used[i + k] = true;
          if (i > 0 && !used[i - 1] && p?.before.has(lower(toks[i - 1]!))) used[i - 1] = true;
          i += t.n - 1;
        }
      }
    }
    // "17.00" counts beside a day or after "at".
    if (at === undefined && loose && (day !== undefined || (loose.i > 0 && p?.before.has(lower(toks[loose.i - 1]!))))) {
      at = loose.at;
      used[loose.i] = true;
      if (loose.i > 0 && p?.before.has(lower(toks[loose.i - 1]!))) used[loose.i - 1] = true;
    }
    // "every Monday" without a day: the next Monday.
    const byDay = out.repeat?.days[0];
    if (day === undefined && byDay) day = today.day + ((RRULE_DAYS.indexOf(byDay) - today.weekday + 7) % 7);
    if (day !== undefined || at !== undefined) {
      if (day === undefined) {
        // A time alone: today, or tomorrow once it has passed.
        const [h, m] = at!.split(':').map(Number);
        const tz = formatPrefs.value.timeZone || undefined;
        const nowHm = new Intl.DateTimeFormat('en-GB', { timeZone: tz, hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).format(new Date(opts.now ?? Date.now()));
        const [nh, nm] = nowHm.split(':').map(Number);
        day = h! * 60 + m! > nh! * 60 + nm! ? today.day : today.day + 1;
      }
      out.due = { day: isoDay(day), ...(at ? { at } : {}) };
    }
  }
  // The calendar's length beside a time: "17:00 1h".
  if (cal && p && !kept.minutes && out.minutes === undefined)
    for (let i = 0; i < toks.length && out.minutes === undefined; i++) {
      const l = used[i] ? undefined : lengthAt(toks, i, p);
      if (!l || (l.n === 2 && used[i + 1])) continue;
      out.minutes = l.minutes;
      for (let k = 0; k < l.n; k++) used[i + k] = true;
    }
  // The quantity: first, else last; none in the calendar's mode.
  if (!kept.quantity && !cal) {
    const free = toks.map((_, i) => i).filter((i) => !used[i]);
    const first = free[0];
    const tryAt = (i: number | undefined) => {
      if (i === undefined) return false;
      const q = quantityAt(toks, i, p);
      if (!q || (q.n === 2 && used[i + 1])) return false;
      out.quantity = q.q;
      for (let k = 0; k < q.n; k++) used[i + k] = true;
      return true;
    };
    if (!tryAt(first) && free.length > 1) {
      const last = free[free.length - 1]!;
      const before = free[free.length - 2]!;
      // "milk 2 l": the number before a unit at the end, else the last token.
      if (!(before === last - 1 && isUnit(toks[last]!, p) && tryAt(before))) tryAt(last);
    }
  }
  const text = toks.filter((_, i) => !used[i]).join(' ');
  // Nothing left of the item: the words are its text.
  if (!text) return { text: toks.join(' ') };
  out.text = text;
  return out;
}

/** A due date or time as the API takes it: a date, or the instant of a time in this browser's zone. */
export function dueValue(d: Reading['due']): string | undefined {
  if (!d) return undefined;
  return d.at ? new Date(`${d.day}T${d.at}`).toISOString() : d.day;
}

/** A quantity's count, when it starts with a whole number below 100: "2 kg" → 2. */
export function countOf(q: string | undefined): number | undefined {
  const m = /^(\d{1,2})(?!\d|[.,]\d)/.exec((q ?? '').trim());
  return m ? Number(m[1]) : undefined;
}

/** A quantity with its count changed by one; none below 1. */
export function stepped(q: string | undefined, by: 1 | -1, format: (n: number) => string): string | undefined {
  const s = (q ?? '').trim();
  const n = countOf(s);
  if (!s) return by > 0 ? format(2) : undefined;
  if (n === undefined) return s;
  const next = n + by;
  if (next < 1) return undefined;
  return format(next) + s.slice(String(n).length);
}
