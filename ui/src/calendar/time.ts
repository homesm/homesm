// Days and times of the Calendar tab, in the home's time zone (never the
// browser's), or the device's while a person who chose "When I am away, show
// times where I am" is away (showIn): a day is written 2026-11-25, an instant
// is milliseconds. A day lasts from its midnight to the next, 23 or 25 hours
// on the days summer time begins or ends. The first day of the week comes from
// the region (Intl.Locale's getWeekInfo(), the older weekInfo, else a short
// list of regions that start on Sunday or Saturday), unless the person chose
// one; week numbers are ISO 8601's.
import { dateLocale, formatLocale, formatPrefs } from '../text/format';
import { addDays, daysBetween } from '../lists/todo/words';

export { addDays, daysBetween };

const pad = (n: number) => String(n).padStart(2, '0');
/** The home's zone, or the browser's while it is not known. */
export const homeZone = () => formatPrefs.value.timeZone || Intl.DateTimeFormat().resolvedOptions().timeZone;
let away = '';
/** The tab shows its times in another zone than the home's (the device's), or again in the home's (''). */
export const showIn = (z: string) => void (away = z);
/** The zone the tab's days and times are in. */
export const zone = () => away || homeZone();
/** Today in that zone. */
export const today = () => dayOf(Date.now());

const clocks = new Map<string, Intl.DateTimeFormat>();
/** A time of day on the person's clock, else in the region's 12 or 24 hours, in the zone shown or another. */
export function clock(at: number | string, tz = zone()): string {
  const key = `${dateLocale()} ${tz}`;
  let f = clocks.get(key);
  if (!f) clocks.set(key, (f = new Intl.DateTimeFormat(dateLocale(), { timeStyle: 'short', timeZone: tz })));
  return f.format(new Date(at));
}

