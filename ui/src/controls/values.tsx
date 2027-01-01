// How a value is said and how far it can be trusted. One place decides the
// words for every value type, so a tile, the device page and the rule editor
// say a value the same way.
import type { Color, Device, Part, Reading } from '../api/types';
import { homeDown } from '../state/homes';
import { modules } from '../state/live';
import { capabilities } from '../state/system';
import { date, isoText, quantity, relative, timeNow, timeOfDay, when } from '../text/format';
import { boolText, optionName } from '../text/names';
import { t } from '../text/t';

export function valueDef(cap: string, value: string) {
  return capabilities.value.get(cap)?.values?.find((v) => v.id === value);
}

/** The words for a value: "On", "21.5 °C", "Candle". */
export function valueText(cap: string, value: string, data: unknown): string {
  if (data === undefined || data === null) return t('value.none');
  const def = valueDef(cap, value);
  if (typeof data === 'boolean') return boolText(cap, value, data);
  if (typeof data === 'number') {
    // Readings carry more decimals than a person reads at a glance: one, except for volts and amperes.
    // A value from the web is a person's own figure (a price of 1.089): its decimals stay.
    const d = def?.type === 'integer' ? 0 : def?.unit === 'volt' || def?.unit === 'ampere' ? (def.decimals ?? 2) : cap === 'web_value' ? 4 : Math.min(def?.decimals ?? 1, 1);
    return quantity(data, def?.unit, d);
  }
  if (typeof data === 'string') {
    if (def?.type === 'enum') return optionName(data, cap);
    // A date of one's own is the start of its day: the day is what it says.
    if (cap === 'date_time' && value === 'date') return date(data);
    if (def?.type === 'instant') return when(data);
    if (def?.type === 'time_of_day') return timeOfDay(data);
    if (def?.type === 'duration') return isoText(data);
    return data;
  }
  if (typeof data === 'object') return t('value.colour');
  return String(data);
}

export type Level = 'good' | 'fair' | 'moderate' | 'poor' | 'very_poor' | 'extremely_poor';

/** Upper limits of each level, from the good end: CO2 (ppm), PM2.5 and PM10 (WHO guideline and interim targets, µg/m³), TVOC (ppm). */
const BANDS: Record<string, [number, Level][]> = {
  co2_measurement: [
    [800, 'good'],
    [1000, 'fair'],
    [1500, 'moderate'],
    [Infinity, 'poor'],
  ],
  pm25_measurement: [
    [15, 'good'],
    [25, 'fair'],
    [37.5, 'moderate'],
    [50, 'poor'],
    [75, 'very_poor'],
    [Infinity, 'extremely_poor'],
  ],
  pm10_measurement: [
    [45, 'good'],
    [50, 'fair'],
    [75, 'moderate'],
    [100, 'poor'],
    [150, 'very_poor'],
    [Infinity, 'extremely_poor'],
  ],
  tvoc_measurement: [
    [0.22, 'good'],
    [0.66, 'fair'],
    [2.2, 'poor'],
    [Infinity, 'very_poor'],
  ],
};

/** How good the air is by a measured value, or by an air quality level. */
export function airLevel(cap: string, data: unknown): Level | null {
  if (cap === 'air_quality' && typeof data === 'string') return data as Level;
  const bands = BANDS[cap];
  if (!bands || typeof data !== 'number') return null;
  return bands.find(([max]) => data < max)![1];
}

export const LEVEL_TONE: Record<Level, 'ok' | 'neutral' | 'warn' | 'danger'> = {
  good: 'ok',
  fair: 'neutral',
  moderate: 'warn',
  poor: 'warn',
  very_poor: 'danger',
  extremely_poor: 'danger',
};

/**
 * Whether a device does not answer: it is offline or left its network, its
 * other home cannot be reached, or its module does not know it while the
 * module and the device's network run (a device it no longer lists, or has
 * not heard since its network started). One value that cannot be read is
 * not the device not answering. A device that waits for its device, or whose
 * firmware is too old for its module, is not used either: it is shown so.
 */
export function unreachable(device: Device | undefined): boolean {
  if (!device) return false;
  if (device.waiting || device.firmware_required || device.left_at || device.availability === 'offline' || homeDown(device)) return true;
  if (device.availability !== 'unknown') return false;
  const m = modules.value?.find((x) => x.id === device.module);
  if (!m || !m.enabled || (m.state !== 'running' && m.state !== 'degraded')) return false;
  const nets = m.networks ?? [];
  const n = device.network ? nets.find((x) => x.id === device.network) : nets.length === 1 ? nets[0] : undefined;
  return !n || n.state === 'running';
}

/**
 * What a device that does not answer is: "Firmware too old"; "Waiting for you" when its module holds it back
 * until the person has been through Reconnect (`reconnect: needed`); "Left the network" when it left it; else
 * "No answer". The device page's pill and the home's tile say it so; the lists of Connections and Networks keep
 * "No answer".
 */
export const offlineText = (device?: Device) => {
  // A device of another home that cannot be reached: "Home-1 not reachable".
  const home = homeDown(device);
  if (home) return t('homes.not_reachable', { home });
  if (device?.waiting) return t('quality.waiting');
  if (device?.firmware_required) return t('firmware.too_old');
  if (device?.reconnect === 'needed') return t('reach.held_title');
  return device?.left_at ? t('quality.left') : t('quality.offline');
};

/** A calendar with nothing on now, nothing ahead or nothing today: known, though it says no title. */
export const nothingOn = (device: Device, cap: string, value: string, r: Reading | undefined) =>
  cap === 'calendar' && value !== 'next_starts' && (r?.data === undefined || r.data === null) && !unreachable(device);

