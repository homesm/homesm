// What a floor's plan says of the floor now, from its devices' values: its
// lights that are on, the rooms where a sensor sees someone, and what is
// wrong, water, smoke, carbon monoxide, and a door or a window open while an
// alarm is on. Never who: a sensor does not know.
import type { Device, Part } from '../api/types';
import { has, partKind, trusted } from '../home/model';
import { shown } from '../state/commands';
import { reading } from '../state/live';

/** The part of a device that is a lamp one switches: its first. */
export const lampPart = (d: Device): Part | undefined => d.parts.find((p) => has(p, 'onoff') && partKind(d, p) === 'light');

export type WrongKind = 'water' | 'smoke' | 'co' | 'open';
export interface Wrong {
  kind: WrongKind;
  device: Device;
}

export interface FloorNow {
  /** Its lamps, and those that are on. */
  lamps: number;
  lights: number;
  /** The places where someone is, as sensors see it. */
  someone: string[];
  wrong: Wrong[];
}

/** The worst first, as they are said and drawn. */
const WRONG: [WrongKind, string, string][] = [
  ['smoke', 'smoke', 'detected'],
  ['co', 'carbon_monoxide', 'detected'],
  ['water', 'water_leak', 'leak'],
  ['open', 'contact', 'open'],
];

const is = (d: Device, p: Part, capability: string, value: string, data: unknown = true) => {
  const r = reading(d.id, p.id, capability, value).value;
  return trusted(r) && r!.data === data;
};

/** Whether an alarm of the home watches now: armed, or counting down or going off since. */
export function alarmOn(all: Device[]): boolean {
  return all.some((d) =>
    d.parts.some((p) => {
      if (!has(p, 'alarm_panel')) return false;
      const r = reading(d.id, p.id, 'alarm_panel', 'state').value;
      return trusted(r) && typeof r!.data === 'string' && (r!.data.startsWith('armed_') || r!.data === 'pending' || r!.data === 'triggered');
    }),
  );
}

/** What the devices of a floor say of it now; `all` are the home's, for its alarm. */
export function floorNow(here: Device[], all: Device[]): FloorNow {
  const someone = new Set<string>();
  const wrong: Wrong[] = [];
  let lamps = 0;
  let lights = 0;
  let armed: boolean | undefined;
  for (const d of here) {
    if (d.hidden) continue;
    for (const p of d.parts) {
      if (has(p, 'onoff') && partKind(d, p) === 'light') {
        lamps++;
        if (shown(d.id, p.id, 'onoff', 'on').data === true) lights++;
      }
      const seen = (has(p, 'occupancy') && is(d, p, 'occupancy', 'occupied')) || (has(p, 'target_position') && d.availability !== 'offline' && reading(d.id, p.id, 'target_position', 'present').value?.quality === 'fresh' && is(d, p, 'target_position', 'present'));
      if (seen && d.place) someone.add(d.place);
      for (const [kind, capability, value] of WRONG) {
        if (!has(p, capability) || !is(d, p, capability, value)) continue;
        // An open door is wrong only while the alarm is on.
        if (kind === 'open' && !(armed ??= alarmOn(all))) continue;
        if (!wrong.some((x) => x.kind === kind && x.device === d)) wrong.push({ kind, device: d });
      }
    }
  }
  const rank = (k: WrongKind) => WRONG.findIndex(([x]) => x === k);
  return { lamps, lights, someone: [...someone], wrong: wrong.sort((a, b) => rank(a.kind) - rank(b.kind)) };
}