const parts = new Map<string, Intl.DateTimeFormat>();
function wall(at: number, tz: string): number[] {
  let f = parts.get(tz);
  if (!f) {
    f = new Intl.DateTimeFormat('en-US', { timeZone: tz, year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', second: 'numeric', hourCycle: 'h23' });
    parts.set(tz, f);
  }
  const p = Object.fromEntries(f.formatToParts(new Date(at)).map((x) => [x.type, Number(x.value)])) as Record<string, number>;
  return [p.year!, p.month!, p.day!, p.hour! % 24, p.minute!, p.second!];
}

/** How far the zone's clock is ahead of UTC at an instant, in ms. */
function offset(at: number, tz: string): number {
  const [y, mo, d, h, mi, s] = wall(at, tz);
  return Date.UTC(y!, mo! - 1, d!, h!, mi!, s!) - Math.floor(at / 1000) * 1000;
}

/** The home's day an instant is in. */
export const dayOf = (at: number | string, tz = zone()) => {
  const [y, mo, d] = wall(typeof at === 'string' ? Date.parse(at) : at, tz);
  return `${y}-${pad(mo!)}-${pad(d!)}`;
};

/** Minutes since the home's midnight at an instant (0 to 1439). */
export function minuteOf(at: number, tz = zone()): number {
  const [, , , h, mi] = wall(at, tz);
  return h! * 60 + mi!;
}

/** The instant a wall time of a day has in a zone (the home's); a time summer time skips is the one an hour later. */
export function instant(day: string, minutes = 0, tz = zone()): number {
  const guess = Date.UTC(Number(day.slice(0, 4)), Number(day.slice(5, 7)) - 1, Number(day.slice(8, 10)), 0, minutes);
  const o1 = offset(guess, tz);
  const o2 = offset(guess - o1, tz);
  if (o1 === o2) return guess - o1;
  // Near a change: the offset that holds at its own result, else (a skipped hour) the hour after.
  return offset(guess - o2, tz) === o2 ? guess - o2 : guess - Math.min(o1, o2);
}

/** The home's midnight starting a day. */
export const startOf = (day: string, tz = zone()) => instant(day, 0, tz);

/** "17:30" for minutes of the day. */
export const hhmm = (m: number) => `${pad(Math.floor(m / 60) % 24)}:${pad(m % 60)}`;
/** Minutes of the day from "17:30". */
export const minutesOf = (s: string) => {
  const [h, m] = s.split(':').map(Number);
  return (h ?? 0) * 60 + (m ?? 0);
};

/** The weekday of a day, 0 for Monday. */
export const weekdayOf = (day: string) => (new Date(`${day}T12:00:00Z`).getUTCDay() + 6) % 7;

const KEYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const;
export type DayKey = (typeof KEYS)[number];
export const DAY_KEYS = KEYS;

/** Regions whose week starts on Sunday, and on Saturday, for browsers that cannot say (CLDR's weekData). */
const SUNDAY = new Set('AG AS BD BR BS BT BW BZ CA CN CO DM DO ET GT GU HK HN ID IL IN JM JP KE KH KR LA MH MM MO MT MX MZ NI NP PA PE PH PK PR PT PY SA SG SV TH TT TW UM US VE VI WS YE ZA ZW'.split(' '));
const SATURDAY = new Set('AE AF BH DJ DZ EG IQ IR JO KW LY OM QA SD SY'.split(' '));

/** The first day of the week, 0 for Monday: the person's choice, else the region's. */
export const firstDay = () => (formatPrefs.value.firstDay ? KEYS.indexOf(formatPrefs.value.firstDay) : regionFirstDay());

/** The region's first day of the week. */
export function regionFirstDay(): number {
  try {
    const l = new Intl.Locale(formatLocale()) as Intl.Locale & { getWeekInfo?: () => { firstDay: number }; weekInfo?: { firstDay: number } };
    const info = l.getWeekInfo?.() ?? l.weekInfo;
    if (info?.firstDay) return info.firstDay - 1;
    const region = l.maximize().region ?? '';
    if (SUNDAY.has(region)) return 6;
    if (SATURDAY.has(region)) return 5;
  } catch {
    /* an unknown locale: Monday */
  }
  return 0;
}

/** The first day of the week a day is in. */
export const weekStart = (day: string, first: number) => addDays(day, -((weekdayOf(day) - first + 7) % 7));

/** The ISO 8601 week number of a day. */
export function isoWeek(day: string): number {
  const thursday = addDays(day, 3 - weekdayOf(day));
  const jan1 = `${thursday.slice(0, 4)}-01-01`;
  return Math.floor(daysBetween(jan1, thursday) / 7) + 1;
}

/** The ISO week the days shown are in: that of the middle one, so a week that starts on Sunday is named after its Monday's. */
export const weekOfDays = (days: string[]) => isoWeek(days[Math.floor((days.length - 1) / 2)] ?? today());

/** The first of a day's month, and the number of days in that month. */
export const monthStart = (day: string) => `${day.slice(0, 7)}-01`;
export function monthDays(day: string): number {
  const y = Number(day.slice(0, 4));
  const m = Number(day.slice(5, 7));
  return new Date(Date.UTC(y, m, 0)).getUTCDate();
}
/** A day moved by whole months, kept within the month it lands in. */
export function addMonths(day: string, n: number): string {
  const y = Number(day.slice(0, 4));
  const m = Number(day.slice(5, 7)) - 1 + n;
  const first = new Date(Date.UTC(y, m, 1)).toISOString().slice(0, 10);
  return `${first.slice(0, 8)}${pad(Math.min(Number(day.slice(8, 10)), monthDays(first)))}`;
}

/** An item's days in the home: the first and the last it touches (a whole-day item's own dates). */
export function itemDays(it: { starts: string; ends: string; all_day: boolean }): [string, string] {
  if (it.all_day) return [it.starts.slice(0, 10), (it.ends || it.starts).slice(0, 10)];
  const s = Date.parse(it.starts);
  const e = Math.max(s, Date.parse(it.ends) - 1);
  return [dayOf(s), dayOf(e)];
}

/** The days a month grid shows: whole weeks from the one the month starts in, six of them. */
export function monthGrid(date: string, first: number): string[] {
  const m = monthStart(date);
  const start = addDays(m, -((weekdayOf(m) - first + 7) % 7));
  return Array.from({ length: 42 }, (_, i) => addDays(start, i));
}
