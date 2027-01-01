// What a device's card shows of its values: the card's own choice, or the
// values its tile shows by kind (the table in docs/development/ui.md, "The
// home screen"); each value with its short label, and a total as what it
// counted today, read once a day from the history and then moved on by the
// live reading.
import { signal, type Signal } from '@preact/signals';
import { api } from '../api/client';
import type { CardValue, Device, Part, Reading } from '../api/types';
import { nothingOn, valueDef, valueText } from '../controls/values';
import { reading } from '../state/live';
import { DASH, midnight, timeNow } from '../text/format';
import { valueName } from '../text/names';
import { has, t, tx } from '../text/t';
import { capOf, has as hasCap, partKind, sensorValues, trusted, type TileKind } from './model';

/** Whether a part reports a value: it has the capability, and the value when the catalogue makes it optional. */
export function reports(part: Part | undefined, cap: string, value: string): boolean {
  const c = part && capOf(part, cap);
  const def = valueDef(cap, value);
  return !!c && !!def && (!def.optional || (c.values ?? []).includes(value));
}

/** Whether the catalogue counts a value as a total (energy used): it can be shown as what it counted today. */
export const isTotal = (cap: string, value: string) => valueDef(cap, value)?.statistics === 'total';

const val = (capability: string, value: string, total?: 'today'): CardValue => (total ? { capability, value, total } : { capability, value });

/** The values a device's card shows when it chose none: the most telling one first, and one more. */
export function defaultShow(device: Device, part: Part, kind: TileKind): CardValue[] {
  if (kind === 'sensor') {
    if (partKind(device, part) === 'computer' || hasCap(part, 'processor')) {
      const out: CardValue[] = [];
      if (reports(part, 'processor', 'usage')) out.push(val('processor', 'usage'));
      if (reports(part, 'memory', 'usage')) out.push(val('memory', 'usage'));
      else if (reports(part, 'memory', 'used')) out.push(val('memory', 'used'));
      if (out.length) return out;
    }
    // Smoke and carbon monoxide only as the main value: the calm line of a smoke sensor.
    return sensorValues(part)
      .filter(([c, v], i) => reports(part, c, v) && (i === 0 || (c !== 'smoke' && c !== 'carbon_monoxide')))
      .slice(0, 2)
      // A meter of one's own counts its day, week or month: it says that count, not the day's part of it.
      .map(([c, v]) => val(c, v, isTotal(c, v) && device.helper?.type !== 'meter' ? 'today' : undefined));
  }
  if (kind === 'switch' && reports(part, 'power_measurement', 'power')) return [val('power_measurement', 'power')];
  return [];
}

/** A value's name in full, for the card's sheet and the graph: "Processor use", "Energy used today". */
export function fullLabel(v: CardValue): string {
  const name = valueName(v.capability, v.value);
  return v.total === 'today' && isTotal(v.capability, v.value) ? t('tile.today', { name }) : name;
}

/** A value's short label on a card: "Processor", "Memory", else the catalogue's title. */
export function shortLabel(v: CardValue): string {
  const name = tx(`value_short.${v.capability}.${v.value}`, valueName(v.capability, v.value));
  return v.total === 'today' && isTotal(v.capability, v.value) ? t('tile.today', { name }) : name;
}

/** Kinds whose name already says what their main value is. */
const KIND_SAYS: Record<string, string> = {
  contact_sensor: 'contact',
  motion_sensor: 'occupancy',
  leak_sensor: 'water_leak',
  smoke_sensor: 'smoke',
  light_sensor: 'illuminance_measurement',
  thermostat: 'thermostat',
  light: 'level',
  list: 'list',
};

/** Whether a value needs its label on a card: not when its words say what it is ("Open", "Leak"), nor when the card's kind does. */
export function needsLabel(device: Device, part: Part, v: CardValue, main: boolean): boolean {
  if (main && KIND_SAYS[partKind(device, part)] === v.capability) return false;
  return !(valueDef(v.capability, v.value)?.type === 'boolean' && has(`state.${v.capability}.${v.value}.true`));
}

