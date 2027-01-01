// A person's rights in words, and worked out for one device: the hours their
// rights apply ("Tuesdays 9:00–12:00", "13 Nov 2026 to 15 Nov 2026", and
// within their group's), and the right they have for a device as the core
// works it out from what they may do with their group: the widest of the
// home's, of the places the device is in and of the device's own.
import type { Device, Person, Right, Rights, Validity } from '../api/types';
import { kinds, levelAt } from '../state/system';
import { calendarDay, list, timeOfDay } from '../text/format';
import { t } from '../text/t';
import { DAYS, type Day } from './week';

export const RIGHTS: Right[] = ['none', 'see', 'control', 'configure', 'administer'];
const rank = (r: Right | undefined) => RIGHTS.indexOf(r ?? 'none');

/** Days in words: "Tuesdays", "Mondays and Thursdays", "Weekdays". */
function daysText(days: Day[]): string {
  const set = new Set(days);
  if (set.size === 7) return t('access.every_day');
  if (set.size === 5 && !set.has('sat') && !set.has('sun')) return t('access.weekdays');
  if (set.size === 2 && set.has('sat') && set.has('sun')) return t('access.weekends');
  return list(DAYS.filter((d) => set.has(d)).map((d) => t(`access.days_${d}`)));
}

const periods = (list: NonNullable<Validity['weekly']>) => list.map((p) => t('access.period', { days: daysText(p.days), from: timeOfDay(p.from), to: timeOfDay(p.to) }));

/** The hours rights apply, in words; null when they always do. `group`: the name of the group whose weekly hours hold besides. */
export function hoursText(v: Validity | undefined, group?: string): string | null {
  if (!v) return null;
  const parts: string[] = [];
  if (v.from && v.until) parts.push(t('access.from_until', { from: calendarDay(v.from), until: calendarDay(v.until) }));
  else if (v.from) parts.push(t('access.from_day', { from: calendarDay(v.from) }));
  else if (v.until) parts.push(t('access.until_day', { until: calendarDay(v.until) }));
  parts.push(...periods(v.weekly ?? []));
  if (v.group_weekly?.length) parts.push(t('access.group_hours', { group: group ?? t('groups.group'), hours: periods(v.group_weekly).join(', ') }));
  return parts.join(', ') || null;
}

/** What a person may do: with their group's rights, as the core works it out. */
export const mayDo = (p: Person) => p.effective ?? p.rights;

/** What is said about a person's access besides their right: hours, the home network. */
export function accessNotes(p: Person): string[] {
  const out: string[] = [];
  const r = mayDo(p);
  const h = hoursText(r?.valid);
  if (h) out.push(h);
  if (r?.home_network_only) out.push(t('access.home_only_short'));
  return out;
}

/** The right a person has for a device: the widest of the home's, its places' and its own, with their group's. */
export function rightFor(p: Person, d: Device): Right {
  return rightIn(mayDo(p) ?? { home: 'none' }, d);
}

/** The right some rights give for a device (a person's, or a group's own). */
export const rightIn = (r: Rights, d: Device): Right => RIGHTS[levelAt(r, { device: d.id, place: d.place })]!;

/** Whether a device has a part of a protected kind: a lock, an alarm, a garage door. */
export function isProtectedDevice(d: Device): boolean {
  return d.parts.some((p) => !!kinds.value.get(p.kind ?? d.kind)?.protected) || !!kinds.value.get(d.kind)?.protected;
}

/** Whether `a` is at least `b`. */
export const atLeast = (a: Right, b: Right) => rank(a) >= rank(b);
