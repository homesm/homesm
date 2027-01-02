// When a card, a place's section, a page or a badge is shown
// (CardCondition): one test, or all of or any of several, one level inside
// another at most. The tests: while someone is home or nobody is, everyone
// at home is asleep, a visitor is here or the home is on holiday; while the
// sun is down or up at the home; while a value of a device compares; at a
// time of day and on days of the week, in the home's time zone; while the
// home is in a mode; for the person viewing, or a group they are in; on a
// phone, a wide screen or a wall panel. Worked out in the browser from the
// live values, the household (state/presence.ts, the topic `presence`), the
// home's sun times (System.sun, read again at each sunrise and sunset), the
// session and the width of the window, so a card appears and goes as they
// change; nothing polls. A time is looked at again by one timer, set to the
// next moment a time shown changes (an hour at most, which also catches a
// change of summer time). A person who does not see the household (a
// visitor) gets a people or mode condition that does not hold.
import { signal } from '@preact/signals';
import type { CardCondition } from '../api/types';
import { reading } from '../state/live';
import { panel } from '../state/panel';
import { household } from '../state/presence';
import { session, system } from '../state/system';
import { formatPrefs } from '../text/format';
import { trusted } from './model';

type Time = NonNullable<CardCondition['time']>;
export type Day = NonNullable<Time['days']>[number];
/** The days of the week as conditions name them, Monday first. */
export const DAYS: Day[] = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];

/** The width from which a screen is wide rather than a phone's. */
const WIDE = '(min-width: 600px)';
const wideNow = () => typeof matchMedia === 'function' && matchMedia(WIDE).matches;
/** Whether the window is wide, as it changes. */
const wide = signal(wideNow());
if (typeof matchMedia === 'function') matchMedia(WIDE).addEventListener('change', () => (wide.value = wideNow()));

/** The kind of screen this is: a wall panel, a wide screen or a phone. */
export const screenKind = (): 'panel' | 'wide' | 'phone' => (panel.value ? 'panel' : wide.value ? 'wide' : 'phone');

// ---- the clock ----

/** The time a time condition was last looked at; changed by the timer below. */
const clock = signal(Date.now());
/** The longest wait: an hour, so that a change of summer time is caught. */
const MAX_WAIT = 3600e3;
let wakeAt = Infinity;
let timer: ReturnType<typeof setTimeout> | undefined;

/** Looks at the time conditions again at `at` (or sooner, when another asks). */
function wake(at: number) {
  const when = Math.min(at, Date.now() + MAX_WAIT);
  if (when >= wakeAt) return;
  clearTimeout(timer);
  wakeAt = when;
  timer = setTimeout(
    () => {
      wakeAt = Infinity;
      clock.value = Date.now();
    },
    Math.max(0, when - Date.now()) + 50,
  );
}

let partsFor: { tz: string; f: Intl.DateTimeFormat } | null = null;
/** Minutes since midnight and the day of the week (0 Monday) at the home at `at`. */
function local(at: number): { min: number; day: number } {
  const tz = formatPrefs.value.timeZone;
  if (partsFor?.tz !== tz) partsFor = { tz, f: new Intl.DateTimeFormat('en-US', { timeZone: tz || undefined, hourCycle: 'h23', hour: '2-digit', minute: '2-digit', weekday: 'short' }) };
  const p = Object.fromEntries(partsFor.f.formatToParts(new Date(at)).map((x) => [x.type, x.value]));
  const day = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'].indexOf(p.weekday ?? '');
  return { min: Number(p.hour) * 60 + Number(p.minute), day: day < 0 ? 0 : day };
}

/** A time of day `HH:MM` in minutes after midnight. */
export const minutesOf = (hhmm: string) => Number(hhmm.slice(0, 2)) * 60 + Number(hhmm.slice(3, 5));

/** Whether a time condition holds at `at`, and when it may change next. */
export function timeHolds(t: Time, at: number): { holds: boolean; next: number } {
  const { min, day } = local(at);
  const on = (d: number) => !t.days || t.days.includes(DAYS[d]!);
  let holds: boolean;
  const marks = [0];
  if (t.from === undefined || t.to === undefined) holds = on(day);
  else {
    const from = minutesOf(t.from);
    const to = minutesOf(t.to);
    marks.push(from, to);
    if (from < to) holds = min >= from && min < to && on(day);
    // Across midnight: the hours after midnight are the day it began.
    else holds = min >= from ? on(day) : min < to ? on((day + 6) % 7) : false;
  }
  const minute = at - (at % 60e3);
  const wait = Math.min(...marks.map((m) => (m - min + 1440) % 1440 || 1440));
  return { holds, next: minute + wait * 60e3 };
}

// ---- the tests ----

/** Whether a condition holds now; none holds always. */
export function holds(w: CardCondition | null | undefined): boolean {
  if (!w) return true;
  if (w.all) return w.all.every(holds);
  if (w.any) return w.any.some(holds);
  if (w.people) {
    const h = household.value;
    if (!h?.occupancy) return false;
    switch (w.people) {
      case 'someone_home':
        return h.occupancy !== 'nobody_home';
      case 'nobody_home':
        return h.occupancy === 'nobody_home';
      case 'everyone_asleep':
        return h.occupancy === 'everyone_asleep';
      case 'visitors_home':
        return (h.visitors_home ?? 0) > 0;
      case 'on_holiday':
        return !!h.holiday;
    }
  }
  if (w.sun) {
    // Without the home's location the sun's condition holds.
    const up = system.value?.sun?.up;
    return up === undefined || (w.sun === 'up' ? up : !up);
  }
  if (w.time) {
    const r = timeHolds(w.time, clock.value);
    wake(r.next);
    return r.holds;
  }
  if (w.mode) {
    const h = household.value;
    return !!h?.occupancy && h.home_mode?.mode === w.mode;
  }
  if (w.person) return session.value?.person.id === w.person;
  if (w.group) return session.value?.groups?.includes(w.group) ?? false;
  if (w.screen) return screenKind() === w.screen;
  const v = w.value;
  if (!v) return true;
  const r = reading(v.device, v.part, v.capability, v.value).value;
  if (!trusted(r)) return false;
  const d = r!.data;
  if (v.above !== undefined) return typeof d === 'number' && d > v.above;
  if (v.below !== undefined) return typeof d === 'number' && d < v.below;
  return d === v.equals;
}
