// The Energy page's periods (docs/development/ui.md, "Energy"): today, the
// week (Monday to Sunday, as the core counts it), the month and the year in
// the home's time zone, each the one holding now or one before it, the
// electricity billing cycle, and a chosen period of whole days. A period
// before now is named by a day in it (`anchor`, 2026-11-25), asked of
// `GET /energy` as an instant at that day's noon (`at`), and stepped back
// and forth a period at a time, never past the one holding now; a day with
// its morning's solar forecast, a year by month. A billing cycle is the
// core's: it is named and stepped by the dates of its answer (`from`,
// `to`), so the billing day's rule lives in the core alone. Pure sums and
// words, no drawing.
import type { EnergyQuery } from '../api/client';
import { addDays, addMonths, dayOf, homeZone, instant, monthStart, weekStart } from '../calendar/time';
import { clockDate, textLocale } from '../text/format';
import { t } from '../text/t';
import { chosenQuery } from '../pages/energyParts';

/** The periods the page offers: the five the core names, and two dates of one's own. */
export type Period = 'day' | 'week' | 'month' | 'year' | 'billing' | 'chosen';
/** The periods the page steps back and forth by the calendar (all but a billing cycle and a chosen one). */
export type Stepped = Exclude<Period, 'chosen' | 'billing'>;
/** What the period is compared with: the period before, or the same dates a year before. */
export type Compare = NonNullable<EnergyQuery['compare']>;

/** The first day of the period of its kind that holds `day`: the day, its Monday, the 1st of its month, 1 January. */
export function periodStart(kind: Stepped, day: string): string {
  if (kind === 'week') return weekStart(day, 0);
  if (kind === 'month') return monthStart(day);
  if (kind === 'year') return `${day.slice(0, 4)}-01-01`;
  return day;
}

/** A day in the period `by` periods after (before, below zero) the one holding `day`. */
export function stepped(kind: Stepped, day: string, by: number): string {
  const first = periodStart(kind, day);
  if (kind === 'day') return addDays(first, by);
  if (kind === 'week') return addDays(first, 7 * by);
  return addMonths(first, kind === 'month' ? by : 12 * by);
}

/** Whether `anchor` names the period holding now (no anchor: it does). */
export function holdsNow(kind: Stepped, anchor: string | null, now = Date.now(), tz = homeZone()): boolean {
  return !anchor || periodStart(kind, anchor) === periodStart(kind, dayOf(now, tz));
}

/**
 * What is asked of `GET /energy`: the period, with an instant in it when it is one before now, a year by month, for a day the
 * morning's solar forecast (`include=forecast`, which the core answers for one day only), and what it is compared with; null for
 * chosen days that cannot be asked.
 */
export function queryOf(kind: Period, anchor: string | null, from: string, to: string, compare: Compare | null = null, tz = homeZone()): EnergyQuery | null {
  const also = compare ? { compare } : {};
  if (kind === 'chosen') {
    const q = chosenQuery(from, to, tz);
    return q && { ...q, ...also };
  }
  return {
    period: kind,
    ...(anchor ? { at: new Date(instant(anchor, 12 * 60, tz)).toISOString() } : {}),
    ...(kind === 'year' ? { group: 'month' as const } : {}),
    ...(kind === 'day' ? { include: 'forecast' } : {}),
    ...also,
  };
}

/**
 * The period an address names (`/energy?period=week&day=2026-11-16`, as the weekly line's and the monthly letter's "Show
 * me" open the page): its kind and its anchor, null for the one holding now; null when it names none, or one after now.
 */
export function fromSearch(search: string, now = Date.now(), tz = homeZone()): { period: Stepped; anchor: string | null } | null {
  const q = new URLSearchParams(search);
  const kind = q.get('period');
  const day = q.get('day') ?? '';
  if (kind !== 'day' && kind !== 'week' && kind !== 'month' && kind !== 'year') return null;
  if (!/^\d{4}-\d{2}-\d{2}$/.test(day) || periodStart(kind, day) > periodStart(kind, dayOf(now, tz))) return null;
  return { period: kind, anchor: holdsNow(kind, day, now, tz) ? null : day };
}

/** The period one step before or after, as its anchor: null when that is the one holding now; never past it. */
export function step(kind: Stepped, anchor: string | null, by: -1 | 1, now = Date.now(), tz = homeZone()): string | null {
  const today = dayOf(now, tz);
  const next = stepped(kind, anchor ?? today, by);
  return periodStart(kind, next) >= periodStart(kind, today) ? null : next;
}

/**
 * The billing cycle one step before or after the one shown (its answer's `from` and `to`), as its anchor: the day before its
 * start, or the day it ends on, which starts the next; null when that is the cycle holding now, `held` (the last answer whose
 * cycle held now), while it still does. Once `held` has ended, the next cycle is asked by its day, as any before now.
 */
export function billingStep(shown: { from: string; to: string }, by: -1 | 1, held: { from: string; to: string } | null, now = Date.now(), tz = homeZone()): string | null {
  if (by < 0) return addDays(dayOf(shown.from, tz), -1);
  return held && now < Date.parse(held.to) && Date.parse(shown.to) >= Date.parse(held.from) ? null : dayOf(shown.to, tz);
}

const formats = new Map<string, Intl.DateTimeFormat>();
const format = (tz: string, o: Intl.DateTimeFormatOptions) => {
  const key = `${textLocale()}|${tz}|${JSON.stringify(o)}`;
  let f = formats.get(key);
  if (!f) formats.set(key, (f = new Intl.DateTimeFormat(textLocale(), { ...o, timeZone: tz })));
  return f;
};
const words = (at: number, tz: string, o: Intl.DateTimeFormatOptions) => format(tz, o).format(at);
const thisYear = (at: number, now: number, tz: string) => dayOf(at, tz).slice(0, 4) === dayOf(now, tz).slice(0, 4);

/** Which period one before now is, in words: "Tuesday 25 November", "Week of 23 Nov", "November 2026", "2026"; the year where it is not this one. */
export function periodLine(kind: Stepped, anchor: string, now = Date.now(), tz = homeZone()): string {
  const first = periodStart(kind, anchor);
  const at = instant(first, 12 * 60, tz);
  const year = !thisYear(at, now, tz);
  if (kind === 'day') return clockDate(at, 'long', year);
  if (kind === 'week') return t('energy.week_of', { date: words(at, tz, year ? { day: 'numeric', month: 'short', year: 'numeric' } : { day: 'numeric', month: 'short' }) });
  if (kind === 'month') return words(at, tz, { month: 'long', year: 'numeric' });
  return first.slice(0, 4);
}

/**
 * A billing cycle by its first and last days, from its answer's `from` and `to` (the next cycle's first midnight): "15 Nov – 14 Dec",
 * "31 Jan – 27 Feb"; the years where either day is not in this one.
 */
export function billingLine(from: string, to: string, now = Date.now(), tz = homeZone()): string {
  const first = instant(dayOf(from, tz), 12 * 60, tz);
  const last = instant(addDays(dayOf(to, tz), -1), 12 * 60, tz);
  const year = !thisYear(first, now, tz) || !thisYear(last, now, tz);
  return format(tz, year ? { day: 'numeric', month: 'short', year: 'numeric' } : { day: 'numeric', month: 'short' }).formatRange(first, last);
}
