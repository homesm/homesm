// What the charts share (Chart.tsx, the energy views, the home's energy
// card): the value axis's ticks in the unit it names, time ticks in the
// home's time zone, right across clock changes (the calendar's zone sums,
// calendar/time.ts), the periods of hour, day and month bars, series stacked
// above and below zero, and a period in words. Pure sums, no drawing.
import { addDays, addMonths, dayOf, daysBetween, firstDay, homeZone, instant, minuteOf, monthStart, startOf, weekStart, weekdayOf } from '../calendar/time';
import { textWidth } from '../kit/textWidth';
import { convert, date, dateTime, displayUnit, dateLocale, num, time, unitSymbol, unitTable } from '../text/format';

export const HOUR = 3600e3;
export const DAY = 86400e3;

/** Round values for a value axis, about `count` of them, from `min` to `max`. */
export function niceTicks(min: number, max: number, count = 4): number[] {
  if (!Number.isFinite(min) || !Number.isFinite(max)) return [];
  if (min === max) {
    min -= 1;
    max += 1;
  }
  const span = max - min;
  const step0 = span / count;
  const mag = Math.pow(10, Math.floor(Math.log10(step0)));
  const norm = step0 / mag;
  const step = (norm < 1.5 ? 1 : norm < 3 ? 2 : norm < 7 ? 5 : 10) * mag;
  const out: number[] = [];
  for (let v = Math.ceil(min / step) * step; v <= max + 1e-9; v += step) out.push(Math.round(v * 1e6) / 1e6 || 0);
  return out;
}

/** Data sizes by their size, as `bytes()` shows them. */
const DATA = ['byte', 'kilobyte', 'megabyte', 'gigabyte', 'terabyte'];

/** The unit a value axis is in and names: the one its largest value shows in (`displayUnit`), none without a unit. */
export function axisUnit(unit: string | undefined, top: number): string | undefined {
  if (!unit) return undefined;
  if (unit === 'byte') {
    let i = 0;
    for (let v = Math.abs(top); v >= 1000 && i < DATA.length - 1; v /= 1000) i++;
    return unitTable.value[DATA[i]!] ? DATA[i] : unit;
  }
  return displayUnit(unit, top);
}

/** The symbol the axis writes above its values: "kWh", "°C", "%"; empty for a count. */
export const axisSymbol = (shown: string | undefined) => (shown ? unitSymbol(shown) : '');

export interface ValueTick {
  /** Where it stands, in the series' own unit. */
  at: number;
  /** Its number in the unit the axis names. */
  label: string;
}

/** The value axis's ticks from `min` to `max` (the series' unit), round in the unit shown: a Fahrenheit home's chart of a °C value reads 50, 60, 70. */
export function valueTicks(min: number, max: number, unit: string | undefined, shown: string | undefined): ValueTick[] {
  const to = (v: number) => (unit && shown ? convert(v, unit, shown) : v);
  const back = (v: number) => (unit && shown ? convert(v, shown, unit) : v);
  const a = to(min);
  const b = to(max);
  const ticks = niceTicks(Math.min(a, b), Math.max(a, b));
  const step = ticks.length > 1 ? Math.abs(ticks[1]! - ticks[0]!) : 1;
  const digits = Math.max(0, Math.min(3, -Math.floor(Math.log10(step) + 1e-9)));
  return ticks.map((v) => ({ at: back(v), label: num(v, digits) }));
}

export interface TimeTick {
  at: number;
  label: string;
}

const fmts = new Map<string, Intl.DateTimeFormat>();
function fmt(kind: string, tz: string, opts: Intl.DateTimeFormatOptions): Intl.DateTimeFormat {
  const key = `${kind}|${tz}|${dateLocale()}`;
  let f = fmts.get(key);
  if (!f) fmts.set(key, (f = new Intl.DateTimeFormat(dateLocale(), { ...opts, timeZone: tz })));
  return f;
}
const clockLabel = (at: number, tz: string) => fmt('h', tz, { hour: 'numeric', minute: '2-digit' }).format(at);
const dayLabel = (at: number, tz: string) => fmt('d', tz, { weekday: 'short', day: 'numeric' }).format(at);
const monthLabel = (at: number, tz: string, year: boolean) => fmt(year ? 'my' : 'm', tz, year ? { month: 'short', year: 'numeric' } : { month: 'short' }).format(at);