/** Whether a time is less than 45 s from now: the span `relative()` says as "now". */
const heardJustNow = (at: string) => Math.abs(timeNow() - new Date(at).getTime()) < 45_000;

/** What a reading's quality means to a person, or nothing when it is fresh. */
export function qualityText(r: Reading | undefined, device?: Device): string | null {
  // A device that left its network, waits for its device, or is too old for its module: nothing it last said holds.
  if (device?.waiting) return t('quality.waiting');
  if (device?.firmware_required) return t('firmware.too_old');
  // Held back for the person: "Waiting for you", whatever it last said.
  if (device?.reconnect === 'needed' && unreachable(device)) return t('reach.held_title');
  if (device?.left_at) return t('quality.left');
  // "No answer" is said of a device that does not answer, never of one value.
  // Heard from less than a minute ago: "a moment ago", where a language's "now" would not read.
  if (unreachable(device)) return r && !homeDown(device) ? (heardJustNow(r.at) ? t('quality.unavailable_just_now') : t('quality.unavailable_since', { when: relative(r.at) })) : offlineText(device);
  if (!r) return t('quality.unknown');
  if (r.quality === 'fresh') return null;
  if (r.quality === 'stale') return t('quality.stale_since', { when: relative(r.at) });
  if (r.quality === 'unavailable' && device?.module === 'machine') return t('quality.not_read');
  if (r.quality === 'unavailable') return t('quality.not_read_now');
  return t('quality.unknown');
}

/** A device marked on its tile, outlined: one that left its network, or whose firmware is too old for its module. */
export const marked = (device: Device) => !!(device.left_at || device.firmware_required);

/** A state the device has not confirmed since it was back, or since HomeSM started: "Not confirmed yet". */
export const unconfirmed = (r: Reading | undefined) => (r?.quality === 'stale' ? t('quality.not_confirmed') : null);

export function limitsOf(part: Part, cap: string, value: string): { min?: number; max?: number; step?: number; options?: string[] } {
  const c = part.capabilities.find((x) => x.capability === cap);
  const l = (c?.limits as Record<string, { min?: number; max?: number; step?: number; options?: string[] }> | undefined)?.[value];
  return l ?? {};
}

/** Options for an enum value: the device's own list, else the catalogue's. */
export function optionsOf(part: Part, cap: string, value: string): string[] {
  return limitsOf(part, cap, value).options ?? valueDef(cap, value)?.options ?? [];
}

// ---- colours ----

export function xyToRgb(x: number, y: number): [number, number, number] {
  const z = 1 - x - y;
  const Y = 1;
  const X = (Y / Math.max(y, 1e-6)) * x;
  const Z = (Y / Math.max(y, 1e-6)) * z;
  let r = X * 1.656492 - Y * 0.354851 - Z * 0.255038;
  let g = -X * 0.707196 + Y * 1.655397 + Z * 0.036152;
  let b = X * 0.051713 - Y * 0.121364 + Z * 1.01153;
  const m = Math.max(r, g, b, 1e-6);
  [r, g, b] = [r / m, g / m, b / m].map((v) => (v <= 0.0031308 ? 12.92 * v : 1.055 * Math.pow(Math.max(v, 0), 1 / 2.4) - 0.055)) as [number, number, number];
  return [r, g, b].map((v) => Math.round(Math.max(0, Math.min(1, v)) * 255)) as [number, number, number];
}

export function rgbToHs(r: number, g: number, b: number): [number, number] {
  const max = Math.max(r, g, b) / 255;
  const min = Math.min(r, g, b) / 255;
  const d = max - min;
  let h = 0;
  if (d) {
    const [rr, gg, bb] = [r / 255, g / 255, b / 255];
    if (max === rr) h = ((gg - bb) / d) % 6;
    else if (max === gg) h = (bb - rr) / d + 2;
    else h = (rr - gg) / d + 4;
    h *= 60;
    if (h < 0) h += 360;
  }
  const s = max ? d / max : 0;
  return [Math.round(h), Math.round(s * 100)];
}

/** A colour as CSS, for a swatch. */
export function colorCss(c: Color | undefined | null): string {
  if (!c || typeof c !== 'object') return 'transparent';
  if ('rgb' in c && c.rgb) return c.rgb;
  if ('hs' in c && c.hs) {
    const [h, s] = c.hs as [number, number];
    return `hsl(${h} ${s}% ${100 - s / 2}%)`;
  }
  if ('xy' in c && c.xy) {
    const [r, g, b] = xyToRgb(c.xy[0] as number, c.xy[1] as number);
    return `rgb(${r} ${g} ${b})`;
  }
  return 'transparent';
}

/** A colour as hue and saturation, for the picker. */
export function colorHs(c: Color | undefined | null): [number, number] {
  if (!c || typeof c !== 'object') return [30, 80];
  if ('hs' in c && c.hs) return [c.hs[0] as number, c.hs[1] as number];
  if ('rgb' in c && c.rgb) {
    const n = parseInt(c.rgb.slice(1), 16);
    return rgbToHs((n >> 16) & 255, (n >> 8) & 255, n & 255);
  }
  if ('xy' in c && c.xy) return rgbToHs(...xyToRgb(c.xy[0] as number, c.xy[1] as number));
  return [30, 80];
}

/** A white of a colour temperature, for a swatch. */
export function kelvinCss(k: number): string {
  const t2 = Math.max(0, Math.min(1, (k - 2000) / 4500));
  const r = 255;
  const g = Math.round(170 + 75 * t2);
  const b = Math.round(90 + 165 * t2);
  return `rgb(${r} ${g} ${b})`;
}
