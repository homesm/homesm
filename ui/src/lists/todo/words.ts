// What to-do lists and chores say, in the person's language and local
// formats, worked out in the browser: a due date in words ("today",
// "Friday", "3 days ago", with its time), a repeat as a sentence ("Every
// Monday", "2 weeks after it was done") and the rule the sheet builds, the
// addresses in a note; and the day's sums: what is done today, a person's
// chores for the day, Today and Mine.
import { useEffect, useState } from 'preact/hooks';
import { calendarDay, dayAhead, formatPrefs, list, midnight, relativeDays, time, weekday } from '../../text/format';
import { t } from '../../text/t';
import type { Item } from '../api';

export type Repeat = NonNullable<Item['repeat']>;
export type Part = NonNullable<Item['part']>;
export const PARTS: Part[] = ['morning', 'afternoon', 'evening'];

/** A day of the home's time zone as 2026-11-08, today when no instant is given. */
export function today(at = Date.now()): string {
  const tz = formatPrefs.value.timeZone || undefined;
  return new Intl.DateTimeFormat('en-CA', { timeZone: tz, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date(at));
}

/** The home's day a due value falls on: its date, or the day of its instant. */
export const dayOf = (due: string) => (due.length === 10 ? due : today(Date.parse(due)));

const utcDay = (d: string) => Date.UTC(Number(d.slice(0, 4)), Number(d.slice(5, 7)) - 1, Number(d.slice(8, 10)));
/** Days from one day to another, both 2026-11-08. */
export const daysBetween = (from: string, to: string) => Math.round((utcDay(to) - utcDay(from)) / 86400_000);
/** A day moved by some days. */
export function addDays(day: string, n: number): string {
  return new Date(utcDay(day) + n * 86400_000).toISOString().slice(0, 10);
}

const cap = (s: string) => (s ? s.charAt(0).toLocaleUpperCase() + s.slice(1) : s);

/** A due date or time in words, starting with a capital: "Today", "Tomorrow", "Friday", "3 days ago", "16 Nov 2026"; with its time when it has one. */
export function dueWords(due: string): string {
  const day = dayOf(due);
  const n = daysBetween(today(), day);
  const words = cap(n >= -6 && n <= 1 ? relativeDays(n) : n > 1 && n < 7 ? dayAhead(day) : calendarDay(day));
  return due.length === 10 ? words : t('todo.day_time', { day: words, time: time(due) });
}

/** Whether its day has passed (a date) or its time has (an instant). */
export const isLate = (due: string) => (due.length === 10 ? due < today() : Date.parse(due) <= Date.now());
/** Whether it is due today or before. */
export const isDueToday = (due: string) => dayOf(due) <= today();

/** Weekdays as an RRULE writes them, Monday first, as `weekday()` counts. */
export const WEEKDAYS = ['MO', 'TU', 'WE', 'TH', 'FR', 'SA', 'SU'] as const;
export type Weekday = (typeof WEEKDAYS)[number];
const UNITS = { DAILY: 'days', WEEKLY: 'weeks', MONTHLY: 'months', YEARLY: 'years' } as const;
const ONCE = { DAILY: 'daily', WEEKLY: 'weekly', MONTHLY: 'monthly', YEARLY: 'yearly' } as const;
export type Freq = keyof typeof UNITS;

/** A rule as the sheet edits it; `own` for one it does not (it is kept as it is). */
export interface Rule {
  freq: Freq;
  every: number;
  days: Weekday[];
  after: boolean;
  own?: boolean;
  until?: string;
}

/** Reads a repeat into what the sheet edits. */
export function readRule(r: Repeat): Rule {
  const parts = new Map(
    r.rule
      .split(';')
      .map((p) => p.split('='))
      .filter((x) => x.length === 2)
      .map(([k, v]) => [k!.trim().toUpperCase(), v!.trim().toUpperCase()]),
  );
  const freq = parts.get('FREQ') as Freq | undefined;
  const every = Math.max(1, Number(parts.get('INTERVAL') ?? 1) || 1);
  const days = (parts.get('BYDAY') ?? '').split(',').filter(Boolean) as Weekday[];
  const own = !freq || !(freq in UNITS) || [...parts.keys()].some((k) => !['FREQ', 'INTERVAL', 'BYDAY', 'UNTIL', 'WKST'].includes(k)) || days.some((d) => !WEEKDAYS.includes(d)) || (days.length > 0 && freq !== 'WEEKLY');
  const u = parts.get('UNTIL');
  // A UTC date-time (a timed event's) is the home's day it falls on.
  const utc = u && /^\d{8}T\d{6}Z$/.test(u) ? Date.UTC(+u.slice(0, 4), +u.slice(4, 6) - 1, +u.slice(6, 8), +u.slice(9, 11), +u.slice(11, 13), +u.slice(13, 15)) : undefined;
  const until = utc !== undefined ? today(utc) : u ? `${u.slice(0, 4)}-${u.slice(4, 6)}-${u.slice(6, 8)}` : undefined;
  return { freq: freq && freq in UNITS ? freq : 'DAILY', every, days, after: !!r.after_done, own, until };
}

/** An instant as RFC 5545 writes one in UTC: 20261124T225959Z. */
const utcStamp = (at: number) => new Date(at).toISOString().replace(/[-:]/g, '').replace(/\.\d{3}/, '');

/**
 * The rule as the hub keeps it. For a calendar's timed event `endOf` gives
 * the instant its last day ends (in the event's zone), and UNTIL is written
 * as that instant in UTC, as RFC 5545 asks of a rule whose start has a time.
 */
export function writeRule(r: Rule, endOf?: (day: string) => number): Repeat {
  const parts = [`FREQ=${r.freq}`];
  if (r.every > 1) parts.push(`INTERVAL=${r.every}`);
  if (!r.after && r.freq === 'WEEKLY' && r.days.length) parts.push(`BYDAY=${WEEKDAYS.filter((d) => r.days.includes(d)).join(',')}`);
  if (!r.after && r.until) parts.push(`UNTIL=${endOf ? utcStamp(endOf(r.until)) : r.until.replace(/-/g, '')}`);
  return { rule: parts.join(';'), after_done: r.after };
}

/** A repeat as a sentence: "Every Monday and Thursday", "Every 3 months", "2 weeks after it was done". */
export function repeatWords(r: Repeat): string {
  const x = readRule(r);
  if (x.own) return t('todo.rep.own');
  const count = x.every;
  let s: string;
  const days = () => list(WEEKDAYS.flatMap((d, i) => (x.days.includes(d) ? [weekday(i, 'long')] : [])));
  // Once a day, week, month or year has words of its own.
  if (x.after) s = t(`todo.rep.after.${UNITS[x.freq]}`, { count });
  else if (x.freq === 'WEEKLY' && x.days.length) s = count === 1 ? t('todo.rep.weekly_days', { days: days() }) : t('todo.rep.weekly_on', { count, days: days() });
  else if (count === 1) s = t(`todo.repeat.${ONCE[x.freq]}`);
  else s = t(`todo.rep.every.${UNITS[x.freq]}`, { count });
  return x.until && !x.after ? t('todo.rep.until', { repeat: s, date: calendarDay(x.until) }) : s;
}

/** The first due date a rule by the calendar gives from today: today, or the next of its weekdays. */
export function firstDay(r: Rule, from = today()): string {
  if (r.freq !== 'WEEKLY' || !r.days.length) return from;
  for (let i = 0; i < 7; i++) {
    const d = addDays(from, i);
    const wd = (new Date(utcDay(d)).getUTCDay() + 6) % 7;
    if (r.days.includes(WEEKDAYS[wd]!)) return d;
  }
  return from;
}

/** The addresses in a note, as links that open. */
export function linksIn(note: string): string[] {
  return [...new Set([...note.matchAll(/https?:\/\/[^\s<>"']+/gi)].map((m) => m[0].replace(/[.,;:!?)\]]+$/, '')))];
}

// ------------------------------------------------------------------ the day

/** Whether it was done today: ticked off today, or repeating, last done today, its next time later. */
export function doneToday(it: Item, day = today()): boolean {
  if (!it.done_at || today(Date.parse(it.done_at)) !== day) return false;
  return it.done || (!!it.repeat && !!it.due && dayOf(it.due) > day);
}

/** Whether a chore is one of today's: to do and due by today or without a date, or done today. */
export function forToday(it: Item, day = today()): boolean {
  if (doneToday(it, day)) return true;
  return !it.done && (!it.due || dayOf(it.due) <= day);
}

/** For several people: each ticks their own share. */
export const isEach = (it: Item) => (it.for?.length ?? 0) >= 2;

/** Whether a person's part of it is done: the whole item done today, or their share ticked off. */
export const doneFor = (it: Item, person: string, day = today()) => doneToday(it, day) || it.done || !!it.shares?.some((s) => s.person === person);

/** A person's chores of the day: the items for them, and how many of those they have done. */
export function choresOf(items: Item[], person: string, day = today()): { all: number; done: number } {
  const mine = items.filter((it) => it.for?.includes(person) && forToday(it, day));
  return { all: mine.length, done: mine.filter((it) => doneFor(it, person, day)).length };
}

/** The people today's chores are for, in the order they first come. */
export function choresPeople(items: Item[], day = today()): string[] {
  const out: string[] = [];
  for (const it of items) if (forToday(it, day)) for (const p of it.for ?? []) if (!out.includes(p)) out.push(p);
  return out;
}

/** Whether a person has ticked off their share of an item for several people. */
const shareDone = (it: Item, person: string | undefined) => !!person && !!it.shares?.some((s) => s.person === person);
/** Whether an item is in a person's Today: to do and due by the end of today, unless they have done their share. */
export const inToday = (it: Item, person?: string) => !it.done && !!it.due && isDueToday(it.due) && !shareDone(it, person);
/** More options: whether an item is shown by now; one kept out of sight until some days before its date is not, before then. */
export function shownBy(it: Item, day = today()): boolean {
  if (!it.due || !it.show_before || it.done) return true;
  return daysBetween(day, dayOf(it.due)) <= it.show_before;
}
/** Whether an item is in a person's Mine: to do, for them, their share not ticked off, and shown by now. */
export const inMine = (it: Item, person: string | undefined) => !it.done && !!person && !!it.for?.includes(person) && !shareDone(it, person) && shownBy(it);

/** Draws again when the home's day changes, at its midnight. */
export function useDay(): string {
  const [day, setDay] = useState(today);
  useEffect(() => {
    let at = midnight(Date.now() + 86400_000);
    if (at <= Date.now()) at = Date.now() + 3600_000;
    const id = setTimeout(() => setDay(today()), Math.min(at - Date.now() + 1000, 2 ** 31 - 1));
    return () => clearTimeout(id);
  }, [day]);
  return day;
}