/** Steps between time ticks: hours, then days, then months, the first that gives no more ticks than there is room for. */
const STEPS: { hours?: number; days?: number; months?: number; ms: number }[] = [
  { hours: 1, ms: HOUR },
  { hours: 3, ms: 3 * HOUR },
  { hours: 6, ms: 6 * HOUR },
  { hours: 12, ms: 12 * HOUR },
  { days: 1, ms: DAY },
  { days: 2, ms: 2 * DAY },
  { days: 7, ms: 7 * DAY },
  { days: 14, ms: 14 * DAY },
  { months: 1, ms: 30.44 * DAY },
  { months: 3, ms: 91.3 * DAY },
  { months: 6, ms: 182.6 * DAY },
  { months: 12, ms: 365.25 * DAY },
];

/** The longest a month is, its clock change included: second weeks name no range longer. */
const MONTH_MOST = 31 * DAY + HOUR;

export interface TickOptions {
  /** The zone whose clock the ticks follow: the home's. */
  tz?: string;
  /** The fewest pixels between two ticks: 90, closer for the short names of days. */
  spacing?: number;
  /** No tick finer than a day or a month: the bars' own periods. */
  least?: 'day' | 'month';
}

/**
 * The time axis's ticks from `from` to `to` on a plot `width` px wide, at the
 * home's wall-clock times: every 1, 3, 6 or 12 hours at those hours of the
 * clock, every day, second day, week or second week at midnight (a week on
 * the region's first day, the second weeks counted from the week of 3 January
 * 2000, so they are the same whatever the range; second weeks only over a
 * month at most, as a longer range is named by its months), every 1, 3, 6 or
 * 12 months on the first; the finest step whose ticks stand `spacing` px apart, or the
 * one finer than a step that would name fewer than two. On the days the
 * clocks change, a tick stands where the home's clock shows its time, so
 * 06:00 is 7 or 5 hours after midnight; a time the clocks skip has none.
 */
export function timeTicks(from: number, to: number, width: number, { tz = homeZone(), spacing = 90, least }: TickOptions = {}): TimeTick[] {
  if (!(to > from)) return [];
  const span = to - from;
  // How many steps the plot has room for: a step fits when its ticks stand at least `spacing` apart.
  const room = Math.max(2, width / spacing);
  const steps = STEPS.filter((s) => (least === 'month' ? s.months : least === 'day' ? !s.hours : true)).filter((s) => s.days !== 14 || span <= MONTH_MOST);
  let i = steps.findIndex((s) => span / s.ms <= room);
  if (i < 0) i = steps.length - 1;
  // A step that would name fewer than two periods (a month under one "Nov"):
  // the finer one, with one tick more than room is counted for.
  if (i > 0 && span / steps[i]!.ms < 2 && span / steps[i - 1]!.ms <= Math.floor(room) + 1) i -= 1;
  const step = steps[i]!;
  const out: TimeTick[] = [];
  const last = dayOf(to, tz);
  const add = (at: number, label: string) => {
    if (at >= from && at <= to && !out.some((x) => x.at === at)) out.push({ at, label });
  };
  if (step.hours) {
    for (let day = dayOf(from, tz); day <= last; day = addDays(day, 1)) {
      for (let h = 0; h < 24; h += step.hours) {
        const at = instant(day, h * 60, tz);
        // A time the clocks skip lands an hour later, on a tick of its own or none.
        if (minuteOf(at, tz) !== h * 60) continue;
        // Midnight names its day when the axis holds more than one.
        add(at, h === 0 && span > DAY ? dayLabel(at, tz) : clockLabel(at, tz));
      }
    }
  } else if (step.days) {
    const first = firstDay();
    const weeks = weekStart('2000-01-03', first);
    for (let day = dayOf(from, tz); day <= last; day = addDays(day, 1)) {
      if (step.days === 2 && daysBetween('2000-01-03', day) % 2 !== 0) continue;
      if (step.days! >= 7 && weekdayOf(day) !== first) continue;
      if (step.days === 14 && (daysBetween(weeks, day) / 7) % 2 !== 0) continue;
      add(startOf(day, tz), dayLabel(startOf(day, tz), tz));
    }
  } else {
    const months = step.months!;
    const years = dayOf(from, tz).slice(0, 4) !== last.slice(0, 4);
    for (let day = monthStart(dayOf(from, tz)); day <= last; day = addMonths(day, 1)) {
      const m = Number(day.slice(0, 4)) * 12 + Number(day.slice(5, 7)) - 1;
      if (m % months !== 0) continue;
      add(startOf(day, tz), monthLabel(startOf(day, tz), tz, years && (day.slice(5, 7) === '01' || months === 12)));
    }
  }
  return out.sort((a, b) => a.at - b.at);
}

