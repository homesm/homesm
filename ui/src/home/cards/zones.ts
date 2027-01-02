// The places a clock card shows (options.zones): `home`, the home's own
// time zone as it is now, or a time zone's IANA name. A place is named by
// its city (Europe/London: London) unless it has a label of its own; its
// time, its day and how far ahead or behind the home it is are worked out
// in the browser, in the person's format and the UI's language.
import { dateLocale, formatPrefs, textLocale } from '../../text/format';
import { nameOf, offered } from '../../text/zone-names';

export type ClockPlace = { zone: string; label?: string };
export const HOME = 'home';
/** Places a clock shows at most (the core's MAX_CLOCK_ZONES). */
export const MAX_PLACES = 8;
/** A label's letters at most (the core's MAX_CLOCK_LABEL). */
export const MAX_LABEL = 24;

/** The zone a place's time is in: the home's own for `home`. */
export const zoneOf = (z: string) => (z === HOME ? formatPrefs.value.timeZone || Intl.DateTimeFormat().resolvedOptions().timeZone : z);

export { nameOf };

/** A zone's city as people read it: Europe/London, London; America/Argentina/Buenos_Aires, Buenos Aires; Europe/Kiev, Kyiv. */
export const cityOf = (zone: string) => (nameOf(zone).split('/').pop() ?? zone).replace(/_/g, ' ');

/** The time zones offered of those this browser knows, by the names it gives them. */
export function allZones(): string[] {
  const f = (Intl as unknown as { supportedValuesOf?: (k: string) => string[] }).supportedValuesOf;
  try {
    return f ? offered(f('timeZone')) : [];
  } catch {
    return [];
  }
}

const made = new Map<string, Intl.DateTimeFormat | null>();
function dtf(key: string, locale: string, o: Intl.DateTimeFormatOptions): Intl.DateTimeFormat | null {
  const k = `${key}|${locale}|${o.timeZone}`;
  if (!made.has(k)) {
    try {
      made.set(k, new Intl.DateTimeFormat(locale, o));
    } catch {
      made.set(k, null);
    }
  }
  return made.get(k)!;
}

/** The time at a moment in a zone, in the person's format; a dash for a zone this browser does not know. */
export function timeIn(at: number, zone: string, seconds = false): string {
  return dtf(seconds ? 'ts' : 't', dateLocale(), { timeStyle: seconds ? 'medium' : 'short', timeZone: zone })?.format(at) ?? '–';
}

/** The date at a moment in a zone: "Wednesday 11 November", or short, "Wed 11 Nov". */
export function dateIn(at: number, zone: string, style: 'long' | 'short'): string {
  const o: Intl.DateTimeFormatOptions = style === 'long' ? { weekday: 'long', day: 'numeric', month: 'long' } : { weekday: 'short', day: 'numeric', month: 'short' };
  return dtf(`d${style}`, textLocale(), { ...o, timeZone: zone })?.format(at) ?? '';
}

/** Minutes a zone is ahead of UTC at a moment. */
export function offsetOf(at: number, zone: string): number {
  const f = dtf('o', 'en-US', { timeZone: zone, year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', hourCycle: 'h23' });
  if (!f) return 0;
  const p = Object.fromEntries(f.formatToParts(at).map((x) => [x.type, Number(x.value)])) as Record<string, number>;
  const wall = Date.UTC(p.year!, p.month! - 1, p.day!, p.hour!, p.minute!);
  return Math.round((wall - Math.floor(at / 60_000) * 60_000) / 60_000);
}

/** The day of a moment in a zone, as days since 1970, to compare two places' days. */
export const dayIn = (at: number, zone: string) => Math.floor((at + offsetOf(at, zone) * 60_000) / 86_400_000);

/** How far ahead or behind, in the UI's language: "+1 h", "−5 h 30 min"; nothing for the same time. */
export function aheadText(minutes: number): string {
  if (!minutes) return '';
  const m = Math.abs(minutes);
  const unit = (n: number, u: string) => new Intl.NumberFormat(textLocale(), { style: 'unit', unit: u, unitDisplay: 'narrow' }).format(n);
  const parts = [Math.floor(m / 60) ? unit(Math.floor(m / 60), 'hour') : '', m % 60 ? unit(m % 60, 'minute') : ''].filter(Boolean);
  return (minutes > 0 ? '+' : '−') + parts.join(' ');
}

/** Another day than the home's, in the UI's language: "tomorrow", "yesterday"; nothing for the same day. */
export function dayWord(diff: number): string {
  if (!diff) return '';
  try {
    return new Intl.RelativeTimeFormat(textLocale(), { numeric: 'auto' }).format(diff, 'day');
  } catch {
    return '';
  }
}
