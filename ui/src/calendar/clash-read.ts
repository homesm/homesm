// Whether a new or changed time clashes with its people's other events, for
// the event's sheet and the typed field, loaded with them: those people's
// items are read for that time (`GET /calendar/items` by `people`, so that
// calendars the set hides count too, each item at the reader's level) and
// checked as the tab checks what it shows (clash.ts). A repeating time is
// checked over its occurrences in the next 8 weeks when its rule is one the
// repeat editor writes (daily, weekly on days, monthly on its day, yearly;
// with an interval, a count and an end), else at its first. The words never
// hold a title the reader may not see.
import { useEffect, useState } from 'preact/hooks';
import { textLocale } from '../text/format';
import { t } from '../text/t';
import { type TimeItem, cal } from './api';
import { type Clash, clashesAt } from './clash';
import { nameOf, timeText, titleOf } from './parts';
import { calendars, keyOf } from './store';
import { addDays, clock, dayOf, instant, weekdayOf } from './time';

/** One occurrence's time, in ms. */
export interface Span {
  s: number;
  e: number;
}

/** How far a repeating time is checked. */
const WEEKS = 8;
/** At most so many steps of a rule are walked from its start, and so many occurrences checked. */
const STEPS = 5000;
const MAX = 120;
/** How long a time being written waits, unchanged, before it is checked. */
const WAIT = 400;
const DAYS = ['MO', 'TU', 'WE', 'TH', 'FR', 'SA', 'SU'];
const FREQS = ['DAILY', 'WEEKLY', 'MONTHLY', 'YEARLY'];
const KEYS = ['FREQ', 'INTERVAL', 'BYDAY', 'COUNT', 'UNTIL'];

/** A day of another month or year, at the same day of the month: none where that month has no such day. */
function sameDay(day: string, months: number): string | null {
  const y = Number(day.slice(0, 4));
  const m = Number(day.slice(5, 7)) - 1 + months;
  const d = Number(day.slice(8, 10));
  const at = new Date(Date.UTC(y, m, d));
  return at.getUTCDate() === d ? at.toISOString().slice(0, 10) : null;
}

/**
 * The occurrences of a time: a day and minutes in a zone, as long as
 * `length`, repeating by `rule`. A repeating one gives those in the 8 weeks
 * from its start, or from now when it started before; a rule the repeat
 * editor does not write gives its first alone.
 */
export function spansOf(day: string, minutes: number, length: number, zone: string, rule?: string | null, now = Date.now()): Span[] {
  const span = (d: string): Span => {
    const s = instant(d, minutes, zone);
    return { s, e: s + length };
  };
  const first = span(day);
  if (!rule) return [first];
  const p = new Map(rule.split(';').filter(Boolean).map((x) => x.split('=').map((y) => y.trim().toUpperCase()) as [string, string]));
  const freq = p.get('FREQ') ?? '';
  const every = Number(p.get('INTERVAL') ?? 1);
  const days = (p.get('BYDAY') ?? '').split(',').filter(Boolean);
  const count = p.has('COUNT') ? Number(p.get('COUNT')) : Infinity;
  const u = p.get('UNTIL') ?? '';
  const own =
    !FREQS.includes(freq) || [...p.keys()].some((k) => !KEYS.includes(k)) || !(Number.isInteger(every) && every >= 1) || !(count >= 1) || days.some((d) => !DAYS.includes(d)) || (days.length > 0 && freq !== 'WEEKLY') || (!!u && !/^\d{8}(T\d{6}Z)?$/.test(u));
  if (own) return [first];
  // UNTIL is a UTC date-time for a timed event, else a day, which it ends.
  const until = !u ? Infinity : u.length > 8 ? Date.UTC(+u.slice(0, 4), +u.slice(4, 6) - 1, +u.slice(6, 8), +u.slice(9, 11), +u.slice(11, 13), +u.slice(13, 15)) : instant(addDays(`${u.slice(0, 4)}-${u.slice(4, 6)}-${u.slice(6, 8)}`, 1), 0, zone) - 1;
  const from = Math.max(first.s, now);
  const to = from + WEEKS * 7 * 86400_000;
  // Its days in order: the first always (DTSTART counts as one), then the rule's.
  const week = addDays(day, -weekdayOf(day));
  const next = (k: number): string[] => {
    if (freq === 'DAILY') return [addDays(day, k * every)];
    if (freq === 'WEEKLY') {
      if (!days.length) return [addDays(day, 7 * k * every)];
      const w = addDays(week, 7 * k * every);
      return DAYS.flatMap((d, i) => (days.includes(d) ? [addDays(w, i)] : [])).filter((d) => d > day);
    }
    const d = sameDay(day, (freq === 'YEARLY' ? 12 : 1) * k * every);
    return d ? [d] : [];
  };
  // A day well before then is only counted (for COUNT), never placed in time.
  const skip = addDays(dayOf(from, zone), -1);
  const out: Span[] = [];
  let n = 0;
  for (let k = 0; k < STEPS && out.length < MAX; k++) {
    for (const d of k === 0 && freq === 'WEEKLY' && days.length ? [day, ...next(0)] : next(k)) {
      if (d < skip) {
        if (++n > count) return out;
        continue;
      }
      const x = span(d);
      if (++n > count || x.s > until || x.s >= to) return out;
      if (x.e > from) out.push(x);
    }
  }
  return out;
}