/** Where a time tick's words stand: centred under the tick, moved in as far as needed to stay whole inside a chart `width` px wide (the last tick at the right edge too). */
export function tickX(x: number, label: string, width: number, size = 11): number {
  const half = textWidth(label, size) / 2;
  return Math.max(half + 1, Math.min(x, width - half - 1));
}

export type PeriodKind = 'hour' | 'day' | 'month';

/** The end of a period that begins at `start`: an hour later, the home's next midnight (23 or 25 hours on the days the clocks change), or the first of the next month. */
export function periodEnd(start: number, kind: PeriodKind, tz = homeZone()): number {
  if (kind === 'hour') return start + HOUR;
  const day = dayOf(start, tz);
  return startOf(kind === 'day' ? addDays(day, 1) : addMonths(monthStart(day), 1), tz);
}

/** Periods one after the other: each ends where the next begins, the last as its kind says. */
export function periodsOf(starts: number[], kind: PeriodKind, tz = homeZone()): { start: number; end: number }[] {
  return starts.map((start, i) => ({ start, end: starts[i + 1] ?? periodEnd(start, kind, tz) }));
}

/** A period in words, for the readout and the table: "November 2026", "25 Nov 2026", or "25 Nov 2026, 14:00–15:00". */
export function periodText(start: number, end: number, tz = homeZone()): string {
  const len = end - start;
  if (len >= 27 * DAY) return fmt('ml', tz, { month: 'long', year: 'numeric' }).format(start);
  if (len >= 23 * HOUR) return date(start);
  if (len > 0) return `${dateTime(start)}–${time(end)}`;
  return dateTime(start);
}

export interface Stacked {
  /** For each series and period, from where to where it is drawn (lower, upper), or null for nothing. */
  segments: ([number, number] | null)[][];
  /** The lowest and highest reach of the stacks, 0 included. */
  min: number;
  max: number;
}

/**
 * Series stacked period by period, in the order given: values above zero
 * upward from zero, each on the one before it, values below zero downward
 * from zero, each under the one before it. Nothing (null, 0) takes no room.
 */
export function stack(series: { values: (number | null | undefined)[] }[], periods: number): Stacked {
  const up = new Array<number>(periods).fill(0);
  const down = new Array<number>(periods).fill(0);
  const segments = series.map((s) =>
    Array.from({ length: periods }, (_, i): [number, number] | null => {
      const v = s.values[i];
      if (typeof v !== 'number' || !Number.isFinite(v) || v === 0) return null;
      if (v > 0) {
        const from = up[i]!;
        up[i] = from + v;
        return [from, up[i]!];
      }
      const from = down[i]!;
      down[i] = from + v;
      return [down[i]!, from];
    }),
  );
  let min = 0;
  let max = 0;
  for (let i = 0; i < periods; i++) {
    min = Math.min(min, down[i]!);
    max = Math.max(max, up[i]!);
  }
  return { segments, min, max };
}