/** Whether a value has a history worth a graph: a number or a state that switches, not a forecast. */
export function hasHistory(cap: string, value: string): boolean {
  if (cap === 'weather' || cap === 'solar_forecast') return false;
  const d = valueDef(cap, value);
  return !!d && (!!d.statistics || d.type === 'boolean' || d.type === 'number' || d.type === 'integer');
}

interface Today {
  /** The midnight it counts from. */
  day: number;
  /** What the history counted since then; NaN when it could not be read. */
  sum: number;
  /** The reading when the history was read, from which the live reading moves it on. */
  base?: number;
}

/** One entry per total shown today; at most this many, the oldest dropped first. */
const MAX_TODAYS = 200;
const todays = new Map<string, Signal<Today | null>>();
const loading = new Set<string>();

function loadToday(key: string, s: Signal<Today | null>, device: string, part: string, cap: string, value: string, day: number) {
  if (loading.has(key)) return;
  loading.add(key);
  api
    .samples({ device, part, capability: cap, value, from: new Date(day).toISOString(), resolution: '1h' })
    .then(
      (series) => {
        let sum = 0;
        for (const p of series.points) if (typeof p[0] === 'number' && p[0] >= day && typeof p[1] === 'number') sum += p[1];
        const r = reading(device, part, cap, value).peek();
        s.value = { day, sum, base: trusted(r) && typeof r!.data === 'number' ? r!.data : undefined };
      },
      () => (s.value = { day, sum: NaN }),
    )
    .finally(() => loading.delete(key));
}

/** What a total counted today: the hours of history since midnight, read once a day, and since then the live reading's rise. */
export function todayOf(device: string, part: string, cap: string, value: string, r: Reading | undefined): number | undefined {
  const key = `${device}/${part}/${cap}/${value}`;
  let s = todays.get(key);
  if (!s) {
    if (todays.size >= MAX_TODAYS) todays.delete(todays.keys().next().value!);
    s = signal<Today | null>(null);
    todays.set(key, s);
  }
  const day = midnight(timeNow());
  const x = s.value;
  if (!x || x.day !== day) loadToday(key, s, device, part, cap, value, day);
  if (!x || x.day !== day || Number.isNaN(x.sum)) return undefined;
  const now = trusted(r) && typeof r!.data === 'number' ? r!.data : undefined;
  const rise = now !== undefined && x.base !== undefined ? now - x.base : 0;
  return x.sum + Math.max(0, rise);
}

/** One value as a card shows it. */
export interface Shown {
  key: string;
  v: CardValue;
  part: Part;
  /** Its short label, or none when its words or the card say what it is. */
  label: string | null;
  text: string;
  reading: Reading | undefined;
  ok: boolean;
}

/** The values a card shows, read now; a value of a part the device no longer has is left out. */
export function shownOf(device: Device, part: Part, list: CardValue[]): Shown[] {
  const out: Shown[] = [];
  list.forEach((v, i) => {
    const p = v.part ? device.parts.find((x) => x.id === v.part) : part;
    if (!p) return;
    const r = reading(device.id, p.id, v.capability, v.value).value;
    let ok = trusted(r);
    let text = ok ? valueText(v.capability, v.value, r!.data) : DASH;
    if (nothingOn(device, v.capability, v.value, r)) [ok, text] = [true, t('cal.nothing')];
    if (v.total === 'today' && isTotal(v.capability, v.value)) {
      const n = todayOf(device.id, p.id, v.capability, v.value, r);
      ok = n !== undefined;
      text = ok ? valueText(v.capability, v.value, n) : DASH;
    }
    out.push({ key: `${p.id}.${v.capability}.${v.value}.${v.total ?? ''}`, v, part: p, label: needsLabel(device, p, v, i === 0) ? shortLabel(v) : null, text, reading: r, ok });
  });
  // Two values of one short label ("Memory" in use and its share) are told apart by their full names.
  const twice = out.filter((x) => x.label && out.some((y) => y !== x && y.label === x.label));
  for (const x of twice) x.label = fullLabel(x.v);
  return out;
}
