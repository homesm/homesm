// A time-of-use price's bands as the core takes them (docs/contracts/api.md,
// "Tariffs"): edges on quarter hours, a band whose end is before its start
// running across midnight, and each of a weekday's and a weekend day's 96
// quarter hours in exactly one band. Checked here as the person types, so
// that a gap or an overlap is said at its place before anything is saved.

export type BandDays = 'weekdays' | 'weekend' | 'every_day';

/** A band as typed: its edges as a time field holds them ("06:15"; the end "00:00" is midnight at the day's end). */
export interface TypedBand {
  days: BandDays;
  from: string;
  to: string;
}

/** The quarter hour an edge is on (0 to 96), or null when it is not on one. */
export function quarterOf(hhmm: string): number | null {
  const m = /^(\d{2}):(\d{2})$/.exec(hhmm);
  if (!m) return null;
  const h = Number(m[1]);
  const min = Number(m[2]);
  if (h > 24 || min > 59 || min % 15 || (h === 24 && min)) return null;
  return h * 4 + min / 15;
}

/** The edge a quarter hour starts at: "06:15". */
export const edgeOf = (q: number) => `${String(Math.floor(q / 4)).padStart(2, '0')}:${String((q % 4) * 15).padStart(2, '0')}`;

/** The end as the core takes it: a time field's "00:00" is midnight at the day's end, "24:00". */
export const endOf = (to: string) => (to === '00:00' ? '24:00' : to);
/** The end as a time field shows it. */
export const typedEnd = (to: string) => (to === '24:00' ? '00:00' : to);

/** The quarter hours a band holds, from its start to its end, across midnight when the end is before the start. */
function quarters(b: TypedBand): number[] | null {
  const f = quarterOf(b.from);
  const t = quarterOf(endOf(b.to));
  if (f === null || t === null || f === 96 || f === t) return null;
  const out: number[] = [];
  for (let q = f; q !== t; q = (q + 1) % 96) {
    out.push(q);
    if (t === 96 && q === 95) break;
  }
  return out;
}

export type BandFault =
  /** An edge that is not on a quarter hour, or a band that starts where it ends. */
  | { band: number; edge: 'from' | 'to'; what: 'quarter' | 'same' }
  /** A quarter hour of a weekday or a weekend day that no band holds (`band` absent) or that a second band holds (`band`, the second). */
  | { band?: number; day: 'weekday' | 'weekend'; at: string; what: 'gap' | 'overlap' };

/** The first fault of a day's bands: its edges first, then a weekday's quarter hours, then a weekend day's, the earliest first; null when they cover each day exactly once. */
export function bandFault(bands: TypedBand[]): BandFault | null {
  const held: (number[] | null)[] = [];
  for (let i = 0; i < bands.length; i++) {
    const b = bands[i]!;
    if (quarterOf(b.from) === null || quarterOf(b.from) === 96) return { band: i, edge: 'from', what: 'quarter' };
    if (quarterOf(endOf(b.to)) === null) return { band: i, edge: 'to', what: 'quarter' };
    held.push(quarters(b));
    if (!held[i]) return { band: i, edge: 'to', what: 'same' };
  }
  for (const day of ['weekday', 'weekend'] as const) {
    const first = new Array<number>(96).fill(-1);
    for (let i = 0; i < bands.length; i++) {
      const d = bands[i]!.days;
      if (d !== 'every_day' && d !== (day === 'weekday' ? 'weekdays' : 'weekend')) continue;
      for (const q of held[i]!) {
        if (first[q]! >= 0) return { band: i, day, at: edgeOf(q), what: 'overlap' };
        first[q] = i;
      }
    }
    const open = first.indexOf(-1);
    if (open >= 0) return { day, at: edgeOf(open), what: 'gap' };
  }
  return null;
}
