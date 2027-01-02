// What the Energy page and a device's energy card share: which parts can be
// estimated (as the core decides, docs/contracts/api.md, "Energy"; whether a
// device has a figure for the Energy page at all is the first load's,
// home/model.ts, as the menu reads it), which devices have the energy card,
// setting or removing an estimate, and the figures of an answer of
// `GET /energy`.
import { api, type EnergyQuery } from '../api/client';
import type { Device, EnergyUse, Part } from '../api/types';
import { quietPart } from '../energy/quiet';
import { NOT_OWN, has, showsEnergy } from '../home/model';
import { devices } from '../state/live';
import { displayUnit, midnight, money, quantity } from '../text/format';
import { t } from '../text/t';

/** What gas, water and heat meters count, which a device's energy card, electricity's, does not show. */
const MEDIA = ['gas_meter', 'water_meter', 'heat_meter'];

/** Whether a device's page has the energy card: what `showsEnergy` counts but gas, water and heat, so a meter of those alone has none; and a load helper. */
export const energyCard = (d: Device) =>
  d.helper?.type === 'load' || showsEnergy({ ...d, parts: d.parts.map((p) => ({ ...p, capabilities: p.capabilities.filter((c) => !MEDIA.includes(c.capability)) })) });

/**
 * Measuring a part's power by switching it, on the device's energy card (energy/Calibrate.tsx): a chunk of its own
 * loaded when first shown, through the Energy page's one loader (energy/quiet.tsx). Made here, so that the loader
 * is in the chunk this module shares with the Energy page and the first load names no chunk more.
 */
export const Calibrate = quietPart(() => import('../energy/Calibrate').then((m) => m.Calibrate));

/** Whether a part's energy can be estimated: it switches on and off and measures neither power nor energy. */
export function estimable(d: Device, p: Part): boolean {
  return !NOT_OWN.includes(d.module) && has(p, 'onoff') && !has(p, 'energy_meter') && !has(p, 'power_measurement');
}

/** Whether a part could take a constant estimate, as the core decides: a part of the home's own device that measures neither power nor energy. */
export function constantable(d: Device, p: Part): boolean {
  return !NOT_OWN.includes(d.module) && !has(p, 'energy_meter') && !has(p, 'power_measurement') && !has(p, 'ev_charger');
}

/** The part a device with no energy card is offered "Draws power all the time?" on: its first that could take a constant estimate; none on a device with a battery, which draws nothing from the mains, nor on a calendar, which draws nothing at all. */
export function constantOffer(d: Device): Part | undefined {
  if (energyCard(d) || d.parts.some((p) => has(p, 'battery') || has(p, 'calendar'))) return undefined;
  return d.parts.find((p) => constantable(d, p));
}

/** Gives a part its typical power when on, or, with `constant`, what it draws all the time; or removes it (null); the device as the core now has it. */
export async function setEstimate(d: Device, part: string, watts: number | null, offWatts?: number, constant?: boolean): Promise<Device> {
  const estimate = watts === null ? null : constant ? { watts, constant: true } : offWatts ? { watts, off_watts: offWatts } : { watts };
  const saved = await api.patchDevice(d.id, { parts: { [part]: { estimate } } });
  devices.value = (devices.peek() ?? []).map((x) => (x.id === saved.id ? saved : x));
  return saved;
}

/** Watts as shown: "8 W". */
export const watts = (w: number) => quantity(w, 'watt', 1);

/** Water's litres as shown: whole litres, from 1,000 L in m³ with up to two decimals ("740 L", "10.4 m³"), as the flow picture's tiles; below zero with its sign. */
export const volume = (l: number) => quantity(l, 'litre', displayUnit('litre', l) === 'litre' ? 0 : 2);

/**
 * Gas's litres as shown: always in m³, the unit of its meter and its bill, so that the figure keeps its unit as it grows: up to
 * three decimals below 1 m³, as a meter counts, then up to two ("0 m³", "0.222 m³", "7.2 m³"); below zero with its sign.
 */
export const gasVolume = (l: number) => quantity(l / 1000, 'cubic_metre', Math.abs(l) < 1000 ? 3 : 2);

/**
 * Gas's energy in a period, where the answer says how it is known (`wh_source`): none with a meter that counts only volume and no
 * calorific value, nor while no gas was counted, whose `wh` of 0 says nothing of the home's gas; its volume is then its figure.
 */
export const gasEnergy = (gas: Pick<NonNullable<NonNullable<EnergyUse['media']>['gas']>, 'wh' | 'wh_source'>): number | undefined => (gas.wh_source ? gas.wh : undefined);

/** The energy of an answer in words: "Measured 12.3 kWh, estimated 2.1 kWh", or the measured alone. */
export function energySplit(u: Pick<EnergyUse, 'measured_wh' | 'estimated_wh'>): string {
  const measured = quantity(u.measured_wh, 'watt_hour', 0);
  if (!u.estimated_wh) return t('energy.measured', { energy: measured });
  if (!u.measured_wh) return t('energy.estimated_only', { energy: quantity(u.estimated_wh, 'watt_hour', 0) });
  return t('energy.measured_estimated', { measured, estimated: quantity(u.estimated_wh, 'watt_hour', 0) });
}

/** A cost of the answer in its currency, if it has one. */
export function cost(u: EnergyUse, amount: number | undefined): string | null {
  return u.currency && amount !== undefined ? money(amount, u.currency) : null;
}

/** A local day as the date field holds it: 2026-11-10. */
export function isoDay(at: number, tz: string): string {
  return new Intl.DateTimeFormat('en-CA', { timeZone: tz || undefined, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date(at));
}

/** The midnight of a local day (2026-11-10) in the home's time zone. */
export function dayStart(day: string, tz: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day);
  return m ? midnight(Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3]), 12), tz) : null;
}

/** A chosen period: from the first day's midnight to the end of the last; null when it cannot be asked. */
export function chosenQuery(from: string, to: string, tz: string): EnergyQuery | null {
  const a = dayStart(from, tz);
  const b = dayStart(to, tz);
  if (a === null || b === null || b < a || b - a > 399 * 86400e3) return null;
  return { from: new Date(a).toISOString(), to: new Date(midnight(b + 36 * 3600e3, tz)).toISOString() };
}