/** Reads these people's items over the occurrences and answers what they clash with, each item once, the earliest first; `not`, the event changed, never clashes with itself. */
export async function clashesOver(spans: Span[], who: string[], not?: TimeItem): Promise<Clash[]> {
  if (!spans.length || !who.length) return [];
  const r = await cal.items(new Date(spans[0]!.s).toISOString(), new Date(spans[spans.length - 1]!.e).toISOString(), undefined, who);
  const cals = calendars.peek() ?? [];
  const seen = new Set<string>();
  return spans.flatMap((x) => clashesAt(r.items ?? [], cals, x.s, x.e, who, not)).filter((c) => !seen.has(keyOf(c.it)) && !!seen.add(keyOf(c.it)));
}

/** A time's clashes as it is written: checked a moment after it last changed; none while it is not checked (`key` empty) or the check failed. */
export function useClashes(key: string, check: () => Promise<Clash[]>): Clash[] {
  const [found, setFound] = useState<{ key: string; list: Clash[] }>({ key: '', list: [] });
  useEffect(() => {
    if (!key) return;
    let live = true;
    const id = setTimeout(
      () =>
        check().then(
          (list) => live && setFound({ key, list }),
          () => live && setFound({ key, list: [] }),
        ),
      WAIT,
    );
    return () => {
      live = false;
      clearTimeout(id);
    };
  }, [key]);
  // The last answer stays while the next is read, so that the note does not flicker as a time is typed.
  return key ? found.list : [];
}

/** When a clash is: its time, with its day when that is not `day` ("Mon, Nov 30 16:00–17:00"); `start` its start alone. */
function when(c: Clash, day: string, start?: boolean): string {
  const d = dayOf(c.it.starts);
  const time = start ? clock(c.it.starts) : timeText(c.it);
  return d === day ? time : `${new Intl.DateTimeFormat(textLocale(), { weekday: 'short', month: 'short', day: 'numeric', timeZone: 'UTC' }).format(new Date(`${d}T12:00:00Z`))} ${time}`;
}

/** The sheet's words: "Mia already has Piano 16:00–17:00"; at `busy` "Mia is busy 16:00–17:00". */
export const hasText = (c: Clash, day: string) =>
  c.it.detail === 'busy' ? t('cal.clash_busy', { name: nameOf(c.who), time: when(c, day) }) : t('cal.clash_has', { name: nameOf(c.who), what: titleOf(c.it), time: when(c, day) });

/** The typed field's chip: "Clashes with Piano 16:00"; at `busy` "Mia is busy 16:00". */
export const chipText = (c: Clash, day: string) =>
  c.it.detail === 'busy' ? t('cal.clash_busy', { name: nameOf(c.who), time: when(c, day, true) }) : t('cal.clash_chip', { what: titleOf(c.it), time: when(c, day, true) });
