// Clashes in the Calendar tab, worked out in the browser from the items the
// person was given, so that an event they may not see never makes a mark or
// a word: two events that share a person and whose times overlap (one ending
// as the other starts does not). An item's people are those it is for (at
// `full`), else those its calendar and the others that hold it are for; a
// calendar of the home that names nobody is nobody's. Only busy time
// counts: an event, not cancelled, declined or shown as free, timed and
// shorter than a day, in no calendar of days off or vacation; tentative
// counts. An event never clashes with itself, its copies or its other
// occurrences. A new or changed time is checked against the person's items
// read for it (clash-read.ts, loaded with the sheet and the typed field).
import type { Calendar, TimeItem } from './api';
import { keyOf, whose } from './store';

/** One clash: the other item, and the person both are for. */
export interface Clash {
  it: TimeItem;
  who: string;
}

const DAY = 86400_000;
const at = Date.parse;

/** Whom an item is for: its own people at `full`, else the people of its calendar and of the others that hold it. */
export function whoOf(it: { calendar: string; people?: string[]; also_in?: string[]; detail?: string }, cals: Calendar[]): string[] {
  if (it.detail === 'full' && it.people?.length) return it.people;
  const out = new Set<string>();
  for (const id of [it.calendar, ...(it.also_in ?? [])]) {
    const c = cals.find((x) => x.id === id);
    if (c) for (const p of whose(c)) out.add(p);
  }
  return [...out];
}

/** Whether a calendar holds days off or a vacation, whose events are no busy time. */
export const isOff = (c: Calendar | undefined) => c?.mark === 'days_off' || c?.mark === 'vacation';

/** Whether an item's time counts for a clash. */
export function counts(it: TimeItem, cals: Calendar[]): boolean {
  const n = at(it.ends) - at(it.starts);
  return it.kind === 'event' && it.status !== 'cancelled' && it.busy !== false && !it.declined && !it.all_day && n > 0 && n < DAY && ![it.calendar, ...(it.also_in ?? [])].some((id) => isOff(cals.find((c) => c.id === id)));
}

/** Whether two items are one event: another occurrence of it, the same UID, or a copy in a calendar that holds it, at the same time. */
const same = (a: TimeItem, b: TimeItem) =>
  (a.calendar === b.calendar && a.event === b.event) || (!!a.uid && a.uid === b.uid) || (!!(a.also_in?.includes(b.calendar) || b.also_in?.includes(a.calendar)) && at(a.starts) === at(b.starts) && at(a.ends) === at(b.ends));

/** The first of `a` that `b` holds too. */
const shared = (a: string[], b: string[]) => a.find((p) => b.includes(p));

/** Every item's clashes among `items`, by its key (keyOf). */
export function clashes(items: TimeItem[], cals: Calendar[]): Map<string, Clash[]> {
  const out = new Map<string, Clash[]>();
  const add = (it: TimeItem, c: Clash) => out.set(keyOf(it), [...(out.get(keyOf(it)) ?? []), c]);
  const list = items
    .filter((it) => counts(it, cals))
    .map((it) => ({ it, s: at(it.starts), e: at(it.ends), who: whoOf(it, cals) }))
    .sort((a, b) => a.s - b.s);
  list.forEach((a, i) => {
    // Sorted by start, each later one that starts before this one ends overlaps it.
    for (let j = i + 1; j < list.length && list[j]!.s < a.e; j++) {
      const b = list[j]!;
      const who = shared(a.who, b.who);
      if (who && !same(a.it, b.it)) {
        add(a.it, { it: b.it, who });
        add(b.it, { it: a.it, who });
      }
    }
  });
  return out;
}

/** What a time of some people's clashes with among `items`; `not`, an event moved there, never with itself. */
export function clashesAt(items: TimeItem[], cals: Calendar[], s: number, e: number, who: string[], not?: TimeItem): Clash[] {
  const out: Clash[] = [];
  for (const it of items) {
    if (!(at(it.starts) < e && at(it.ends) > s && counts(it, cals)) || (not && same(not, it))) continue;
    const p = shared(who, whoOf(it, cals));
    if (p) out.push({ it, who: p });
  }
  return out;
}

/** What an item moved to a time clashes with: nothing when its time does not count there. */
export const movedClashes = (items: TimeItem[], cals: Calendar[], it: TimeItem, s: number, e: number) =>
  counts({ ...it, starts: new Date(s).toISOString(), ends: new Date(e).toISOString() }, cals) ? clashesAt(items, cals, s, e, whoOf(it, cals), it) : [];
